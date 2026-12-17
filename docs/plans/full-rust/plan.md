# Full Rust

**Status (2026-12-17):** all five phases done and merged; waiting on the owner's listen.

emo drops its HTML window and WebView2: the sound and the window are Rust. None of emo's own code is HTML, CSS or JavaScript, and Node leaves the build. LAME stays C.

## The owner's calls

- 2026-12-17: "convert emo to full rust", then "sure" to the plan below with its three recommended picks: emo draws its own window with Direct2D and DirectWrite, one windowed-sinc resampler for rate and speed, and emo's own setup program in Rust. Downloads approved: `symphonia`, `rustfft`, `opus-rs`.
- This replaces "Built-in Web Audio … before libraries" from the 2026-12-14 requirements: Web Audio goes, and Symphonia decodes.

## Design

**Pros**
- One process instead of eight. Measured on 2026-12-17, release 0.3.0 idle with no song: emo.exe and seven WebView2 processes, 236 MB private memory.
- Runs on Windows 10 PCs without the WebView2 runtime; the installer stops fetching it.
- Export renders in Rust and feeds LAME directly: no 174 MB body from the window, and a faster reverb render than the 15–18 s measured for a 7.5-minute song (`docs/export.md`).
- Spotify mode's sound stays in one process: `ring.rs`'s WebView2 shared buffer, `live.js` and `live-worklet.js` go, and the player no longer waits on a page's main thread.
- ALAC and AIFF open.
- The build needs only Rust.

**Cons**
- WebM Opus keeps its last packet's padding (13.5 ms at the end of a test file): Symphonia's WebM reader doesn't pass it on.
- What the browser did for free is emo's code: following a new default output device, focus and Tab order, arrow keys on sliders, high contrast, screen readers.
- The song tab's volume resets to full once: WebView2's storage can't be read without it.
- The link box's right-click menu and selection colours are Windows' own.

### The window

emo draws its window with Direct2D and DirectWrite through the `windows` crate. The link box is a Windows edit control. UI Automation providers expose every control to screen readers and to the end-to-end test. Drag and drop of files and links goes through an own `IDropTarget`.

### The sound

- `sound::decode`: Symphonia (with an Opus adapter on `opus-rs`) decodes a whole file into memory at its own sample rate.
- One windowed-sinc resampler reads the song at `speed × file rate ÷ device rate`, its cutoff lowered when that step passes 1, so a sped-up song doesn't alias. The spotify tab uses the same one.
- The reverb convolves with the same seeded hall in uniform FFT partitions. The hall's silent start (`REVERB_PREDELAY`) is longer than a partition, so the partition delay is taken out of the impulse and the reverb lands where plain convolution puts it.
- The player is a WASAPI shared-mode render thread. It follows the default output device and survives a device's removal.
- Export runs the same resampler and reverb, with larger partitions, on a thread.

### Spotify mode

The capture, the join and the worker stay. The feeder moves sound from `join::Stream` into a ring inside emo instead of the WebView2 buffer, keeping only `AHEAD` out of the stream so a cut can still drop what isn't heard.

### The installer

`emo_<version>_x64-setup.exe` is a small Rust program carrying emo.exe. It installs into the folder and uninstall entry Tauri's NSIS installer used, so earlier installs update over it. Uninstalling opens its window with a choice to delete emo's data.

### Phase 1, measured on 2026-12-17

- Decoding against ffmpeg, from one generated signal (`decodes_like_ffmpeg`): MP3, FLAC, AAC in M4A and MP4, Vorbis, Opus in Ogg and WebM, ALAC, AIFF and WAV line up sample for sample at ffmpeg's length; differences −76 dB or lower. A YouTube Opus stream (format 251): −76 dB.
- Symphonia refuses HE-AAC (YouTube format 139), so a file Symphonia can't read goes to Windows' Media Foundation, which plays it in line with ffmpeg (−31 dB: the two rebuild the high band differently). This keeps a format the window played; it isn't in the plan above.
- Symphonia's MP4 reader ignores edit lists, so emo reads the edit itself: AAC's priming frames are cut as ffmpeg cuts them.
- The hall matches `impulseChannels` to 1e-5 at 48 and 44.1 kHz; live and export convolution match plain convolution.
- Release build: 7.5 minutes of output at 0.8× with 35% reverb render in 1.15 s. The live reverb takes 0.54% of one core; its slowest 10 ms chunk took 2 ms.
- The player on the default device at volume 0: 48 kHz, its clock in real time at 1× and 0.5×, pause, seek and the song's end.

#### Phase 5, on 2026-12-17

Release build, through UI Automation (`docs/testing.md`): `formats` (13 files, HE-AAC and WebM Opus among them, and a broken one refused), `play`, `link` (YouTube, a bare `youtu.be/` link, a 404), `render` (MP3 and WAV through the save dialog, checked with ffprobe), `live 20 1`, `live 75 0.8`, `hold` and `setup` all passed. The spotify tab matches 0.3.0's screenshot. Drawing only on change took playback from 4.3% to 1.6% of one core.

## Phases 2 to 4, on 2026-12-17

- Phases 2 and 3 were built together: the window needed links, export, updates and Spotify mode without Tauri to build at all.
- The window matches 0.3.0's, screenshot to screenshot, with no song and with a song in. ClearType needed an opaque render target; the select's arrow is Chromium's chevron.
- The installer test (`e2e setup`, in a test folder) passed: install, shortcuts, the installed-apps entry, install again over a running emo, uninstall with the data.
- Release build: emo.exe 3.0 MB, the installer 3.3 MB; idle, one process at 73 MB private memory, the window up 67 ms after start.

### Phase 5, on 2026-12-17

Release build, through UI Automation (`docs/testing.md`): `formats` (13 files, HE-AAC and WebM Opus among them, and a broken one refused), `play`, `link` (YouTube, a bare `youtu.be/` link, a 404), `render` (MP3 and WAV through the save dialog, checked with ffprobe), `live 20 1`, `live 75 0.8`, `hold` and `setup` all passed. The spotify tab matches 0.3.0's screenshot. Drawing only on change took playback from 4.3% to 1.6% of one core.

## Phases

1. The sound in Rust: decode, resampler, reverb, player, export render, with unit tests and an Opus check against ffmpeg.
2. The window: both tabs drawn to match, every control, keyboard, drag and drop, paste, dialogs, DPI, high contrast, UI Automation. Old and new sent side by side.
3. Wiring and Tauri out: links, export, updates, Spotify mode on the in-process ring, the volume file, WebView2's leftover folder deleted, the crate at the repo root, `ui/` and Node gone.
4. Release: `build.rs` resources, the setup program, the release workflow with `gh`, the end-to-end test in Rust over UI Automation, docs.
5. One test pass: `cargo test`, `cargo fmt --check`, the end-to-end runs, and measurements against 0.3.0 (memory, exe size, start time, export time).

## Open

- The owner: a listen to the new window and to the sinc resampler's sound, slowed and sped up; then a `v0.4.0` tag releases it (`docs/release.md`).
