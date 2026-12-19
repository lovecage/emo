# Capturing the Spotify desktop app

Measured on 2026-12-14 on Windows 11 with the Spotify desktop app, through:
- Windows' process-loopback capture: `ActivateAudioInterfaceAsync` on `VAD\Process_Loopback`, `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` with the target's process tree, shared mode, 32-bit float at 48 kHz;
- the app's volume-mixer session: `IAudioSessionManager2`, `ISimpleAudioVolume`;
- Windows media sessions: `GlobalSystemMediaTransportControlsSessionManager`.

Microsoft's docs list process-loopback capture for Windows 10 build 20348 and later.

## Capture and the volume mixer

- Spotify's sound is captured from its root process's tree.
- Capture follows the app's volume-mixer session. Muted gives silence, and a level of 10% gives exactly 10% (on a 440 Hz test tone).
- At a mixer level of 0.1%, Spotify was captured at 0.00092 of its level at 100%, with 143,904 distinct sample values in 3 s against 119,905 at 100%. Float capture keeps the detail, so the capture can be amplified back. On the test tone, the signal-to-noise ratio was the same (19.7 dB) at 100%, 1% and 0.1%. 16-bit capture at 0.1% held only dither.
- Windows remembers an app's mixer level after the app closes. A test player set to 30% started again at 30%.
- Spotify's own volume slider is separate from its mixer level: with the slider at half, the mixer level read 100%. Spotify forum posts report versions where the two are linked; this version keeps them apart.

## Pause, resume and seek through the media session

- Spotify's session allows pause, play, seek, next and previous, not a rate change. It reports its position about every 4.5 s, and on pause, with a last-updated time.
- Pause: the sound stops about 305 ms after the command. Measured against its replay, the fade-out starts about 70 ms after the command and reaches −24 dB 230 ms later. Windows reports Paused about 290 ms after the command.
- Resume: the sound returns about 30–40 ms after the command, with a fade-in from −32 dB to 0 dB over about 240 ms. Windows reports Playing about 30 ms after the command.
- Resume without a seek: no sound from before the pause plays again (best correlation 0.80 for 50 ms windows taken 50–1000 ms before the stop, at inconsistent offsets). Joined, a pause and a resume leave a dip of about half a second, 20–45 dB down at its lowest.
- Pause, seek to the reported position minus 1 s, resume (two runs):
  - The replay matches the sound captured before the pause at correlation 0.9994 and 0.9948, peaking 0.3 of a sample off the sample grid.
  - Replay minus original was 27 and 23 dB below the sound at the best whole-sample offset, and 37 and 31 dB below after a linear-interpolation shift by that fraction.
  - The replay began 0.9401 and 0.9414 s before the pause command's sample: the seek lands within about 1.3 ms.
  - Spotify's position reported after the pause lies about 60 ms after the pause command, close to where the fade-out starts.
- Spotify 1.3.14.3042, measured on 2026-12-19 (`e2e live 150 0.8`, five pauses on one song, emo seeking to the reported position minus 1 s): the sound before the pause command lay 0.62–0.65 s after the replay's first sound, not 0.94 s. The replay is as if the reported position lay 0.32–0.35 s after the command, about when the sound stops. The replay still matched at correlation 0.995 to 1.0. Whether the report or the seek moved wasn't measured.

## A track change through the media session

Measured on 2026-12-17 with next pressed through the media session, as a media key does it (`e2e skip 0.8`, two skips while playing, two while paused, emo's spotify tab open):
- Spotify reports its new position, 0 s, 20 ms after the command, and its new title 50–70 ms after. Each raises the session's `TimelinePropertiesChanged` and `MediaPropertiesChanged` events, received in the reading process within those times.
- A paused Spotify starts playing on next: Windows reports Playing 20–30 ms after the command.
- While playing, the old song's sound fades from about 80 ms after the command and the new song's begins about 0.15–0.2 s after (20 ms level steps, one skip).
- After the change Spotify reports its position again once or twice within 0.2 s and once within about 2.5 s, then about every 4.5 s.
- One session manager gives the same session object (`==`, same pointer) each time it lists the sessions; a second manager gives a different one.

## Not measured

- Spotify Free's ads: whether seeking is allowed during them.
- Whether Spotify's crossfade setting changes what a seek replays.
- A splice heard by ear.
