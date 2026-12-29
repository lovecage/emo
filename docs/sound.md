# Sound

emo's sound is Rust, in `src/sound/`: decoding, the speed change, the bass boost, the reverb, the limiter, playback and the export render (the owner's "convert emo to full rust", 2026-12-17).

## Decoding

`sound::decode` reads a whole file into memory at its own sample rate, as one or two channels (`Song`). A decoded song takes about 21 MB a minute at 44.1 kHz stereo.

- Symphonia finds the container and decodes MP3, AAC-LC, ALAC, FLAC, Vorbis and PCM, in MP3, MP4 and M4A, Ogg, WebM and MKV, WAV, AIFF and CAF files.
- Opus, in Ogg or WebM, goes through opus-rs. The header's pre-skip is dropped; in Ogg the last packet's padding too, from its granule positions. WebM passes no padding on, so a WebM Opus song keeps up to one packet of encoder padding at its end.
- Symphonia's MP4 reader ignores edit lists, so `mp4_edit` reads the audio track's edit itself and cuts AAC's priming and padding as ffmpeg does.
- A file Symphonia can't read goes to Windows' Media Foundation (`windows_decode.rs`): HE-AAC, which Symphonia refuses, and whatever else Windows decodes. Windows N editions without their media pack have no Media Foundation, and there such a file stays unreadable.
- More than two channels are mixed to stereo by Web Audio's speaker rules (`to_stereo`), as the old window did: quad at half each; 5.1 with the centre and the surrounds at half power and no LFE; any other layout keeps its first two channels.

Measured on 2026-12-17 against ffmpeg (`decodes_like_ffmpeg`, `docs/testing.md`), from one generated signal: MP3, FLAC, AAC in M4A and MP4, Vorbis, Opus in Ogg and WebM, ALAC, AIFF and WAV line up sample for sample at ffmpeg's lengths, the lossless ones exactly and the rest at −107 dB or below. A YouTube Opus stream: −76 dB. HE-AAC through Windows: −31 dB, the two decoders rebuilding its high band differently.

## The chain

The player reads the song through the resampler and the bass boost, then a dry and a reverb path mixed with equal-power gains, then the limiter. The spotify tab's sound comes in after the resampler (`docs/live.md`).

- **Speed:** `resample::Resampler` reads `speed × file rate ÷ output rate` source frames per output frame, so pitch follows speed: the "slowed" and "nightcore" sound. The owner chose this over a pitch-keeping switch (2026-12-14). Its range is `SPEED_MIN` to `SPEED_MAX`.
- The resampler is a Kaiser-windowed sinc (`RESAMPLE_BETA`) with `RESAMPLE_ZEROS` zero crossings a side, read from a table of `RESAMPLE_PHASES` steps per crossing. Its cutoff sits at `RESAMPLE_CUTOFF` of the lower of the two Nyquist frequencies, so a sped-up song, or a file above the output's rate, doesn't alias. Each output frame is scaled by its weights' sum, so the bass keeps its level exactly. At 1× on a file at the output's rate, samples pass through untouched. It replaced Chromium's linear interpolation, which dulled the top octave (the owner's pick, 2026-12-17).
- **Reverb** is an equal-power mix: `dry = cos(amount·π/2)`, `wet = sin(amount·π/2)`. Changes glide with a time constant of `MIX_SMOOTHING`, so a moving slider makes no zipper noise.
- The convolver runs only while the reverb is on, or while its gain or tail fades out. At 0 its input is cut and its tail plays out, as the old window disconnected it.
- Reverb comes after the speed change, so the hall's tail is never slowed down.
- **Bass boost** (`bass.rs`) comes before the reverb, so the hall rings with the boosted bass. The slider's 0 to 100% is a boost of 0 to `BASS_MAX_DB` dB, linear in dB, on a low shelf (the RBJ cookbook's, slope 1) with its corner at `BASS_FREQ`. A change glides over `MIX_SMOOTHING`, the shelf's coefficients following it in steps of `BASS_STEP` dB. Once the boost has glided back under `SILENT_BASS`, the shelf stops and the sound passes untouched. At the top of the range the boost can distort on small speakers; the limiter keeps it from clipping.
- **The limiter** (`limiter.rs`) is the last step. It looks `LIMIT_LOOKAHEAD` ahead, turns both channels down together over that time so no sample goes over `LIMIT_CEILING`, and lets the gain back up with a time constant of `LIMIT_RELEASE`. Without it the bass boost would push loud songs past full scale, which the output can't play: the peaks are cut off and crackle. Loud songs with reverb could already go past it. Sound under the ceiling passes untouched, `LIMIT_LOOKAHEAD` late. Export uses the same limiter, so the file sounds as playback did (`docs/export.md`).
- **Volume** is the song tab's own gain, heard as the square of the slider's value, which is closer to how loudness feels. It is for listening only: export leaves it out. emo keeps it in the file `volume` in its app-data folder, written when the slider is let go. The spotify tab has a volume of its own (`docs/live.md`).

## What the window sees

