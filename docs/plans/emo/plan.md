# emo

**Status (2026-12-14):** all six phases built. v0.1.0 was built on GitHub Actions as a draft release, installed on the owner's PC and checked end to end. Publishing it and making the repo public wait for the owner's call on rewriting the history (see *Open*).

emo is a Windows desktop app that slows down or speeds up a song and adds reverb. The song comes from a local file or a link, and anyone can download emo from the repo's GitHub Releases.

## Owner's calls

- 2026-12-14: an app called emo that takes a music file or a link (YouTube, Spotify, SoundCloud "etc"), with speed and a reverb slider. No downloaded song files may stay on disk ("i just dont want it to leave leaks").
- 2026-12-14: "as lightweight as possible in terms of coding. Performant, small size".
- 2026-12-14: "It should also be made for other users to be able to download it on github".
- 2026-12-14: "recommended" for all five choices below, and yes to the downloads, the GitHub repo (private until the first release, then public) and the auto-mode line for this repo.

## Design

**Shell:** Tauri 2. The window is plain HTML, CSS and JS in `ui/` (no framework, no bundler, no npm packages in the app). The Rust side in `src-tauri/` runs the helper programs, handles the temp folder, writes exports and shows the save dialog.

**Sound:** Web Audio in the window, built-in nodes only. An `AudioBufferSourceNode` plays the decoded song, with `playbackRate` as the speed, so pitch follows speed. A `ConvolverNode` plays a hall impulse response generated from a seeded noise generator, mixed with the dry signal by equal-power gains. Export renders the same graph in an `OfflineAudioContext`, so the file matches what was heard.

**Links:** yt-dlp downloads the original audio stream (no conversion). Spotify, whose audio is DRM-locked, is matched instead: emo reads the track page's `og:title`, `music:musician_description` and `music:duration` tags, searches YouTube Music's Songs section through yt-dlp (`music.youtube.com/search?q=…#songs`), and picks the result closest in length. Rust reads pages with Windows' `curl.exe`.

**No leftovers:** each fetch downloads into `%TEMP%\emo\<pid>\<n>\`, and emo deletes that folder as soon as it has read the file. yt-dlp's own temp files (its PyInstaller unpack folder, QuickJS script files) go there too, through its `TEMP` and `TMP`. A job object with kill-on-close ties every child process to emo. Startup and exit delete the folders of emo processes that are no longer running.

**Tools on users' PCs:** emo fetches `yt-dlp.exe` and QuickJS-NG's `qjs.exe` into its local data folder on the first pasted link, and updates yt-dlp at most once a day. yt-dlp prefers Deno or Node when the user has one. MP3 export uses LAME compiled into emo.exe (`mp3lame-encoder`). emo writes WAV files itself.

### The five choices (owner picked the recommended option of each, 2026-12-14)

1. **Speed change: built-in `playbackRate`.** *Pros:* no extra code, least CPU. *Cons:* Chromium's linear interpolation dulls the top octave slightly (calculated, not measured: about −1 dB at 10 kHz, −3 dB at 15 kHz, −4 dB at 18 kHz at 48 kHz output) and leaves faint aliasing above ~19 kHz when sped up. Rejected: an own windowed-sinc resampler in an AudioWorklet (*Pros:* full treble, no artifacts; *Cons:* about 80 lines, a little CPU).
2. **No keep-pitch switch.** *Pros:* no library; the slider does what slowed and sped-up songs do. *Cons:* no slower version in the original key. Rejected: signalsmith-stretch (*Pros:* keeps the key; *Cons:* a library, watery artifacts at big changes).
3. **JavaScript runtime for YouTube: QuickJS-NG, with Deno or Node used first when installed.** *Pros:* `qjs.exe` is 1.9 MB. *Cons:* QuickJS speed unmeasured (phase 4 times it); yt-dlp's wiki lists no access limits for it. Rejected: always Deno (*Pros:* fast, sandboxed; *Cons:* a 44 MB zip on each user's first YouTube link).
4. **Windows only.** *Pros:* every release is tested on the owner's PC; the job object covers every user. *Cons:* no Mac or Linux users. Rejected: all three systems (*Cons:* untested builds, different audio decoders, per-system crash cleanup).
5. **MIT licence.** *Pros:* others may use and rebuild emo, which LAME's LGPL needs. *Cons:* anyone can ship their own version. Rejected: no licence (conflicts with LAME's LGPL).

## Phases

1. [Skeleton](01-skeleton.md)
2. [Open a file](02-open-a-file.md)
3. [Sliders](03-sliders.md)
4. [Links](04-links.md)
5. [Export](05-export.md)
6. [Release](06-release.md)

## Open

- Owner: two commits (phase 1 and phase 4) hold details of the development PC: its Windows user folder and the name of a firewall rule. The current files no longer do. Rewrite the history and force-push `main` and the `v0.1.0` tag, or make the repo public as it is.
- Me, after that call: publish the v0.1.0 draft release and make the repo public.
- Owner: whether GitHub Actions should cache compiled Rust packages (`Swatinem/rust-cache`, a third-party action) to make later release builds faster.
- Owner: ALAC and AIFF files don't load (WebView2 can't decode them). Supporting them would need a decoder in emo; left out unless the owner wants it.
- Owner: QuickJS made opening a YouTube link take 12.5 s against Node's 3.5 s (`docs/links.md`, *Helpers*). Keep QuickJS (1.9 MB), or switch to Deno (a 44 MB zip), for users without Node or Deno.
- Owner: SoundCloud is untested, because a firewall rule on the development PC blocks its API (`docs/links.md`, *Measured*).
- Me, phase 6: install the v0.1.0 build on the owner's PC, then publish the release and make the repo public.
