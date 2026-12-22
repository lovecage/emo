# Export

The export button → `App::export_to` in `src/ui/app.rs` → `sound::render` → `export::save` in `src/export.rs`.

## Steps

1. Windows' save dialog (`ui/dialogs.rs`) opens over emo's window with the suggested name `emo_<title>` from `export_file_name`, or `emo` for a song without a title, cleaned of characters Windows doesn't allow by `export::file_name`. The dialog comes first, so a cancelled export costs no render.
2. On a thread, `sound::render` reads the whole song through the same resampler, bass boost, reverb and limiter as playback (`docs/sound.md`), at the playback rate, with `REVERB_LENGTH` of tail when the reverb is on. The status line shows its progress.
3. The limiter keeps every sample under `LIMIT_CEILING`, as in playback; its delay is taken back out. The tail is cut after the last sample above `EXPORT_SILENCE`.
4. `export::save` writes `<file>.<pid>.emo-part` and renames it over the target, so a failed save never leaves half a file at the chosen path, and two emos saving at once never write to the same file.

## Formats

- **MP3:** LAME (`mp3lame-encoder` 0.3.0, which builds LAME from source in `mp3lame-sys`) at 320 kbps constant bitrate, `Quality::NearBest`.
  - LAME's own Xing/Info tag is off: a constant-bitrate file doesn't need it, and the crate's docs don't say where its frame goes.
  - `id3v2` writes an ID3v2.3 tag with the title and artist as UTF-16, so names in any script survive. The title is `export_title`: the song's title plus "(slowed + reverb + bass boosted)", "(sped up)" and so on.
  - LAME's C code is built at `opt-level = 3` while the rest of the release build optimizes for size (`Cargo.toml`).
- **WAV:** 16-bit PCM with triangular dither, written by `wav`. It has no tags.

## Measured

On 2026-12-17, release build, a 6-minute song at 0.8× with 35% reverb (7.5 minutes out): the render took 1.15 s (`times_a_long_render`); on 2026-12-18, with 50% bass boost and the limiter added, 1.24 s. The old window took 15 to 18 s for the same, then 2.1 to 6.9 s to hand 174 MB of samples to Rust and save them (2026-12-14).

Checked with ffprobe on 2026-12-14, and unchanged since: MP3 and WAV at 48 kHz stereo, the right lengths, the tags present, and no decode errors.