- The rings and the guy show the sound heard when their frame is seen, not the sound the player renders. `App::ahead` is the difference: `Player::delay`, what waits in the stream, Windows' mixer and the device by the stream's own clock (`IAudioClock`) plus the limiter's look-ahead, less `ticker::seen_in`, the refreshes a frame takes to reach the screen (`SEEN_AFTER`). Without it he nodded 65 ms early. Measured on 2026-12-29 on a 48 kHz device and 360 Hz screens, a drum track against emo's recorded sound: within 8 ms on both tabs, at 1× and 0.8×. The screen's rate is the main screen's, and Bluetooth delay that a device doesn't report stays.
- `spectrum.rs` gives the rings their heights: the levels of the sound around the player's position, in each ear, in `BANDS` even musical steps from `LOW` to `HIGH`. Higher bands are lifted (`TILT_DB`), since music gets quieter towards the treble. It reads the song before the bass boost, so the boost lifts the low bands here too.
- `Lift` brings the spotify tab's sound to the level of a song's own file before the rings and the beats see it. Spotify's volume slider acts before the capture, and at a low setting the peaks were near -50 dB: the rings stood as circles and he didn't nod. It follows the loudest sample of the last seconds (`LIFT_MEMORY`), and leaves silence silent (`LIFT_FLOOR`).
- `beats.rs` finds a song's beats once, on a thread, after it opens: how much each moment starts something new, the pace at which that repeats best, then the path of beats through the strongest starts (dynamic programming, as in Ellis, "Beat Tracking by Dynamic Programming", 2007). The pace is sought in parts of a step (`FINER`), each start spread over the steps around it (`SPREAD`): in whole steps, the right pace is up to two steps off four beats on, and a wrong one, such as 5/4 or 3/2 beats, won on 49 of 100 songs. The pace stays between `SLOWEST` and `FASTEST`, so a fast song is nodded to at half its tempo. The spotify tab's `Listener` does the same over the last `MEMORY` seconds, every `AGAIN`.
- A song whose pace repeats less clearly than `CLEAR` has no beat. Checked on 2026-12-29 on 100 songs: the least clear scored 0.258, and 98% of the gaps between beats were within 6% of the song's own pace. With `TIGHTNESS` at 100 instead of 400, fewer were: 86% against 97%, on 36 songs.
- On the same 100 songs, the `Listener` agreed with the beats found in the whole song 75% of the time. A `MEMORY` of 20 s made it 81%, and would hold on to the last song's beat for longer.
- `sound::waveform` gives the seek bar its bars: how loud each stretch is, the loudest being the tallest.

## The hall

`reverb::impulse` builds the impulse response once per sample rate:
- Two channels of seeded noise (`REVERB_SEED`), which keeps the stereo wide and makes every build identical. Export therefore gets the same hall as playback.
- A one-pole low-pass closes from `REVERB_DARK + REVERB_BRIGHT` towards `REVERB_DARK` over `REVERB_DARKEN`, so treble dies faster than bass.
- Envelope: silent for `REVERB_PREDELAY`, ramps in over `REVERB_ATTACK`, decays 60 dB over `REVERB_DECAY`, and fades out over the last `REVERB_FADE` of `REVERB_LENGTH`.
- It is scaled by the unfiltered noise's energy, so frequencies under the low-pass pass at unity gain: the wet path is about as loud as the dry one. Scaling by the filtered energy would make the wet path louder for bass-heavy music.
- Its values match the old window's `impulseChannels` to 1e-5 (`builds_the_windows_hall`).

Playback convolves in uniformly partitioned segments, their partition size growing `LIVE_BLOCK_GROWTH` times along the impulse up to `LIVE_BLOCK_MAX`. A partition of size b starts b frames into the impulse, and the first is no longer than the hall's silent start (`REVERB_PREDELAY`), so each partition's output is ready before it's heard: the reverb adds no delay and equals plain convolution. Two real channels share each complex FFT. Export convolves in partitions of `OFFLINE_BLOCK`, split across threads.

Measured on 2026-12-17, release build: the live reverb takes 0.54% of one core, and its slowest 10 ms chunk took 2 ms, well inside the player's buffer (`BUFFER_DURATION`). On 2026-12-18 the bass boost and the limiter together took 0.09% of one core (60 s of stereo in 56 ms).

## Playback

`player::Player` runs one audio thread, in Windows' "Pro Audio" scheduling class.
- It plays into Windows' default output device with WASAPI in shared mode, 32-bit float stereo at the device's own rate, filling the stream's buffer (`BUFFER_DURATION`) each time Windows asks.
- It follows the default device as it changes, and survives the device's removal. With no device it keeps time by rendering into nothing, and looks for one every `NO_DEVICE_RETRY`.
- After `IDLE_STOP` with nothing playing and the reverb's tail gone, it stops the stream so the device can sleep, and starts it again on play.
- The window sends commands (load, play, pause, seek, speed, reverb, bass, volume, the spotify tab's ring) through a channel and wakes the thread with an event; the thread reports the position, how long until the sound there is heard, and whether it plays. Until the thread has taken a command, the window shows the state that command sets, as Web Audio's state did.
- Play at the song's end starts it over, and so does a seek to the very end while playing, as before.
- The times on screen are as heard: song seconds divided by the speed.

Measured on 2026-12-17 on the default device, at volume 0 (`plays_on_the_device_in_real_time`): 48 kHz output, the song's clock in real time at 1× and 0.5×, pause, seek and the song's end.
