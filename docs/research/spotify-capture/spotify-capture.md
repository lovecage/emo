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

## Spotify's volume slider

Measured on 2026-12-22 with Spotify 1.3.14.3042, through UI Automation and the same few seconds of a song replayed at each place, compared with the capture at 100%:
- The slider's loudness is 50 dB × (place − 1): 0.562592 of full volume at 90%, 0.100033 at 60%, 0.031630 at 40%, 0.005623 at 10%, and silence at 0. The captured sound correlates with the one at 100% at 1.00000 down to 10%.
- UI Automation shows the slider with a range of 0 to 1 and a value rounded to a tenth. The bar it's drawn on was 93 pixels wide, and a click lands on a pixel: a click at pixel 33 played at 0.355 while the value read 0.4. Spotify's own page (`xpui.spa`) works the place out as (pointer − bar's left) ÷ bar's width.
- The round handle on the bar would give the exact place too, but Spotify's page only draws it while the bar is hovered, dragged or has the keyboard, and UI Automation didn't list it with the real pointer resting on the bar for 0.6 s.
- A value set through UI Automation is rounded to a tenth too.
- With the window showing, the sound changes 30–110 ms after a click, in one step of under 4 ms, and the value within 120 ms.
- With the window minimised, the sound followed a value set through UI Automation after 0.7–1.5 s, and the reading sometimes after more than 2 s. Minimised for some minutes, a value set that way hadn't shown after 20 s.
- Reading works with the window minimised or hidden once something has read it before. In an Edge window hidden before anything had asked, no slider showed up for the 4.7 s watched. Spotify itself wasn't tried that way.
- Reading the value takes 0.1–0.5 ms; finding the slider takes about 45 ms. Asking about 30 times a second took Spotify from about 1% to 6% of a core. Asking 5 times a second was lost in the noise: with its window open and a song playing, Spotify used 12–21% of a core unasked and 19–22% asked, in turns of 6 s.
- Spotify's settings file keeps the place as `app.player.volume`, out of 65535. It wasn't written when the slider moved.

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

## Playing on another device

Measured on 2026-12-23, watching for 12 s while a phone played and emo's spotify tab had been open:
- The PC's media session reported Playing, with its position reported every 4.5 s and seeking allowed.
- Spotify's volume-mixer session was inactive, and was gone from the list about when emo's process was ended.
- Process-loopback capture still delivered frames, all of them zero.

## Not measured

- How soon Spotify's volume-mixer session turns inactive after playback moves to another device, or after a pause.
- Spotify Free's ads: whether seeking is allowed during them.
- Whether Spotify's crossfade setting changes what a seek replays.
- A splice heard by ear.
