//! Turning a pasted link into audio: yt-dlp for the sites it supports, and a YouTube
//! Music match for Spotify, whose own audio is DRM-locked. The audio is downloaded into a
//! temp folder, read into memory and the folder deleted (`docs/no-leftovers.md`).

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

use crate::cover;
use crate::temp::{self, Job};
use crate::tools;

/// yt-dlp's format choice: the best audio stream emo decodes, then any audio stream, then any file
/// with audio.
const FORMAT: &str = "bestaudio[acodec~='^(opus|mp4a|mp3|vorbis|flac)']/bestaudio/best";
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
/// A Spotify match whose length differs by more than this gets a "different version" note.
const MATCH_TOLERANCE: f64 = 5.0;
/// How many YouTube Music results a Spotify match chooses from.
const MATCH_RESULTS: &str = "1:5";
/// A site's cover this wide and high is enough; the smallest one of these is taken.
const ART_LEAST: u64 = 200;
/// The error a cancelled or replaced fetch ends with.
pub const CANCELLED: &str = "cancelled";

#[derive(Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    /// Shown under the title in place of the artist when set.
    pub note: String,
    /// Where its cover is, for `picture`.
    pub art: Option<String>,
}

struct Fetch {
    job: Job,
    cancelled: AtomicBool,
}

impl Fetch {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.job.kill();
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// The fetch in progress, so a newer one or the cancel button can end it.
#[derive(Default)]
pub struct Fetches {
    current: Mutex<Option<Arc<Fetch>>>,
}

impl Fetches {
    /// Fetches a link's audio: the file's bytes and the song's names. `status` gets each step and
    /// its progress. A newer fetch or `cancel` ends this one with the error `CANCELLED`.
    pub fn fetch(&self, url: &str, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<(Vec<u8>, Song), String> {
        let job = Job::new().map_err(|e| format!("couldn't start: {e}"))?;
        let fetch = Arc::new(Fetch {
            job,
            cancelled: AtomicBool::new(false),
        });
        if let Some(older) = self.current.lock().unwrap().replace(fetch.clone()) {
            older.cancel();
        }
        let result = fetch_audio(&fetch, url.trim(), status);
        let mut current = self.current.lock().unwrap();
        if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &fetch)) {
            *current = None;
        }
        drop(current);
        if fetch.cancelled() {
            return Err(CANCELLED.into());
        }
        result
    }

    pub fn cancel(&self) {
        if let Some(fetch) = self.current.lock().unwrap().take() {
            fetch.cancel();
        }
    }
}

/// Fetches a song's cover: a picture file.
pub fn picture(url: &str) -> Option<Vec<u8>> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let fetch = Fetch {
        job: Job::new().ok()?,
        cancelled: AtomicBool::new(false),
    };
    curl_bytes(&fetch, url, &["--max-filesize", &cover::MAX_BYTES.to_string()]).ok()
}

fn fetch_audio(fetch: &Fetch, url: &str, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<(Vec<u8>, Song), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("paste a link that starts with https://".into());
    }
    let dir = temp::new_dir().map_err(|e| format!("couldn't make a temp folder: {e}"))?;
    let mut result =
        tools::ensure(&fetch.job, &dir, needs_youtube(url), status).and_then(|()| attempt(fetch, url, &dir, status));
    if result.is_err() && !fetch.cancelled() && tools::update_due_after_failure() {
        status("updating yt-dlp and trying again…", None);
        if tools::update_now() {
            result = attempt(fetch, url, &dir, status);
        }
    }
    temp::remove(&dir);
    result
}

fn attempt(
    fetch: &Fetch,
    url: &str,
    dir: &Path,
    status: &mut dyn FnMut(&str, Option<f64>),
) -> Result<(Vec<u8>, Song), String> {
    let _yt_dlp = tools::in_use();
    let locked = match Locked::of(url) {
        Some(service) => Some(locked_track(fetch, service, url, status)?),
        None => None,
    };
    let target = match &locked {
        Some(track) => format!(
            "https://music.youtube.com/watch?v={}",
            match_on_youtube_music(fetch, dir, track, status)?
        ),
        None => url.to_string(),
    };
    let info = download(fetch, dir, &target, status)?;
    let path = info["filepath"].as_str().ok_or("yt-dlp finished without a file.")?;
    let bytes = fs::read(path).map_err(|e| format!("couldn't read the download: {e}"))?;
    let song = match locked {
        Some(track) => matched_song(track, info["duration"].as_f64()),
        None => song_from(&info),
    };
    Ok((bytes, song))
}

