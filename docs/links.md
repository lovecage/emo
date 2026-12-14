# Links

A pasted link becomes audio in `src-tauri/src/link.rs`; the helper programs are in `src-tauri/src/tools.rs`. The window's side is `loadLink` in `ui/main.js`.

## The flow

1. The window calls `fetch_link` with a `Channel` for status lines. A newer fetch or Cancel (`cancel_fetch`) kills the older fetch's job, and that fetch ends with the error `"cancelled"`, which the window ignores.
2. `tools::ensure` downloads whichever helper is missing (see *Helpers*).
3. A link to a DRM-locked service is turned into a YouTube Music link (see *Locked services*).
4. yt-dlp downloads the original audio stream into the fetch's temp folder (`docs/no-leftovers.md`).
5. emo reads the file into memory and deletes the folder. `fetch_link` returns the song's names, and the window collects the bytes with `take_audio`. The bytes come back separately because a channel message isn't ordered against the command's reply.

A link without `http://` or `https://` is refused. The window adds `https://` to a link pasted without it (`youtu.be/…`). Pasting a link anywhere in the window loads it, and so does dropping one.

## yt-dlp's options

- `FORMAT` picks the best audio stream whose codec the window decodes (Opus, AAC, MP3, Vorbis, FLAC), then any audio stream, then any file with audio. Nothing is converted, so there is no quality loss before export.
- `--no-playlist --playlist-items 1`: a video link with a playlist attached plays only the video, and a playlist link plays its first entry.
- `--print after_move:emo-info …` gives the file's path and the song's names. `--progress-template` with `--progress-delta` limits progress lines to a few per second.
- `--ignore-config`, so a user's own yt-dlp config can't change emo's downloads.
- Names: the title is `track`, else `title`. The artist is the first of `artist`, `creator`, `uploader` and `channel`.
- An error is yt-dlp's last `ERROR:` line, without its `[extractor] id:` prefix and `(caused by …)` tail. Connection failures become "Check your internet connection".

## Locked services

Spotify, Apple Music and Deezer don't allow their audio to be downloaded, so emo reads each song's title, artist and length:
- **Spotify:** the track page's `og:type` (must be `music.song`), `og:title`, `music:musician_description` and `music:duration` tags. Fixture: `src-tauri/src/fixtures/spotify-track.html`.
- **Apple Music:** `https://itunes.apple.com/lookup?id=<song>`. The song id is the `i=` parameter of an album link, or the last part of a `/song/` link.
- **Deezer:** `https://api.deezer.com/track/<id>`. Share links are followed to the track page first.

Album, playlist and artist links are refused: emo takes one song at a time. emo then searches YouTube Music's Songs section (`music.youtube.com/search?q=<artist> <title>#songs`), the first `MATCH_RESULTS` results.

The search results carry only an id and a title (checked 2026-12-14), so `best_match` ranks by title:
1. the same words;
2. a title that contains the song's title;
3. the first result.

For "Rick Astley Never Gonna Give You Up", the second result was a parody. After the download, a length more than `MATCH_TOLERANCE` away from the service's adds "maybe a different version" to the line under the title.

## Helpers

- emo downloads `yt-dlp.exe` (latest release) and QuickJS-NG's `qjs.exe` (pinned in `QJS_URL`) with Windows' `curl.exe` into `%LOCALAPPDATA%\app.emo\bin\`. Each goes through a `.part` file, so a broken download never takes the program's place.
- yt-dlp needs a JavaScript runtime for YouTube. emo enables Node and QuickJS, and yt-dlp uses the first one present, in its own order: Deno, Node, QuickJS.
  - Measured on 2026-12-14, opening a YouTube link took 3.5 s with Node and 12.5 s with QuickJS, warm cache or not.
  - Without any runtime it took 2.1 s, with a warning that this mode is deprecated and can miss formats.
- yt-dlp's cache is `%LOCALAPPDATA%\app.emo\cache\`.
- Updates:
  - At startup, in the background, `yt-dlp -U` runs if `bin\yt-dlp.checked` is older than `UPDATE_EVERY`.
  - A failed fetch runs it and retries once, unless it was checked within `RETRY_UPDATE_AFTER`.
  - `tools::LOCK` keeps an update from replacing yt-dlp.exe while a fetch runs it.
  - The stamp's time is set with `set_modified`, because rewriting an empty file leaves its time unchanged on Windows.

## Measured on 2026-12-14

- From a clean install, a YouTube link took 11.6 s. Fetching both helpers took about 1.3 s of that.
- Spotify, Apple Music and Deezer links took 10 to 12 s. Bandcamp took 8.7 s.
- SoundCloud couldn't be tested on the development PC. An outbound firewall rule there blocks the CloudFront addresses that `api-v2.soundcloud.com` resolves to, and plain `curl` fails the same way.
