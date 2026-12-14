# Phase 4: Links

- A link box and paste anywhere (Ctrl+V).
- Fetching `yt-dlp.exe` with `curl.exe` into emo's local data folder, with progress, and Deno when the PC has no Node or Deno. QuickJS-NG at first; replaced by Deno on 2026-12-14.
- Updating yt-dlp in the background at startup, at most once a day, and once more after a failed download.
- Direct sites through yt-dlp: `--no-playlist`, best audio stream, `--js-runtimes node` and `quickjs:<path>`, `--cache-dir` in emo's data folder, `TEMP` and `TMP` set to the fetch folder.
- Spotify matching (see the plan's *Links*); album, playlist and artist links are refused.
- A progress bar with Cancel; errors in plain words.
- Time a YouTube fetch under QuickJS; check Apple Music and Deezer links.