fn download(fetch: &Fetch, dir: &Path, url: &str, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<Value, String> {
    status("downloading…", Some(0.0));
    let mut info = None;
    run_yt_dlp(
        fetch,
        dir,
        &[
            "--no-playlist",
            "--playlist-items",
            "1",
            "--format",
            FORMAT,
            "--output",
            "audio.%(ext)s",
            "--progress",
            "--newline",
            "--progress-delta",
            "0.25",
            "--progress-template",
            "download:emo-progress %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s",
            "--print",
            "after_move:emo-info %(.{title,track,artist,creator,uploader,channel,duration,filepath,id,extractor_key,thumbnail,thumbnails})j",
            "--",
            url,
        ],
        |line| {
            if let Some(rest) = line.strip_prefix("emo-progress ") {
                if let Some(progress) = download_progress(rest) {
                    status("downloading…", Some(progress));
                }
            } else if let Some(json) = line.strip_prefix("emo-info ") {
                info = serde_json::from_str(json).ok();
            }
        },
    )?;
    info.ok_or_else(|| "yt-dlp finished without a file.".into())
}

/// "downloaded total estimate", each a number or "NA".
fn download_progress(fields: &str) -> Option<f64> {
    let mut numbers = fields.split(' ').map(|field| field.parse::<f64>().ok());
    let done = numbers.next()??;
    let total = numbers.next().flatten().or(numbers.next().flatten())?;
    (total > 0.0).then(|| (done / total).min(1.0))
}

fn song_from(info: &Value) -> Song {
    let text = |key: &str| info[key].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Song {
        title: text("track")
            .or_else(|| text("title"))
            .unwrap_or_else(|| "untitled".into()),
        artist: ["artist", "creator", "uploader", "channel"]
            .iter()
            .find_map(|key| text(key))
            .unwrap_or_default(),
        note: String::new(),
        art: art_of(info),
    }
}

/// The address of a song's cover, from yt-dlp's info.
fn art_of(info: &Value) -> Option<String> {
    // YouTube's own list starts with WebP, which not every Windows reads, and pictures with bars.
    if info["extractor_key"] == "Youtube" {
        let id = info["id"].as_str()?;
        return Some(format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"));
    }
    let side = |art: &Value| {
        art["width"]
            .as_u64()
            .unwrap_or(0)
            .min(art["height"].as_u64().unwrap_or(0))
    };
    info["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|art| side(art) >= ART_LEAST)
        .min_by_key(|art| side(art))
        .and_then(|art| art["url"].as_str())
        .or(info["thumbnail"].as_str())
        .map(str::to_string)
}

/// Runs yt-dlp in the fetch's job and hands each stdout line to `on_line`. Fails with the
/// error yt-dlp printed, in plain words.
fn run_yt_dlp(fetch: &Fetch, dir: &Path, args: &[&str], mut on_line: impl FnMut(&str)) -> Result<(), String> {
    if fetch.cancelled() {
        return Err("cancelled".into());
    }
    let mut command = tools::yt_dlp(dir);
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = fetch
        .job
        .spawn(&mut command)
        .map_err(|e| format!("couldn't start yt-dlp: {e}"))?;
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let errors = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let mut line = Vec::new();
    while stdout.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
        on_line(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
    let ok = child.wait().is_ok_and(|status| status.success());
    let errors = errors.join().unwrap_or_default();
    match () {
        _ if ok => Ok(()),
        _ if fetch.cancelled() => Err("cancelled".into()),
        _ => Err(explain(&errors)),
    }
}

/// yt-dlp's last "ERROR: [extractor] id: reason" line, as "reason".
fn explain(stderr: &str) -> String {
    let Some(line) = stderr.lines().rev().find(|line| line.starts_with("ERROR:")) else {
        return "yt-dlp stopped without saying why.".into();
    };
    let mut reason = line["ERROR:".len()..].trim();
    if reason.starts_with('[') {
        if let Some((_, rest)) = reason.split_once("] ") {
            reason = rest.split_once(": ").map_or(rest, |(_, after)| after);
        }
    }
    reason = reason.split(" (caused by").next().unwrap_or(reason).trim();
    if reason.starts_with("Unsupported URL") {
        return "emo can't download from this site.".into();
    }
    let offline = [
        "Failed to establish a new connection",
        "getaddrinfo failed",
        "timed out",
        "Connection reset",
    ];
    if offline.iter().any(|sign| reason.contains(sign)) {
        return "couldn't reach the site. check your internet connection.".into();
    }
    format!("couldn't get this link: {reason}")
}

// DRM-locked services --------------------------------------------------------------
// Their audio can't be downloaded, so emo reads the song's title, artist and length and
// plays the same song from YouTube Music.

const ONE_SONG: &str = "emo takes one song at a time. Paste a song link, not an album, playlist or artist.";

#[derive(Debug, PartialEq)]
struct Track {
    title: String,
    artist: String,
    album: String,
    seconds: Option<f64>,
    /// Where its cover is.
    art: Option<String>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Locked {
    Spotify,
    AppleMusic,
    Deezer,
}

impl Locked {
    fn of(url: &str) -> Option<Locked> {
        let host = host(url).to_ascii_lowercase();
        let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
        if on("spotify.com") || on("spotify.link") {
            Some(Locked::Spotify)
        } else if on("music.apple.com") {
            Some(Locked::AppleMusic)
        } else if on("deezer.com") || on("deezer.page.link") {
            Some(Locked::Deezer)
        } else {
            None
        }
    }
}

/// YouTube links, and the locked services, which are matched on YouTube Music: these need
/// yt-dlp's JavaScript runtime.
fn needs_youtube(url: &str) -> bool {
    let host = host(url).to_ascii_lowercase();
    let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    on("youtube.com") || on("youtu.be") || on("youtube-nocookie.com") || Locked::of(url).is_some()
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

fn locked_track(
    fetch: &Fetch,
    service: Locked,
    url: &str,
    status: &mut dyn FnMut(&str, Option<f64>),
) -> Result<Track, String> {
    match service {
        Locked::Spotify => {
            status("reading the spotify link…", None);
            track_from_spotify_page(&curl(fetch, url, &[])?)
        }
        Locked::AppleMusic => {
            status("reading the apple music link…", None);
            let id = apple_song_id(url).ok_or(ONE_SONG)?;
            track_from_itunes(&curl(fetch, &format!("https://itunes.apple.com/lookup?id={id}"), &[])?)
        }
        Locked::Deezer => {
            status("reading the deezer link…", None);
            // Share links (link.deezer.com, deezer.page.link) redirect to the track page.
            let url = match deezer_track_id(url) {
                Some(_) => url.to_string(),
                None => curl(fetch, url, &["--output", "NUL", "--write-out", "%{url_effective}"])?,
            };
            let id = deezer_track_id(&url).ok_or(ONE_SONG)?;
            track_from_deezer(&curl(fetch, &format!("https://api.deezer.com/track/{id}"), &[])?)
        }
    }
}

/// A Spotify track page's `og:type`, `og:title`, `music:musician_description`, `music:duration` and
/// `og:image` tags, and the album from `og:description` ("artists · album · Song · year").
fn track_from_spotify_page(page: &str) -> Result<Track, String> {
    let meta = meta_tags(page);
    match meta.get("og:type").map(String::as_str) {
        Some("music.song") => {}
        Some(_) => return Err(ONE_SONG.into()),
        None => return Err("couldn't read this spotify link. paste the song's youtube link instead.".into()),
    }
    Ok(Track {
        title: meta
            .get("og:title")
            .cloned()
            .ok_or("couldn't find the song's name on spotify.")?,
        artist: meta.get("music:musician_description").cloned().unwrap_or_default(),
        album: meta
            .get("og:description")
            .and_then(|d| d.split(" · ").nth(1))
            .unwrap_or_default()
            .to_string(),
        seconds: meta.get("music:duration").and_then(|d| d.parse().ok()),
        art: meta.get("og:image").cloned(),
    })
}

/// `/us/album/<name>/<album>?i=<song>` or `/us/song/<name>/<song>`.
fn apple_song_id(url: &str) -> Option<String> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let digits = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.to_string());
    let from_query = query
        .split(['&', '#'])
        .find_map(|pair| pair.strip_prefix("i="))
        .and_then(digits);
    let from_path = || {
        path.contains("/song/")
            .then(|| path.trim_end_matches('/').rsplit('/').next())
            .flatten()
            .and_then(digits)
    };
    from_query.or_else(from_path)
}

/// Apple's public lookup: `results[0]` with `kind` "song", `trackName`, `artistName`,
/// `collectionName`, `trackTimeMillis`, `artworkUrl100` (a larger one is at the same address with
/// its size).
fn track_from_itunes(json: &str) -> Result<Track, String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "couldn't read apple music's answer.")?;
    let song = &data["results"][0];
    if song["kind"] != "song" {
        return Err("couldn't find this song on apple music.".into());
    }
    Ok(Track {
        title: song["trackName"].as_str().unwrap_or_default().into(),
        artist: song["artistName"].as_str().unwrap_or_default().into(),
        album: song["collectionName"].as_str().unwrap_or_default().into(),
        seconds: song["trackTimeMillis"].as_f64().map(|ms| ms / 1000.0),
        art: song["artworkUrl100"]
            .as_str()
            .map(|url| url.replace("100x100", "300x300")),
    })
}

/// `/track/<id>`, with or without a language before it (`/sv/track/<id>`).
fn deezer_track_id(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let mut parts = path.split('/');
    parts.find(|part| *part == "track")?;
    parts
        .next()
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
}

/// Deezer's public API: `type` "track", `title`, `artist.name`, `album.title`, `album.cover_medium`,
/// `duration`.
fn track_from_deezer(json: &str) -> Result<Track, String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "couldn't read deezer's answer.")?;
    if data["type"] != "track" {
        return Err("couldn't find this song on deezer.".into());
    }
    Ok(Track {
        title: data["title"].as_str().unwrap_or_default().into(),
        artist: data["artist"]["name"].as_str().unwrap_or_default().into(),
        album: data["album"]["title"].as_str().unwrap_or_default().into(),
        seconds: data["duration"].as_f64(),
        art: data["album"]["cover_medium"].as_str().map(str::to_string),
    })
}

