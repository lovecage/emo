# Sound

All sound work happens in the window, in `ui/engine.js`, with Web Audio's built-in nodes only (the owner's "as lightweight as possible", 2026-12-14).

## The chain

`AudioBufferSourceNode` → `volume` → `input` → `dry` → out, and `input` → `ConvolverNode` → `wet` → out. The spotify tab's worklet feeds `input` directly (`docs/live.md`).

- **Speed** is the source's `playbackRate`, so pitch follows speed: the "slowed" and "nightcore" sound. The owner chose this over a pitch-keeping switch (2026-12-14). Its range is `SPEED_MIN` to `SPEED_MAX`.
- Chromium plays a `playbackRate` other than 1 with linear interpolation (`ProcessInterpolatedPath` in Blink's `audio_buffer_source_handler.cc`). That slightly dulls the top octave and leaves faint aliasing when sped up. The owner accepted that over an own resampler (2026-12-14).
- **Reverb** is an equal-power mix: `dry = cos(amount·π/2)`, `wet = sin(amount·π/2)`. Live changes glide over `MIX_SMOOTHING`, so a moving slider makes no zipper noise.
- The convolver is connected only while the reverb is above 0, so it costs no CPU when off.
- Reverb comes after the speed change, so the hall's tail is never slowed down.
- **Volume** is the song tab's own `GainNode`, heard as the square of the slider's value, which is closer to how loudness feels. It is for listening only: `render()` builds its own chain without it, so an export is the same at any volume. The window remembers it between launches in its local storage. The spotify tab has no volume of its own: Spotify's own slider sets it (the owner's call, 2026-12-14).

## The hall

`impulseChannels()` builds the impulse response once per sample rate:
- Two channels of seeded noise (`REVERB_SEED`), which keeps the stereo wide and makes every build identical. Export therefore gets the same hall as playback.
- A one-pole low-pass closes from `REVERB_DARK + REVERB_BRIGHT` towards `REVERB_DARK` over `REVERB_DARKEN`, so treble dies faster than bass.
- Envelope: silent for `REVERB_PREDELAY`, ramps in over `REVERB_ATTACK`, decays 60 dB over `REVERB_DECAY`, and fades out over the last `REVERB_FADE` of `REVERB_LENGTH`.
- It is scaled by the unfiltered noise's energy, so frequencies under the low-pass pass at unity gain: the wet path is about as loud as the dry one. Scaling by the filtered energy would make the wet path louder for bass-heavy music.

## Playback

- A source node plays once, so play, seek and resume each start a new one at `offset`.
- `position` is `offset + (currentTime − startedAt) · speed`, re-anchored at every speed change.
- The times on screen are as heard: song seconds divided by the speed.

## File formats

`decodeAudioData` decodes the whole file into memory. Measured in emo's window on 2026-12-14, from files made with ffmpeg:
- Loads: MP3, WAV, FLAC, AAC in M4A, Ogg Vorbis, Opus (Ogg and WebM), and the AAC audio of an MP4 video.
- Fails, with an error message: ALAC in M4A, and AIFF.

A decoded song takes 23 MB per minute (48 kHz, stereo, 32-bit float).
