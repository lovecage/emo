# Updates

emo updates itself when it starts, from the repo's latest GitHub release, with its own updater (the owner's call, 2026-12-14). The code is `src/update.rs`.

## On launch

1. `update::at_launch` runs in a thread from setup. A development build (`debug_assertions`) stops here, so it never replaces itself with a release.
2. emo asks GitHub's API for the latest release (`LATEST`) with curl, in a job. Offline, or with no answer it can read, it carries on quietly. GitHub caches that answer for 60 seconds (`Cache-Control: max-age=60`, seen 2026-12-18), so for about a minute after a release is published, emo may still be told the previous one is latest and start without updating.
3. When the release's version is newer than emo's own (`CARGO_PKG_VERSION`, compared as numbers), the window says "updating emo to <version>…", with a ring that closes around him as the download comes in, unless emo is in use (step 5) or a load's status line is showing.
4. emo downloads the release's `ASSET`, `emo_windows_x64.exe`, next to its own exe, as `<exe>.<pid>.new` (written as a part file first), and checks its SHA-256, computed with Windows' `BCryptHash`, against the `digest` GitHub lists for the file. A mismatch deletes the download, and the status line says so.
5. A running exe can be renamed but not replaced: emo renames itself to `<exe>.<pid>.old` and renames the download to its own name. An installed copy (its folder is the `InstallLocation` of the `UNINSTALL_KEY` entry, `src/setup.rs`) gets that entry's `DisplayVersion` updated, so Windows' installed apps show the new version.
6. What happens next depends on whether emo is in use (`App::in_use`): a song loaded, a load or an export running, the spotify tab open, or text in the link box.
   - **Not in use:** the window is handed over. emo starts the new exe with `HANDOFF_FLAG`, its window's handle and its place (`update::Handoff`, from `GetWindowPlacement`). The new emo opens its window in that place, maximized if the old one was, draws it, then closes the old window, after checking it's still an emo window of another process. The window seems to stay put. Measured on 2026-12-18: the old window closed 347 ms after the new emo started. Should the new emo end before it has closed the old one, the old window stays and says "couldn't start emo <version>: it starts next time".
   - **In use:** nothing is closed. The status line says "emo <version> starts next time", unless a load's status line is showing, and the next launch runs the new exe.

   Spotify mode and the temp folders are tidied when the old emo exits, as always.

Every copy, installed or not, updates from the same exe: the installer puts that same program in place (`docs/release.md`). A copy installed by the installers before 0.4.0 keeps their `uninstall.exe`, which still works.

## Leftovers

At each launch `update::sweep` deletes, beside the exe, the replaced `<exe>.<pid>.old` (retried `OLD_FILE_TRIES` times while the old emo may still be closing) and any `<exe>.<pid>.new` download whose emo is gone. It touches no other file there: a downloaded exe may sit in the user's Downloads folder.

## Trust

emo trusts GitHub's HTTPS download and the SHA-256 GitHub lists for the file, as it does for yt-dlp and Deno; there's no signature of emo's own. Copies older than 0.3.0 have no updater and update by hand once.

Measured on 2026-12-14: a release build labelled 0.2.0, in a folder of its own, found 0.2.1, downloaded it, matched GitHub's SHA-256, swapped itself out and restarted as 0.2.1 about 1.5 s after it started.
