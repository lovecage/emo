# Testing

## Unit tests

`cargo test`. They make no sound. Besides the logic, they check the sound against references: the hall against the old window's `impulseChannels`, both convolutions against plain convolution, the resampler on tones (level, aliasing, passthrough), the player's engine on a song's speed, end and reverb tail.

Checks that need something only a development PC has are `#[ignore]`d and run by name:
- `cargo test decodes_like_ffmpeg -- --ignored --nocapture`, with `EMO_DECODE_FILES` naming files separated by `;` and ffmpeg on the PATH: how each decodes against ffmpeg (shift, length, difference). `EMO_DECODE_WINDOWS` checks Windows' decoders instead.
- `cargo test plays_on_the_device -- --ignored`: the player on the default output device, at volume 0.
- `cargo test --release times_a_long_render -- --ignored --nocapture` and `times_the_live_reverb`: render and reverb timings.

## End to end

`examples/e2e.rs` starts emo and drives it through UI Automation, as a screen reader would, then closes it. `cargo run --example e2e -- <scenario>`; `--exe <emo.exe>` tests another build (the default is the debug build). Their sound (a song's first moment; Spotify in `live` and `hold`) plays on the PC, so they run once, at the end of a piece of work.

- `formats <file>...`: opens each file through the open dialog; prints its length or emo's error.
- `play <file>`: plays at once; the time at 1× and 0.5×; seeking; pause holds.
- `link <url>...`: loads each link, prints each status, checks it plays at once and that `%TEMP%\emo` holds no files afterwards.
- `render <file> <speed> <reverb> [<out.mp3|out.wav>]`: exports through the save dialog; prints the render and save times.
- `live [<seconds> [<speed>]]`, with the Spotify app playing: the spotify tab for that long; prints each jump and join (emo prints them with `EMO_E2E` set, `ui/log.rs`) and checks the lead, the joins and that no jump or pause was seen.
- `hold`, with the Spotify app playing: holds the close button at 1× and records emo's own sound before and during; it ends by ending emo, and Spotify mode's guard puts Spotify's level back.
- `setup <emo-setup.exe>`: installs into a test folder (`EMO_SETUP_TEST`), installs again over a running emo, uninstalls with the data, and checks the files, shortcuts and installed-apps entry at each step. No sound.
- `tree`: prints the window's UI Automation tree.

The song-tab scenarios turn the song tab's volume down as soon as a song is in, so only its first moment is heard, and put the volume back as it was at the end.