fn curl(fetch: &Fetch, url: &str, extra: &[&str]) -> Result<String, String> {
    curl_bytes(fetch, url, extra).map(|page| String::from_utf8_lossy(&page).into_owned())
}

/// Fetches a page or a picture with Windows' curl, in the fetch's job.
fn curl_bytes(fetch: &Fetch, url: &str, extra: &[&str]) -> Result<Vec<u8>, String> {
    if fetch.cancelled() {
        return Err("cancelled".into());
    }
    let child = fetch
        .job
        .spawn(
            Command::new(tools::system32("curl.exe"))
                .args([
                    "--silent",
                    "--show-error",
                    "--location",
                    "--fail",
                    "--max-time",
                    "20",
                    "--user-agent",
                    BROWSER,
                ])
                .args(extra)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .map_err(|e| format!("couldn't start curl: {e}"))?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "couldn't open the link. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

// Matching on YouTube Music -------------------------------------------------------------
// Each result is scored the way spotDL scores them (`spotdl/utils/matching.py`): the title's
// words, the song's artists, its length and its album, with other versions ("live", "remix")
// held back (docs/links.md, *Matching*).

/// YouTube Music's own search API, the one its site uses; its Songs results carry each song's
/// artists, album and length (ytmusicapi and spotDL use it too).
const YTM_SEARCH: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
/// The web client version the search asks as.
const YTM_CLIENT_VERSION: &str = "1.20241211.01.00";
/// The search's Songs filter.
const YTM_SONGS: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA==";
/// How much each part counts towards a result's score; an album match adds `ALBUM_BONUS`.
const TITLE_WEIGHT: f64 = 0.3;
const ARTIST_WEIGHT: f64 = 0.35;
const LENGTH_WEIGHT: f64 = 0.35;
const ALBUM_BONUS: f64 = 0.05;
/// A length within this many seconds of the song's counts fully; it counts for nothing
/// `LENGTH_SPAN` seconds further off.
const LENGTH_SLACK: f64 = 3.0;
const LENGTH_SPAN: f64 = 25.0;
/// A result whose title has one of these words when the song's title doesn't is another
/// version of it, and its score is multiplied by `OTHER_VERSION`.
const OTHER_VERSION_WORDS: &[&str] = &[
    "live",
    "remix",
    "cover",
    "karaoke",
    "instrumental",
    "acoustic",
    "sped",
    "slowed",
    "nightcore",
    "reverb",
    "boosted",
    "8d",
    "extended",
    "mix",
    "edit",
    "version",
    "demo",
    "lofi",
    "piano",
    "orchestral",
    "parody",
    "reaction",
    "lyrics",
];
const OTHER_VERSION: f64 = 0.5;

/// A YouTube Music search result.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    id: String,
    title: String,
    artists: String,
    album: String,
    seconds: Option<f64>,
}

/// Searches YouTube Music's songs and returns the best match's video id.
fn match_on_youtube_music(
    fetch: &Fetch,
    dir: &Path,
    track: &Track,
    status: &mut dyn FnMut(&str, Option<f64>),
) -> Result<String, String> {
    status("finding the song on youtube music…", None);
    let query = format!("{} {}", track.artist, track.title);
    let mut found = search_songs(fetch, dir, query.trim()).unwrap_or_default();
    if found.is_empty() {
        // YouTube changed its search API: yt-dlp's search still finds titles.
        found = search_with_yt_dlp(fetch, dir, query.trim())?;
    }
    choose(track, &found)
        .map(|best| best.id.clone())
        .ok_or_else(|| format!("couldn't find \"{}\" on youtube music.", track.title))
}

/// YouTube Music's Songs search, through its API.
fn search_songs(fetch: &Fetch, dir: &Path, query: &str) -> Result<Vec<Found>, String> {
    let body = serde_json::json!({
        "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } },
        "query": query,
        "params": YTM_SONGS,
    });
    // The query goes through a file: a command line would lose characters outside the code page.
    let file = dir.join("search.json");
    fs::write(&file, body.to_string()).map_err(|e| e.to_string())?;
    let data = format!("@{}", file.display());
    let json = curl(
        fetch,
        YTM_SEARCH,
        &[
            "--request",
            "POST",
            "--header",
            "Content-Type: application/json",
            "--header",
            "Origin: https://music.youtube.com",
            "--data-binary",
            &data,
        ],
    )?;
    Ok(parse_songs(&json))
}

/// The songs in a YouTube Music search answer: each `musicResponsiveListItemRenderer`, with its
/// title in the first column and "artists • album • length" in the second.
fn parse_songs(json: &str) -> Vec<Found> {
    fn collect<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
        match node {
            Value::Object(map) => {
                for (key, value) in map {
                    if key == "musicResponsiveListItemRenderer" {
                        out.push(value);
                    } else {
                        collect(value, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
            _ => {}
        }
    }
    let text = |column: &Value| -> String {
        column["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"]
            .as_array()
            .map(|runs| runs.iter().filter_map(|run| run["text"].as_str()).collect())
            .unwrap_or_default()
    };
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    collect(&data, &mut items);
    items
        .into_iter()
        .filter_map(|item| {
            let id = item["playlistItemData"]["videoId"].as_str()?.to_string();
            let columns = item["flexColumns"].as_array()?;
            let title = text(columns.first()?);
            let subtitle = columns.get(1).map(text).unwrap_or_default();
            let parts: Vec<&str> = subtitle.split(" \u{2022} ").map(str::trim).collect();
            let seconds = parts.last().and_then(|last| clock_seconds(last));
            let (artists, album) = match parts.len() {
                0 | 1 => (subtitle.clone(), String::new()),
                2 => (parts[0].to_string(), String::new()),
                _ => (parts[0].to_string(), parts[1].to_string()),
            };
            Some(Found {
                id,
                title,
                artists,
                album,
                seconds,
            })
        })
        .collect()
}

/// "3:22" or "1:02:03" in seconds.
fn clock_seconds(text: &str) -> Option<f64> {
    let mut seconds = 0.0;
    for part in text.split(':') {
        seconds = seconds * 60.0 + part.parse::<u32>().ok()? as f64;
    }
    text.contains(':').then_some(seconds)
}

/// yt-dlp's flat search of YouTube Music's Songs: ids and titles only.
fn search_with_yt_dlp(fetch: &Fetch, dir: &Path, query: &str) -> Result<Vec<Found>, String> {
    let search = format!("https://music.youtube.com/search?q={}#songs", encode(query));
    let mut found = Vec::new();
    run_yt_dlp(
        fetch,
        dir,
        &[
            "--flat-playlist",
            "--playlist-items",
            MATCH_RESULTS,
            "--print",
            "emo-result %(.{id,title})j",
            "--",
            &search,
        ],
        |line| {
            let Some(json) = line.strip_prefix("emo-result ") else {
                return;
            };
            let Ok(entry) = serde_json::from_str::<Value>(json) else {
                return;
            };
            if let (Some(id), Some(title)) = (entry["id"].as_str(), entry["title"].as_str()) {
                found.push(Found {
                    id: id.to_string(),
                    title: title.to_string(),
                    artists: String::new(),
                    album: String::new(),
                    seconds: None,
                });
            }
        },
    )?;
    Ok(found)
}

/// The best-scoring result; a tie goes to YouTube Music's order.
fn choose<'a>(track: &Track, found: &'a [Found]) -> Option<&'a Found> {
    let mut best: Option<(&Found, f64)> = None;
    for result in found {
        let score = score(track, result);
        if best.is_none_or(|(_, top)| score > top) {
            best = Some((result, score));
        }
    }
    best.map(|(result, _)| result)
}

/// How well a result matches the song, from 0 to about 1.
fn score(track: &Track, found: &Found) -> f64 {
    let wanted = title_words(&track.title);
    let got = title_words(&found.title);
    let shared = wanted.iter().filter(|w| got.contains(w)).count() as f64;
    let all = (wanted.len() + got.len()) as f64 - shared;
    let title = if all > 0.0 { shared / all } else { 0.0 };

    // The song's artists found among the result's artists, or in its title ("feat. RAYE").
    let artists = split_artists(&track.artist);
    let haystack = format!(" {} {} ", words(&found.artists), words(&found.title));
    let present = artists.iter().filter(|a| haystack.contains(&format!(" {a} "))).count() as f64;
    let artist = if artists.is_empty() {
        0.5
    } else {
        present / artists.len() as f64
    };

    let length = match (track.seconds, found.seconds) {
        (Some(a), Some(b)) => (1.0 - ((a - b).abs() - LENGTH_SLACK).max(0.0) / LENGTH_SPAN).max(0.0),
        _ => 0.5,
    };
    let album = !track.album.is_empty() && words(&track.album) == words(&found.album);
    let mut score = TITLE_WEIGHT * title + ARTIST_WEIGHT * artist + LENGTH_WEIGHT * length;
    if album {
        score += ALBUM_BONUS;
    }
    let other = OTHER_VERSION_WORDS
        .iter()
        .any(|w| got.contains(&w.to_string()) && !wanted.contains(&w.to_string()));
    if other {
        score *= OTHER_VERSION;
    }
    score
}

/// A title's words without its featured artists: "By Your Side (feat. RAYE)" is "by your side".
fn title_words(title: &str) -> Vec<String> {
    let mut kept = String::new();
    let mut depth = 0;
    let mut group = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                group.clear();
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                let inside = words(&group);
                if !["feat ", "ft ", "featuring ", "with "]
                    .iter()
                    .any(|p| inside.starts_with(p))
                {
                    kept.push(' ');
                    kept.push_str(&group);
                }
            }
            _ if depth > 0 => group.push(c),
            _ => kept.push(c),
        }
    }
    let kept = words(&kept);
    let kept = kept
        .split(" feat ")
        .next()
        .unwrap_or("")
        .split(" ft ")
        .next()
        .unwrap_or("");
    kept.split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// "Jonas Blue, RAYE" or "Jonas Blue & RAYE" as ["jonas blue", "raye"].
