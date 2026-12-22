# Links

A pasted link becomes audio in `src/link.rs`; the helper programs are in `src/tools.rs`. The window's side is `load_link` in `src/ui/app.rs`.

## The flow

1. The window runs `Fetches::fetch` on a thread, with a callback for status lines. A newer fetch, a file opened meanwhile, or Cancel (`Fetches::cancel`) kills the older fetch's job, and that fetch ends with the error `CANCELLED`, which the window ignores.
2. `tools::ensure` downloads whichever helper is missing (see *Helpers*).
3. A link to a DRM-locked service is turned into a YouTube Music link (see *Locked services*).
4. yt-dlp downloads the original audio stream into the fetch's temp folder (`docs/no-leftovers.md`).
5. emo reads the file into memory and deletes the folder. `fetch` returns the bytes and the song's names, and the window decodes the bytes on another thread (`docs/sound.md`).

A link without `http://` or `https://` is refused. The window adds `https://` to a link pasted without it (`youtu.be/…`). Pasting a link anywhere in the window loads it, and so does dropping one.

## yt-dlp's options

- `FORMAT` picks the best audio stream whose codec emo decodes (Opus, AAC, MP3, Vorbis, FLAC), then any audio stream, then any file with audio. Nothing is converted, so there is no quality loss before export.
- `--no-playlist --playlist-items 1`: a video link with a playlist attached plays only the video, and a playlist link plays its first entry.
- `--print after_move:emo-info …` gives the file's path and the song's names. `--progress-template` with `--progress-delta` limits progress lines to a few per second.
- `--ignore-config`, so a user's own yt-dlp config can't change emo's downloads.
- Names: the title is `track`, else `title`. The artist is the first of `artist`, `creator`, `uploader` and `channel`.
- Cover: `link::Song.art` is a picture's address: YouTube's `mqdefault.jpg`, which has no black bars; from other sites yt-dlp's smallest thumbnail that is big enough; for the locked services, their own cover of the song. `link::picture` fetches it with curl straight into memory, on a thread of its own, so a song never waits for its cover, and a cover that can't be had is simply left out.
- An error is yt-dlp's last `ERROR:` line, without its `[extractor] id:` prefix and `(caused by …)` tail. Connection failures become "Check your internet connection".

## Locked services

Spotify, Apple Music and Deezer don't allow their audio to be downloaded, so emo reads each song's title, artists, album and length:
- **Spotify:** the track page's `og:type` (must be `music.song`), `og:title`, `music:musician_description` and `music:duration` tags, and the album from `og:description` ("artists · album · Song · year"). Fixture: `src/fixtures/spotify-track.html`.
- **Apple Music:** `https://itunes.apple.com/lookup?id=<song>`. The song id is the `i=` parameter of an album link, or the last part of a `/song/` link.
- **Deezer:** `https://api.deezer.com/track/<id>`. Share links are followed to the track page first.

Album, playlist and artist links are refused: emo takes one song at a time. emo then finds the song on YouTube Music.

## Matching

emo matches the way spotDL does (`spotdl/utils/matching.py`; the owner's call, 2026-12-14):
1. **Search:** YouTube Music's own search API, the one its site uses (`YTM_SEARCH`, the web client at `YTM_CLIENT_VERSION`, the Songs filter `YTM_SONGS`), with "<artists> <title>". It's a POST through curl, its body in a file in the fetch's temp folder so titles outside the code page survive. Each result carries its title, and "artists • album • length" (`parse_songs`; fixture `src/fixtures/ytm-search.json`).
2. **Score:** each result gets `TITLE_WEIGHT` × the share of title words in common (without "feat." parts), `ARTIST_WEIGHT` × the share of the song's artists found in the result's artists or title, and `LENGTH_WEIGHT` × how close its length is (full within `LENGTH_SLACK`, nothing `LENGTH_SPAN` beyond it), plus `ALBUM_BONUS` for the same album. A title with a word from `OTHER_VERSION_WORDS` ("live", "remix", "cover", "boosted"…) that the song's title doesn't have is multiplied by `OTHER_VERSION`.
3. **Choose:** the best score; a tie goes to YouTube Music's order.

When the search API answers nothing useful (YouTube changed it), emo falls back to yt-dlp's flat search of `music.youtube.com/search?q=…#songs`, which gives ids and titles only, and the same scoring, where the title decides.

The owner's test case (2026-12-14): Spotify's "By Your Side" by Jonas Blue and RAYE, 3:21. emo 0.2.1, ranking by title alone, picked another artist's "By Your Side" at 4:30; with artists and lengths it picks Jonas Blue's at 3:22, the first result. After the download, a length more than `MATCH_TOLERANCE` away from the service's still adds "maybe a different version" to the line under the title.

## Helpers

- `tools::ensure` downloads `yt-dlp.exe` (latest release) into `%LOCALAPPDATA%\app.emo\bin\` on the first link.
- yt-dlp needs a JavaScript runtime for YouTube. Some links need one: YouTube itself, and the locked services, which are matched on YouTube Music (`needs_youtube`). For those, emo fetches Deno (`DENO_URL`, the latest Windows zip) if the PATH has no Node of `NODE_MIN` or later and no Deno of `DENO_MIN` or later. `runtime_on_path` checks the PATH once per run.
  - The zip goes into the fetch's temp folder. Windows' `tar` unpacks `deno.exe` into `bin`.
  - On 2026-12-14 the zip was 44 MB and `deno.exe` 97 MB.
- yt-dlp gets `--js-runtimes node`, plus `deno:<path>` once emo has its own Deno. yt-dlp uses the first runtime present, in its own order: Deno, then Node.
- The owner chose Deno over QuickJS-NG on 2026-12-14, after these timings of yt-dlp opening a YouTube link, warm cache or not:

  | Runtime | Time |
  |---|---|
  | Node | 3.5 s |
  | emo's Deno | 4.3–4.7 s |
  | QuickJS-NG 0.18.0 | 12.5 s |
  | No runtime | 2.1 s, with a warning that this mode is deprecated and can miss formats |

- Each helper is written as `<name>.<pid>.part` first (`part_of`), so a broken download never takes the program's place, and two emo windows fetching at once never write the same file. At startup, `sweep_parts` deletes the `.part` files and folders whose process is gone.
- `curl` and `tar` are run from Windows' System32 (`tools::system32`), so a different copy earlier on the PATH is never used.
- yt-dlp's cache is `%LOCALAPPDATA%\app.emo\cache\`.
- Updates:
  - At startup, in the background, `yt-dlp -U` runs if `bin\yt-dlp.checked` is older than `UPDATE_EVERY`.
  - A failed fetch runs it and retries once, unless it was checked within `RETRY_UPDATE_AFTER`.
  - `tools::LOCK` keeps an update from replacing yt-dlp.exe while a fetch runs it.
  - The stamp's time is set with `set_modified`, because rewriting an empty file leaves its time unchanged on Windows.

## Measured on 2026-12-14

- From a clean install with Node on the PATH, a YouTube link took 11.6 s. Fetching yt-dlp took under a second of that.
- With no Node or Deno on the PATH, the first YouTube link took 13.2 s, of which 1.8 s was fetching and unpacking Deno. Later links took 11 to 13 s.
- Spotify, Apple Music and Deezer links took 10 to 12 s. Bandcamp took 8.7 s.
- SoundCloud couldn't be tested on the development PC. An outbound firewall rule there blocks the CloudFront addresses that `api-v2.soundcloud.com` resolves to, and plain `curl` fails the same way.
