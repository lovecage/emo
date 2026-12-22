# Building and releasing

## Building

You need Rust only. `cargo build --release --bin emo` makes `target/release/emo.exe`. `build.rs` writes the exe's icon (`icons/icon.ico`), its manifest (per-monitor display scaling, Windows' version 6 controls) and its version into a resource file itself, so no resource compiler is needed.

The installer carries emo.exe, so it's built after it, with `EMO_EXE` naming it:

```
cargo build --release --bin emo
$env:EMO_EXE = "$PWD\target\release\emo.exe"
cargo build --release --bin emo-setup --features setup
```

## Installing

`emo_<version>_x64-setup.exe` (`src/bin/emo-setup.rs`, `src/setup.rs`) shows a small window in emo's look; it replaced Tauri's NSIS installer in 0.4.0 (the owner's pick, 2026-12-17). Its buttons and checkbox are Windows' own controls that emo paints, so Tab, Enter, Esc and screen readers work as in any installer. Install:
1. Closes any emo running from the install folder (it gives Spotify back as it closes), ending one that hasn't closed after `CLOSE_WAIT`.
2. Puts emo.exe in `%LOCALAPPDATA%\emo`, where Tauri's installer put it: written beside the old one first, which moves aside as an update moves it (`docs/updates.md`).
3. Deletes Tauri's `uninstall.exe` if it's there.
4. Makes a Start menu shortcut, and a desktop one when its box stays ticked.
5. Writes the `UNINSTALL_KEY` entry in Windows' installed apps as Tauri's installer wrote it, with `"…\emo.exe" --uninstall` to uninstall.

A copy installed by an installer before 0.4.0 updates over it cleanly, and keeps its old uninstaller until the new installer runs.

`emo.exe --uninstall` uninstalls: it closes any running emo, deletes the shortcuts that open emo, the installed-apps entry, and with "also delete emo's data" ticked, `%LOCALAPPDATA%\app.emo`. Its own folder can't go while it runs, so Windows' command prompt, started hidden, deletes it once emo has exited, trying `DELETE_TRIES` times a second apart.

With `EMO_SETUP_TEST` naming a folder, the installer and the uninstaller work in that folder and under a test entry, `emo-test`, so the end-to-end test leaves the real install alone (`docs/testing.md`).

## Releasing

Pushing a `v*` tag runs `.github/workflows/release.yml` on GitHub's Windows runner: the tests, the release build, the installer, and a draft release with `emo_windows_x64.exe` and `emo_<version>_x64-setup.exe`, published by hand after a check. The tag's version must be the one in `Cargo.toml`: the installer writes it into installed apps, and the updater compares it (`docs/updates.md`).

0.4.0, the first all-Rust emo, was released on 2026-12-17: the workflow took 7 min 45 s, and the draft's two files were downloaded and checked (the exe opens; the installer passed `e2e setup`) before it was published.

Measured on 2026-12-22: 0.5.0's `emo.exe` is 3.9 MB and its installer 4.2 MB. Idle with no song, emo is one process with 75 MB of private memory. The same for 0.4.0: 3.0 MB, 3.3 MB and 73 MB, its window showing 67 ms after it started. 0.3.0, the last with an HTML window, was eight processes and 236 MB.
