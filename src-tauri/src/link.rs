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

use serde::Serialize;
use serde_json::Value;
use tauri::ipc::{Channel, Response};
use tauri::State;

use crate::temp::{self, Job};
use crate::tools;

/// yt-dlp's format choice: the best audio stream the window can decode, then any audio
/// stream, then any file with audio.
const FORMAT: &str = "bestaudio[acodec~='^(opus|mp4a|mp3|vorbis|flac)']/bestaudio/best";
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
/// A Spotify match whose length differs by more than this gets a "different version" note.
const MATCH_TOLERANCE: f64 = 5.0;
/// How many YouTube Music results a Spotify match chooses from.
const MATCH_RESULTS: &str = "1:5";

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Event {
    Status { text: String, progress: Option<f64> },
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Song {
    title: String,
    artist: String,
    /// Shown under the title in place of the artist when set.
    note: String,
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

#[derive(Default)]
pub struct Fetches {
    current: Mutex<Option<Arc<Fetch>>>,
    /// The fetched file, held until the window takes it with `take_audio`.
    audio: Mutex<Option<Vec<u8>>>,
}

/// Fetches a link's audio and returns its names; the bytes follow through `take_audio`.
/// A newer fetch or `cancel_fetch` ends this one with the error "cancelled".
#[tauri::command(async)]
pub fn fetch_link(fetches: State<'_, Fetches>, url: String, on_event: Channel<Event>) -> Result<Song, String> {
    let job = Job::new().map_err(|e| format!("Couldn't start: {e}"))?;
    let fetch = Arc::new(Fetch {
        job,
        cancelled: AtomicBool::new(false),
    });
    if let Some(older) = fetches.current.lock().unwrap().replace(fetch.clone()) {
        older.cancel();
    }
    let mut status = |text: &str, progress: Option<f64>| {
        let _ = on_event.send(Event::Status {
            text: text.into(),
            progress,
        });
    };
    let result = fetch_audio(&fetch, url.trim(), &mut status);
    let mut current = fetches.current.lock().unwrap();
    if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &fetch)) {
        *current = None;
    }
    drop(current);
    if fetch.cancelled() {
        return Err("cancelled".into());
    }
    let (bytes, song) = result?;
    *fetches.audio.lock().unwrap() = Some(bytes);
    Ok(song)
}

#[tauri::command]
pub fn take_audio(fetches: State<'_, Fetches>) -> Result<Response, String> {
    fetches
        .audio
        .lock()
        .unwrap()
        .take()
        .map(Response::new)
        .ok_or_else(|| "No audio is waiting.".into())
}

#[tauri::command]
pub fn cancel_fetch(fetches: State<'_, Fetches>) {
    if let Some(fetch) = fetches.current.lock().unwrap().take() {
        fetch.cancel();
    }
}

fn fetch_audio(fetch: &Fetch, url: &str, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<(Vec<u8>, Song), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Paste a link that starts with https://".into());
    }
    let dir = temp::new_dir().map_err(|e| format!("Couldn't make a temp folder: {e}"))?;
    let mut result =
        tools::ensure(&fetch.job, &dir, needs_youtube(url), status).and_then(|()| attempt(fetch, url, &dir, status));
    if result.is_err() && !fetch.cancelled() && tools::update_due_after_failure() {
        status("Updating yt-dlp and trying again…", None);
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
    let bytes = fs::read(path).map_err(|e| format!("Couldn't read the download: {e}"))?;
    let song = match locked {
        Some(track) => matched_song(track, info["duration"].as_f64()),
        None => song_from(&info),
    };
    Ok((bytes, song))
}