fn split_artists(artists: &str) -> Vec<String> {
    let lowered = format!(" {} ", artists.to_lowercase());
    let mut list = vec![lowered];
    for separator in [",", "&", " and ", " x ", " feat. ", " feat ", " ft. ", " with "] {
        list = list
            .iter()
            .flat_map(|a| a.split(separator).map(str::to_string).collect::<Vec<_>>())
            .collect();
    }
    list.iter().map(|a| words(a)).filter(|a| !a.is_empty()).collect()
}

/// Lowercase letters and digits, one space between words.
fn words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn matched_song(track: Track, seconds: Option<f64>) -> Song {
    let differs = matches!((seconds, track.seconds), (Some(a), Some(b)) if (a - b).abs() > MATCH_TOLERANCE);
    let found = if differs {
        "youtube music's closest match, maybe a different version"
    } else {
        "from youtube music"
    };
    let note = if track.artist.is_empty() {
        found.to_string()
    } else {
        format!("{} · {found}", track.artist)
    };
    Song {
        title: track.title,
        artist: track.artist,
        note,
        art: track.art,
    }
}

// Small text helpers -----------------------------------------------------------------

/// Percent-encodes a search query for a URL.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A page's `<meta property|name="…" content="…">` tags, first one per key.
fn meta_tags(html: &str) -> HashMap<String, String> {
    let mut tags = HashMap::new();
    for tag in html.split("<meta").skip(1) {
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        let key = attribute(tag, "property").or_else(|| attribute(tag, "name"));
        if let (Some(key), Some(content)) = (key, attribute(tag, "content")) {
            tags.entry(key.to_string()).or_insert_with(|| unescape(content));
        }
    }
    tags
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = tag[start..].find('"')? + start;
    Some(&tag[start..end])
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rick() -> Track {
        Track {
            title: "Never Gonna Give You Up".into(),
            artist: "Rick Astley".into(),
            album: String::new(),
            seconds: None,
            art: None,
        }
    }

    #[test]
    fn reads_a_spotify_track_page() {
        let track = track_from_spotify_page(include_str!("fixtures/spotify-track.html")).unwrap();
        assert_eq!(
            track,
            Track {
                album: "Whenever You Need Somebody".into(),
                seconds: Some(214.0),
                art: Some("https://i.scdn.co/image/ab67616d0000b273baf89eb11ec7c657805d2da0".into()),
                ..rick()
            }
        );
    }

    #[test]
    fn refuses_albums_and_unknown_pages() {
        let album = r#"<meta property="og:type" content="music.album"/><meta property="og:title" content="x"/>"#;
        assert_eq!(track_from_spotify_page(album).unwrap_err(), ONE_SONG);
        assert!(track_from_spotify_page("<html></html>")
            .unwrap_err()
            .contains("youtube link"));
    }

    #[test]
    fn knows_locked_services() {
        assert_eq!(
            Locked::of("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc"),
            Some(Locked::Spotify)
        );
        assert_eq!(Locked::of("https://spotify.link/AbCdEf"), Some(Locked::Spotify));
        assert_eq!(
            Locked::of("https://music.apple.com/us/album/x/1559885420?i=1559885421"),
            Some(Locked::AppleMusic)
        );
        assert_eq!(
            Locked::of("https://www.deezer.com/track/14408104"),
            Some(Locked::Deezer)
        );
        assert_eq!(Locked::of("https://link.deezer.com/s/abc"), Some(Locked::Deezer));
        assert_eq!(Locked::of("https://www.youtube.com/watch?v=x&list=spotify.com"), None);
        assert_eq!(Locked::of("https://soundcloud.com/spotify.com"), None);
        assert_eq!(Locked::of("https://notspotify.com/track/1"), None);
    }

    #[test]
    fn knows_which_links_need_youtube() {
        assert!(needs_youtube("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(needs_youtube("https://youtu.be/dQw4w9WgXcQ"));
        assert!(needs_youtube("https://music.youtube.com/watch?v=x"));
        assert!(needs_youtube("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT"));
        assert!(!needs_youtube("https://benprunty.bandcamp.com/track/lanius-battle"));
        assert!(!needs_youtube("https://soundcloud.com/x/youtube.com"));
    }

    #[test]
    fn reads_apple_music_links() {
        assert_eq!(
            apple_song_id("https://music.apple.com/us/album/never-gonna-give-you-up/1559885420?i=1559885421&uo=4")
                .as_deref(),
            Some("1559885421")
        );
        assert_eq!(
            apple_song_id("https://music.apple.com/us/song/never-gonna-give-you-up/1559885421").as_deref(),
            Some("1559885421")
        );
        assert_eq!(
            apple_song_id("https://music.apple.com/us/album/never-gonna-give-you-up/1559885420"),
            None
        );
        // Apple's lookup for 1559885421 on 2026-12-14, trimmed.
        let song = r#"{"resultCount":1,"results":[{"wrapperType":"track","kind":"song","trackName":"Never Gonna Give You Up","artistName":"Rick Astley","trackTimeMillis":213573,"artworkUrl100":"https://is1-ssl.mzstatic.com/image/a/100x100bb.jpg"}]}"#;
        assert_eq!(
            track_from_itunes(song).unwrap(),
            Track {
                seconds: Some(213.573),
                art: Some("https://is1-ssl.mzstatic.com/image/a/300x300bb.jpg".into()),
                ..rick()
            }
        );
        let album = r#"{"resultCount":1,"results":[{"wrapperType":"collection"}]}"#;
        assert!(track_from_itunes(album).is_err());
        assert!(track_from_itunes(r#"{"resultCount":0,"results":[]}"#).is_err());
    }

    #[test]
    fn reads_deezer_links() {
        assert_eq!(
            deezer_track_id("https://www.deezer.com/track/14408104").as_deref(),
            Some("14408104")
        );
        assert_eq!(
            deezer_track_id("https://www.deezer.com/sv/track/14408104?utm=x").as_deref(),
            Some("14408104")
        );
        assert_eq!(deezer_track_id("https://www.deezer.com/sv/album/1321413"), None);
        // Deezer's API for track 14408104 on 2026-12-14, trimmed.
        let track = r#"{"id":14408104,"title":"Never Gonna Give You Up","duration":211,"artist":{"id":6160,"name":"Rick Astley"},"album":{"cover_medium":"https://cdn/250x250.jpg"},"type":"track"}"#;
        assert_eq!(
            track_from_deezer(track).unwrap(),
            Track {
                seconds: Some(211.0),
                art: Some("https://cdn/250x250.jpg".into()),
                ..rick()
            }
        );
        assert!(track_from_deezer(r#"{"error":{"type":"DataException","message":"no data","code":800}}"#).is_err());
    }

    #[test]
    fn reads_youtube_music_songs() {
        // YouTube Music's Songs search for "Jonas Blue, RAYE By Your Side" on 2026-12-14, trimmed.
        let found = parse_songs(include_str!("fixtures/ytm-search.json"));
        assert_eq!(found.len(), 8);
        assert_eq!(
            found[0],
            Found {
                id: "FN01xrY38Zw".into(),
                title: "By Your Side (feat. RAYE)".into(),
                artists: "Jonas Blue".into(),
                album: "By Your Side".into(),
                seconds: Some(202.0),
            }
        );
        assert_eq!(clock_seconds("1:02:03"), Some(3723.0));
        assert_eq!(clock_seconds("212M plays"), None);
        assert!(parse_songs("not json").is_empty());
    }

    #[test]
    fn matches_on_artists_and_length_not_only_the_title() {
        // The owner's test case (2026-12-14): emo 0.2.1 picked another artist's "By Your Side", 4:30.
        let track = Track {
            title: "By Your Side".into(),
            artist: "Jonas Blue, RAYE".into(),
            album: "Blue".into(),
            seconds: Some(201.0),
            art: None,
        };
        let found = parse_songs(include_str!("fixtures/ytm-search.json"));
        assert_eq!(choose(&track, &found).map(|f| f.id.as_str()), Some("FN01xrY38Zw"));
    }

    #[test]
    fn holds_back_other_versions() {
        let result = |id: &str, title: &str, seconds: f64| Found {
            id: id.into(),
            title: title.into(),
            artists: "Rick Astley".into(),
            album: String::new(),
            seconds: Some(seconds),
        };
        let track = Track {
            seconds: Some(213.0),
            ..rick()
        };
        let found = [
            result("live", "Never Gonna Give You Up (Live)", 214.0),
            result("remix", "Never Gonna Give You Up (Remix)", 213.0),
            result("song", "Never Gonna Give You Up", 213.0),
        ];
        assert_eq!(choose(&track, &found).map(|f| f.id.as_str()), Some("song"));
        // A live song stays itself.
        let live = Track {
            title: "Never Gonna Give You Up (Live)".into(),
            ..track
        };
        assert_eq!(choose(&live, &found).map(|f| f.id.as_str()), Some("live"));
        // A bass boosted upload loses even to a song 20 s longer.
        let found = [
            result("boosted", "Never Gonna Give You Up (Bass Boosted)", 213.0),
            result("song", "Never Gonna Give You Up", 233.0),
        ];
        let track = Track {
            seconds: Some(213.0),
            ..rick()
        };
        assert_eq!(choose(&track, &found).map(|f| f.id.as_str()), Some("song"));
    }

    #[test]
    fn titles_and_artists_are_compared_as_words() {
        assert_eq!(title_words("By Your Side (feat. RAYE)"), ["by", "your", "side"]);
        assert_eq!(title_words("Song (Live) [with Band]"), ["song", "live"]);
        assert_eq!(title_words("Song feat. Someone"), ["song"]);
        assert_eq!(split_artists("Jonas Blue, RAYE"), ["jonas blue", "raye"]);
        assert_eq!(
            split_artists("Jonas Blue & Louisa Johnson"),
            ["jonas blue", "louisa johnson"]
        );
        assert_eq!(words("Don't Stop Me Now - 2011 Mix"), "don t stop me now 2011 mix");
    }

    #[test]
    fn without_lengths_or_artists_the_title_decides() {
        // yt-dlp's search fallback finds titles only.
        let titled = |id: &str, title: &str| Found {
            id: id.into(),
            title: title.into(),
            artists: String::new(),
            album: String::new(),
            seconds: None,
        };
        let found = [
            titled("parody", "Never Gonna Give A Fuck (Parody)"),
            titled("song", "Never Gonna Give You Up"),
        ];
        assert_eq!(choose(&rick(), &found).map(|f| f.id.as_str()), Some("song"));
        assert_eq!(choose(&rick(), &[]), None);
    }

    #[test]
    fn notes_a_different_version() {
        let track = || Track {
            title: "Song".into(),
            artist: "Band".into(),
            album: String::new(),
            seconds: Some(200.0),
            art: None,
        };
        assert_eq!(matched_song(track(), Some(203.0)).note, "Band · from youtube music");
        assert_eq!(matched_song(track(), None).note, "Band · from youtube music");
        assert_eq!(
            matched_song(track(), Some(260.0)).note,
            "Band · youtube music's closest match, maybe a different version"
        );
    }

    #[test]
    fn explains_yt_dlp_errors() {
        let private = "WARNING: x\nERROR: [youtube] dQw4w9WgXcQ: Video unavailable. This video is private\n";
        assert_eq!(
            explain(private),
            "couldn't get this link: Video unavailable. This video is private"
        );
        assert_eq!(
            explain("ERROR: Unsupported URL: https://example.com/"),
            "emo can't download from this site."
        );
        assert_eq!(explain(""), "yt-dlp stopped without saying why.");
        let missing = "ERROR: [generic] song: Unable to download webpage: HTTP Error 404: Not Found (caused by <HTTPError 404: Not Found>)";
        assert_eq!(
            explain(missing),
            "couldn't get this link: Unable to download webpage: HTTP Error 404: Not Found"
        );
        let offline = "ERROR: [soundcloud] x: Unable to download JSON metadata: HTTPSConnection(host='api-v2.soundcloud.com', port=443): Failed to establish a new connection: [WinError 10013] An attempt (caused by TransportError(\"x\"))";
        assert_eq!(
            explain(offline),
            "couldn't reach the site. check your internet connection."
        );
    }

    #[test]
    fn reads_download_progress() {
        assert_eq!(download_progress("50 200 NA"), Some(0.25));
        assert_eq!(download_progress("50 NA 100"), Some(0.5));
        assert_eq!(download_progress("50 NA NA"), None);
        assert_eq!(download_progress("NA 200 NA"), None);
    }

    #[test]
    fn names_songs_from_yt_dlp_info() {
        let info: Value =
            serde_json::from_str(r#"{"title":"Song (Official Video)","uploader":"BandVEVO","track":null}"#).unwrap();
        assert_eq!(
            song_from(&info),
            Song {
                title: "Song (Official Video)".into(),
                artist: "BandVEVO".into(),
                note: String::new(),
                art: None,
            }
        );
        let info: Value =
            serde_json::from_str(r#"{"title":"Band - Song","track":"Song","artist":"Band","uploader":"Band - Topic"}"#)
                .unwrap();
        assert_eq!(
            song_from(&info),
            Song {
                title: "Song".into(),
                artist: "Band".into(),
                note: String::new(),
                art: None,
            }
        );
    }

    #[test]
    fn finds_a_cover_in_yt_dlps_info() {
        let art = |json: &str| art_of(&serde_json::from_str(json).unwrap());
        assert_eq!(
            art(r#"{"extractor_key":"Youtube","id":"abc","thumbnail":"https://i.ytimg.com/vi_webp/abc/x.webp"}"#)
                .as_deref(),
            Some("https://i.ytimg.com/vi/abc/mqdefault.jpg")
        );
        let sizes = r#"{"thumbnail":"https://x/original.jpg","thumbnails":[
            {"url":"https://x/47.jpg","width":47,"height":47},
            {"url":"https://x/500.jpg","width":500,"height":500},
            {"url":"https://x/300.jpg","width":300,"height":300},
            {"url":"https://x/original.jpg"}]}"#;
        assert_eq!(art(sizes).as_deref(), Some("https://x/300.jpg"));
        assert_eq!(
            art(r#"{"thumbnail":"https://x/a.jpg"}"#).as_deref(),
            Some("https://x/a.jpg")
        );
        assert_eq!(art(r#"{"thumbnail":null}"#), None);
        assert_eq!(picture("file:///c:/x.jpg"), None);
    }

    #[test]
    fn decodes_text() {
        assert_eq!(encode("Rick Astley Never Gonna"), "Rick+Astley+Never+Gonna");
        assert_eq!(encode("AC/DC é"), "AC%2FDC+%C3%A9");
        assert_eq!(
            unescape("Don&#x27;t &amp; Won&#39;t &lt;3 &bogus; & done"),
            "Don't & Won't <3 &bogus; & done"
        );
    }
}
