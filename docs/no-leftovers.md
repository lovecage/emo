# No leftover files

emo never leaves a downloaded song on disk (the owner's call, 2026-12-14: "i just dont want it to leave leaks"). The code is in `src/temp.rs`.

## Temp folders

- Each fetch gets its own folder from `temp::new_dir()`: `%TEMP%\emo\<emo's pid>\<n>\`.
- emo deletes it with `temp::remove()` as soon as the file has been read into memory. The song then lives only in memory.
- `remove()` retries for about two seconds while a file is still held (a helper that was just killed, an antivirus scan). Whatever stays is deleted by a later sweep.
- At exit, `temp::remove_own()` deletes the process's folder, and `%TEMP%\emo` too once it is empty.
- At startup, `temp::sweep()` deletes every folder under `%TEMP%\emo` whose emo process is no longer running: what a crash or a power cut left. A folder whose process can't be opened because access was denied counts as running.

## Helper programs

- Every helper (yt-dlp, curl) starts through `Job::spawn`, which puts it in a Windows job object with kill-on-close.
- Killing or dropping the `Job` kills the helper and every process it started. yt-dlp.exe is a PyInstaller bootloader that starts a second process, so a plain `Child::kill` would leave the real download running.
- If emo ends in any way, a crash included, Windows closes its job handles and kills the helpers.
- At exit, `Job::kill_all()` kills every open job before emo deletes its folder, so no helper still holds a file.
- A helper joins its job a moment after it starts. yt-dlp and curl start no child process that early.
- emo itself is in no job.
- One process is started outside the jobs on purpose: Spotify mode's guard, which is emo itself waiting for emo to end, so that it can put Spotify's volume-mixer level back after a crash. It exits once it has, and holds no file (`docs/live.md`, *Putting Spotify's level back*).
- yt-dlp's `TEMP` and `TMP` point at the fetch's folder (`tools::yt_dlp`). yt-dlp.exe unpacks itself (PyInstaller) into a temp folder on every run, and its JavaScript runtime may get scripts as temp files. Both land in emo's folder, so a killed yt-dlp leaves nothing in the user's own temp folder.
- A helper fetched into `%LOCALAPPDATA%\app.emo\bin` is written as `<name>.<pid>.part` first. Startup deletes the parts whose process is gone (`docs/links.md`, *Helpers*).
- An update is downloaded beside emo's exe, and the exe it replaces is renamed there; the next launch deletes both (`docs/updates.md`, *Leftovers*). The installer replaces a running emo.exe the same way (`docs/release.md`).
- At each start, emo deletes `%LOCALAPPDATA%\app.emo\EBWebView`, the browser data emo's window kept until 0.4.0.

## Measured

On 2026-12-14, emo was killed hard in the middle of a Bandcamp download:
- yt-dlp's two processes ended with it.
- The fetch folder held 142 files (yt-dlp's unpacked runtime and the partial download).
- The next launch deleted them all, and `%TEMP%\emo` with them.

Cancel ended both yt-dlp processes and left no files. After every finished, failed and cancelled fetch, `%TEMP%\emo` held no files.