fn download(fetch: &Fetch, dir: &Path, url: &str, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<Value, String> {
    status("Downloading…", Some(0.0));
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
            "after_move:emo-info %(.{title,track,artist,creator,uploader,channel,duration,filepath})j",
            "--",
            url,
        ],
        |line| {
            if let Some(rest) = line.strip_prefix("emo-progress ") {
                if let Some(progress) = download_progress(rest) {
                    status("Downloading…", Some(progress));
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
            .unwrap_or_else(|| "Untitled".into()),
        artist: ["artist", "creator", "uploader", "channel"]
            .iter()
            .find_map(|key| text(key))
            .unwrap_or_default(),
        note: String::new(),
    }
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
        .map_err(|e| format!("Couldn't start yt-dlp: {e}"))?;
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
        return "Couldn't reach the site. Check your internet connection.".into();
    }
    format!("Couldn't get this link: {reason}")
}

// DRM-locked services --------------------------------------------------------------
// Their audio can't be downloaded, so emo reads the song's title, artist and length and
// plays the same song from YouTube Music.

const ONE_SONG: &str = "emo takes one song at a time. Paste a song link, not an album, playlist or artist.";

#[derive(Debug, PartialEq)]
struct Track {
    title: String,
    artist: String,
    seconds: Option<f64>,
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
            status("Reading the Spotify link…", None);
            track_from_spotify_page(&curl(fetch, url, &[])?)
        }
        Locked::AppleMusic => {
            status("Reading the Apple Music link…", None);
            let id = apple_song_id(url).ok_or(ONE_SONG)?;
            track_from_itunes(&curl(fetch, &format!("https://itunes.apple.com/lookup?id={id}"), &[])?)
        }
        Locked::Deezer => {
            status("Reading the Deezer link…", None);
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

/// A Spotify track page's `og:type`, `og:title`, `music:musician_description` and
/// `music:duration` tags.
fn track_from_spotify_page(page: &str) -> Result<Track, String> {
    let meta = meta_tags(page);
    match meta.get("og:type").map(String::as_str) {
        Some("music.song") => {}
        Some(_) => return Err(ONE_SONG.into()),
        None => return Err("Couldn't read this Spotify link. Paste the song's YouTube link instead.".into()),
    }
    Ok(Track {
        title: meta
            .get("og:title")
            .cloned()
            .ok_or("Couldn't find the song's name on Spotify.")?,
        artist: meta.get("music:musician_description").cloned().unwrap_or_default(),
        seconds: meta.get("music:duration").and_then(|d| d.parse().ok()),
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

/// Apple's public lookup: `results[0]` with `kind` "song", `trackName`, `artistName`, `trackTimeMillis`.
fn track_from_itunes(json: &str) -> Result<Track, String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "Couldn't read Apple Music's answer.")?;
    let song = &data["results"][0];
    if song["kind"] != "song" {
        return Err("Couldn't find this song on Apple Music.".into());
    }
    Ok(Track {
        title: song["trackName"].as_str().unwrap_or_default().into(),
        artist: song["artistName"].as_str().unwrap_or_default().into(),
        seconds: song["trackTimeMillis"].as_f64().map(|ms| ms / 1000.0),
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

/// Deezer's public API: `type` "track", `title`, `artist.name`, `duration`.
fn track_from_deezer(json: &str) -> Result<Track, String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "Couldn't read Deezer's answer.")?;
    if data["type"] != "track" {
        return Err("Couldn't find this song on Deezer.".into());
    }
    Ok(Track {
        title: data["title"].as_str().unwrap_or_default().into(),
        artist: data["artist"]["name"].as_str().unwrap_or_default().into(),
        seconds: data["duration"].as_f64(),
    })
}

/// Fetches a page with Windows' curl, in the fetch's job.
fn curl(fetch: &Fetch, url: &str, extra: &[&str]) -> Result<String, String> {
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
        .map_err(|e| format!("Couldn't start curl: {e}"))?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Couldn't open the link. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Searches YouTube Music's Songs section and returns the chosen video's id. The search
/// results carry only an id and a title (yt-dlp's flat search, checked 2026-12-14), so
/// the length is compared after the download, in `matched_song`.
fn match_on_youtube_music(
    fetch: &Fetch,
    dir: &Path,
    track: &Track,
    status: &mut dyn FnMut(&str, Option<f64>),
) -> Result<String, String> {
    status("Finding the song on YouTube Music…", None);
    let query = format!("{} {}", track.artist, track.title);
    let search = format!("https://music.youtube.com/search?q={}#songs", encode(query.trim()));
    let mut results = Vec::new();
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
                results.push((id.to_string(), title.to_string()));
            }
        },
    )?;
    best_match(results, &track.title).ok_or_else(|| format!("Couldn't find \"{}\" on YouTube Music.", track.title))
}

/// The first result with the same title, else the first whose title contains it (a
/// parody or a live version usually changes the title), else the first result.
fn best_match(results: Vec<(String, String)>, title: &str) -> Option<String> {
    let wanted = words(title);
    let rank = |found: &str| {
        let found = words(found);
        if found == wanted {
            0
        } else if found.contains(&wanted) {
            1
        } else {
            2
        }
    };
    let (_, (id, _)) = results
        .into_iter()
        .enumerate()
        .min_by_key(|(i, (_, found))| (rank(found), *i))?;
    Some(id)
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
        "YouTube Music's closest match, maybe a different version"
    } else {
        "from YouTube Music"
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
            seconds: None,
        }
    }

    #[test]
    fn reads_a_spotify_track_page() {
        let track = track_from_spotify_page(include_str!("fixtures/spotify-track.html")).unwrap();
        assert_eq!(
            track,
            Track {
                seconds: Some(214.0),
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
            .contains("YouTube link"));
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
        let song = r#"{"resultCount":1,"results":[{"wrapperType":"track","kind":"song","trackName":"Never Gonna Give You Up","artistName":"Rick Astley","trackTimeMillis":213573}]}"#;
        assert_eq!(
            track_from_itunes(song).unwrap(),
            Track {
                seconds: Some(213.573),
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
        let track = r#"{"id":14408104,"title":"Never Gonna Give You Up","duration":211,"artist":{"id":6160,"name":"Rick Astley"},"type":"track"}"#;
        assert_eq!(
            track_from_deezer(track).unwrap(),
            Track {
                seconds: Some(211.0),
                ..rick()
            }
        );
        assert!(track_from_deezer(r#"{"error":{"type":"DataException","message":"no data","code":800}}"#).is_err());
    }

    #[test]
    fn matches_by_title() {
        let results = |titles: &[&str]| {
            titles
                .iter()
                .enumerate()
                .map(|(i, t)| (i.to_string(), t.to_string()))
                .collect::<Vec<_>>()
        };
        // YouTube Music's order for "Rick Astley Never Gonna Give You Up" on 2026-12-14.
        let found = results(&[
            "Never Gonna Give You Up",
            "Never Gonna Give A Fuck (Parody)",
            "Never Gonna Give You Up",
        ]);
        assert_eq!(best_match(found, "Never Gonna Give You Up").as_deref(), Some("0"));
        let found = results(&["Never Gonna Give A Fuck (Parody)", "Never Gonna Give You Up"]);
        assert_eq!(best_match(found, "Never Gonna Give You Up").as_deref(), Some("1"));
        let found = results(&["Song (Live)", "Song - Remastered 2011"]);
        assert_eq!(best_match(found, "Song").as_deref(), Some("0"));
        let found = results(&["Something else", "Other"]);
        assert_eq!(best_match(found, "Song").as_deref(), Some("0"));
        assert_eq!(best_match(vec![], "Song"), None);
        assert_eq!(words("Don't Stop Me Now - 2011 Mix"), "don t stop me now 2011 mix");
    }

    #[test]
    fn notes_a_different_version() {
        let track = || Track {
            title: "Song".into(),
            artist: "Band".into(),
            seconds: Some(200.0),
        };
        assert_eq!(matched_song(track(), Some(203.0)).note, "Band · from YouTube Music");
        assert_eq!(matched_song(track(), None).note, "Band · from YouTube Music");
        assert_eq!(
            matched_song(track(), Some(260.0)).note,
            "Band · YouTube Music's closest match, maybe a different version"
        );
    }

    #[test]
    fn explains_yt_dlp_errors() {
        let private = "WARNING: x\nERROR: [youtube] dQw4w9WgXcQ: Video unavailable. This video is private\n";
        assert_eq!(
            explain(private),
            "Couldn't get this link: Video unavailable. This video is private"
        );
        assert_eq!(
            explain("ERROR: Unsupported URL: https://example.com/"),
            "emo can't download from this site."
        );
        assert_eq!(explain(""), "yt-dlp stopped without saying why.");
        let missing = "ERROR: [generic] song: Unable to download webpage: HTTP Error 404: Not Found (caused by <HTTPError 404: Not Found>)";
        assert_eq!(
            explain(missing),
            "Couldn't get this link: Unable to download webpage: HTTP Error 404: Not Found"
        );
        let offline = "ERROR: [soundcloud] x: Unable to download JSON metadata: HTTPSConnection(host='api-v2.soundcloud.com', port=443): Failed to establish a new connection: [WinError 10013] An attempt (caused by TransportError(\"x\"))";
        assert_eq!(
            explain(offline),
            "Couldn't reach the site. Check your internet connection."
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
                note: String::new()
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
                note: String::new()
            }
        );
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
