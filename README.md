# emo

Slow a song down or speed it up, add reverb, and save it as an MP3 or WAV. Open a music file, or paste a link from YouTube, SoundCloud, Bandcamp, Spotify, Apple Music, Deezer and the other sites [yt-dlp](https://github.com/yt-dlp/yt-dlp) supports.

For Windows 10 and 11.

## Download

1. Open the [latest release](../../releases/latest).
2. Download `emo_<version>_x64-setup.exe` to install emo, or `emo_windows_x64.exe` to run it without installing.
3. Windows may say "Windows protected your PC", because emo isn't code-signed. Click **More info**, then **Run anyway**.

## Use

The window moves with the music and takes its colours from the song's cover. It draws nothing while it's minimized or hidden behind other windows. emo has two tabs.

**song** plays a file or a link:
- Drop a song on the window, click **open a file**, or paste a link. Ctrl+V anywhere in the window pastes a link too. The song starts playing as soon as it's in.
- **speed** slows the song down or speeds it up, and the pitch follows, like a record played slower or faster.
- **reverb** adds a large hall.
- Click the waveform to jump to a place in the song.
- The small slider beside the title is the volume. emo remembers it, and it doesn't change an export.
- **export** saves what you hear as an MP3 (320 kbps) or a WAV.

**spotify** plays the Spotify app's own sound through emo, live:
- Open Spotify and play a song, then open the tab. emo turns Spotify down in the Windows volume mixer so that you hear only emo's version, and turns it back up when you leave the tab or close emo.
- **speed** slows Spotify down, from 0.5× to 1×; it can't speed Spotify up. Slowed, emo falls behind Spotify, so every so often it pauses Spotify for a few seconds and moves it back a second, then joins the sound so that you don't hear the pause. Spotify's window shows those pauses.
- Pause, next, previous and seeking in Spotify still work. emo's play button plays and pauses Spotify.
- The small slider beside the title is the only volume that counts: moving Spotify's own slider doesn't change how loud emo plays, except at 0 or muted, where there's nothing to play.
- When you leave the tab, Spotify goes back to what you last heard.
- It needs Windows 11, or Windows 10 build 20348 or later. There's no export in this tab.

Double-click a slider to reset it. **Space** plays and pauses.

emo opens MP3, WAV, FLAC, AIFF, AAC and ALAC (M4A), OGG and Opus files, and the audio of MP4 and WebM videos.

Spotify, Apple Music and Deezer don't allow downloads, so for their links emo plays the same song from YouTube Music. The line under the title says so. If the match's length differs from the original, it adds "maybe a different version". To choose the version yourself, paste its YouTube link instead.

## What emo keeps on your PC

- **Songs: nothing.** A link's audio is downloaded into a temporary folder (`%TEMP%\emo`), read into memory, and the folder is deleted straight away. If emo crashes, its next start deletes what was left.
- **Helpers:** emo downloads its helpers from GitHub into `%LOCALAPPDATA%\app.emo\bin`:
  - yt-dlp, the downloader, about 24 MB, the first time you paste a link. emo updates it at most once a day.
  - Deno, which yt-dlp needs for YouTube, the first time you paste a YouTube, Spotify, Apple Music or Deezer link. It's a 44 MB download and 97 MB on disk. emo skips it if Node.js 22 or later, or Deno, is already installed.
- **Other data:** `%LOCALAPPDATA%\app.emo` also holds yt-dlp's cache, the volume of each tab and where Spotify's own volume slider was. While the spotify tab is open it holds `spotify-level.json`, Spotify's volume-mixer level, so that emo can put it back even after a crash or a power cut; the file goes once the level is back.

emo updates itself when it starts: when a newer release is out, it downloads it from GitHub, checks it, and restarts as the new version within a few seconds.

emo has no account, ads or tracking. It connects only to:
- the sites of the links you paste, for the song and its cover;
- GitHub, for the helpers and for emo's own updates;
- YouTube Music, Apple's song lookup and Deezer's song lookup, to match songs from Spotify, Apple Music and Deezer.

## Uninstall

- **Installed:** Settings → Apps → Installed apps → emo → Uninstall. Tick "also delete emo's data" to remove `%LOCALAPPDATA%\app.emo` too.
- **Run without installing:** delete `emo_windows_x64.exe` and the `%LOCALAPPDATA%\app.emo` folder.

## Build

You need [Rust](https://rustup.rs).

```
cargo run --release          # runs emo
```

The installer is built after emo itself; [docs/release.md](docs/release.md) has the steps. Pushing a `v*` tag builds both on GitHub Actions and attaches them to a draft release.

Tests:

```
cargo test
cargo run --example e2e -- play <a song file>
cargo run --example e2e -- link <a link>
```

The end-to-end scenarios are in [docs/testing.md](docs/testing.md), and how emo works is in [docs/](docs/).

## Licence

emo is [MIT](LICENSE). It includes [LAME](https://lame.sourceforge.io) (LGPL-3.0) through [mp3lame-encoder](https://github.com/DoumanAsh/mp3lame-encoder), [Symphonia](https://github.com/pdeljanov/Symphonia) (MPL-2.0), [opus-rs](https://github.com/restsend/opus-rs) (BSD-3-Clause) and [RustFFT](https://github.com/ejmahler/RustFFT) (MIT or Apache-2.0), and it downloads [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense) and [Deno](https://github.com/denoland/deno) (MIT).
