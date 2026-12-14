# Export

Export button → `exportSong` in `ui/main.js` → `Player.render` in `ui/engine.js` → `export_audio` in `src-tauri/src/export.rs`.

## Steps

1. `pick_save_path` shows Windows' save dialog (`rfd`) over emo's window. The suggested name comes from `exportName`: the title plus "(slowed + reverb)", "(sped up)" and so on, cleaned of characters Windows doesn't allow by `file_name`. The dialog comes first, so a cancelled export costs no render.
2. `render` plays the song through the same chain as playback (`docs/sound.md`) in an `OfflineAudioContext`, at the playback sample rate, with `REVERB_LENGTH` of tail when the reverb is on. The context suspends at `RENDER_STEPS` points to move the progress bar.
3. The render is turned down to `EXPORT_PEAK` only if it would go above it, so the reverb can't make an export clip. The tail is cut after the last sample above `EXPORT_SILENCE`.
4. `exportBody` packs one raw body: a `u32` header length, the header JSON (`path`, `format`, `sampleRate`, `title`, `artist`) padded with spaces to a multiple of 4, then the samples as interleaved little-endian `f32`.
5. `export_audio` converts the samples a chunk at a time while writing, so a long song isn't held twice. It writes `<name>.emo-part` and renames it over the target, so a failed save never leaves half a file at the chosen path.

## Formats

- **MP3:** LAME (`mp3lame-encoder` 0.3.0, which builds LAME from source in `mp3lame-sys`) at 320 kbps constant bitrate, `Quality::NearBest`.
  - LAME's own Xing/Info tag is off: a constant-bitrate file doesn't need it, and the crate's docs don't say where its frame goes.
  - `id3v2` writes an ID3v2.3 tag with the title and artist as UTF-16, so names in any script survive.
  - LAME's C code is built at `opt-level = 3` while the rest of the release build optimizes for size (`Cargo.toml`).
- **WAV:** 16-bit PCM with triangular dither, written by `wav`. It has no tags.

## Measured on 2026-12-14

Release build, a 6-minute song at 0.8× with 35% reverb (7.5 minutes out):
- The render took 15 to 18 s. Without reverb it took 0.3 s; the convolver is the cost.
- Saving took 6.9 s as MP3 and 2.1 s as WAV. The 174 MB body crossing from the window to Rust is part of both.

Checked with ffprobe: MP3 and WAV at 48 kHz stereo, the right lengths, the tags present, and no decode errors.

The release `emo.exe` is 3.39 MB.
