# Testing

## Unit tests

`cargo test`. They make no sound. Besides the logic, they check the sound against references: the hall against the old window's `impulseChannels`, both convolutions against plain convolution, the resampler on tones (level, aliasing, passthrough), the bass shelf's gain below, at and above its corner, the limiter's ceiling and release, the player's engine on a song's speed, end, reverb tail, and bass boost against export's.

Checks that need something only a development PC has are `#[ignore]`d and run by name:
- `cargo test decodes_like_ffmpeg -- --ignored --nocapture`, with `EMO_DECODE_FILES` naming files separated by `;` and ffmpeg on the PATH: how each decodes against ffmpeg (shift, length, difference). `EMO_DECODE_WINDOWS` checks Windows' decoders instead.
- `cargo test plays_on_the_device -- --ignored`: the player on the default output device, at volume 0.
- `cargo test --release times_a_long_render -- --ignored --nocapture` and `times_the_live_reverb`: render and reverb timings.

## End to end

`examples/e2e.rs` starts emo and drives it through UI Automation, as a screen reader would, then closes it. With `EMO_E2E` set, emo opens without taking the keyboard, plays songs at no volume, saves no volume, and opens the file the variable names, so the scenarios can run while someone uses the PC. `formats` opens its files through Windows' real open dialog, and `render` saves through the save dialog: the path is typed into the file name box a character at a time and read back before the dialog's OK, since the save dialog ignores text set from outside and would save under its suggested name in Documents. `cargo run --example e2e -- <scenario>`; `--exe <emo.exe>` tests another build (the default is the debug build). Spotify's sound plays on the PC, turned down with the tab's own volume (`LIVE_VOLUME`), in the scenarios that use it, so those run once, at the end of a piece of work.

- `formats <file>...`: opens each file through the open dialog; prints its length or emo's error.
- `play <file>`: plays at once; the time at 1× and 0.5×; seeking; pause holds.
- `link <url>...`: loads each link, prints each status, checks it plays at once and that `%TEMP%\emo` holds no files afterwards.
- `render <file> <speed> <reverb> <bass> [<out.mp3|out.wav>]`: exports through the save dialog; checks the suggested name starts `emo_`; prints the render and save times.
- `live [<seconds> [<speed>]]`, with a song in the Spotify app: the spotify tab for that long, the bass boost at half; prints each jump and join (emo prints them with `EMO_E2E` set, `ui/log.rs`) and checks the lead, the joins and that no jump or pause was seen.
- `hold`, with a song in the Spotify app: at 1×, records emo's own sound, halves the tab's volume and checks that's heard within 0.2 s, then blocks emo's window thread for `HOLD`, as a held title-bar button does (emo takes `WM_E2E_HOLD` with `EMO_E2E` set), and checks the sound plays on. A posted press on the close button doesn't hold emo's thread: Windows' button loop only runs while the mouse button is really down.
- `retab [<seconds> [<speed>]]`, with a song in the Spotify app: the spotify tab, the song tab, then the spotify tab again; how far emo is behind Spotify must stay between 0 and a little over `LIVE_LEAD_MAX` both times.
- `skip [<speed> [<folder>]]`, with a playlist or album in the Spotify app: presses next in Spotify through its media session, as a media key does, while the spotify tab plays at `speed`; slowed, again during one of emo's own pauses. Then it moves Spotify `SONG_END_FROM` before its song's end and watches the song end on its own. After each change it prints when Spotify reported the new position and title (polled, and by the session's events), when emo showed the title and dropped the old song's sound, and where pieces of Spotify's sound from around the change play in emo's own sound, found by correlation in a recording of each. It checks that emo's title changes within `FOLLOW` of the new song's sound in emo, that a skip drops the old song within `FOLLOW` and plays the new one from 1 s in on time, and that a song's own end is no jump. With one song in Spotify's queue, a change starts the same song again and the title check can't run. Then it goes back to the song and spot Spotify was on. With a folder, it saves both recordings around each change as WAV files.
- `seekback [<speed> [<seconds>]]`, with Spotify at least `SEEK_BACK` into a song: waits for one of emo's own pauses at `speed` (0.8 by default), `seconds` after Spotify reports it (by default after emo's rewind) moves Spotify back `SEEK_BACK` through its media session, as a seek in Spotify's window does, and checks that emo drops what it held, Spotify plays again within 2 s, and emo's sound plays on at the end of `SEEK_WATCH`.
- `live`, `retab`, `hold`, `skip` and `seekback` play a paused Spotify with emo's play button, and pause it again at the end.
- `cpu <file> <seconds>`: plays a song at 0.8× with reverb, quietly, and prints the share of one core emo used.
- `setup <emo-setup.exe>`: installs into a test folder (`EMO_SETUP_TEST`), installs again over a running emo, uninstalls with the data, and checks the files, shortcuts and installed-apps entry at each step. No sound.
- `tree`, `pose <file> <seconds>`, `pose-spotify [<seconds>]`, `save-dialog <file>`: for looking at emo: its UI Automation tree; the song tab or the spotify tab held still for a screenshot; the save dialog's elements.
