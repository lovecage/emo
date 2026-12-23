# Spotify mode

The spotify tab plays the Spotify desktop app's own sound through emo's speed, reverb and bass boost, live (the owner's call, 2026-12-14). The code is in `src/live/`, and `src/sound/live.rs` on the player's side. The Windows behaviour it relies on is measured in [docs/research/spotify-capture](research/spotify-capture/spotify-capture.md).

## The sound path

1. `Live::start` starts one worker thread (`live/mod.rs`). It owns every Windows object Spotify mode uses, so none crosses threads. The window starts and stops Spotify mode through a thread of its own (`LiveControl` in `ui/app.rs`), so waiting for the worker to give Spotify back never holds up the window.
2. Every `SCAN_EVERY` the worker finds Spotify's volume-mixer sessions on every active output device (`mixer::spotify_sessions`, by the process's file name, `Spotify.exe`), turns them down to `LIVE_MIXER_LEVEL`, and starts a capture of the playing session's process tree (`capture.rs`) at the output's sample rate, 32-bit float stereo.
3. Each captured stretch is multiplied so that it plays at Spotify's full volume, wherever Spotify's mixer level and its own volume slider are (`Worker::makeup`, *Spotify's own slider* below). How loud the tab plays depends on emo's slider alone.
   - The tab's volume slider (`Player::set_live_volume`) acts on the sound about to be played, so it's heard at once. emo keeps it in the file `live-volume` in its app-data folder.
4. The captured sound goes into a `join::Stream`, which holds it for the player. A feeder thread (`ring.rs`) moves it, every `FEED_EVERY`, into a ring inside emo (`sound::live::Ring`), up to what the player asks for: enough to keep `AHEAD` ready. Only that much leaves the stream, so the worker can still cut sound that hasn't been heard. A jump goes through the ring too, so the player drops the old sound at once.
   - The ring's counters each have one writer. The feeder writes sound before the count that covers it, and on a jump the cut's place before the jump's count; the player reads the count before the sound. A ring is made for each start of Spotify mode.
   - No stretch of sound goes through emo's main thread, which Windows holds while a title-bar button is held down. Until 0.4.0 the sound went through the window's page; there, pulling it with a call into Rust (`live_take`, until 2026-12-15) made the tab go silent after a press on the close button (measured with a posted press).
   - Each start of Spotify mode gets a new ring and a new reader in the player; the old ones are dropped. In 0.3.0 the page kept listening to the old session's sound worker, which kept running, so after leaving the tab and coming back its old position took over: "behind" went negative (−338 s on the owner's PC, 2026-12-17) and emo fed the new worker more than it held, garbling the timing. `e2e retab` checks the lead stays sane on a second visit.
5. The player's audio thread plays the ring at the chosen speed through the same resampler, bass boost, reverb and limiter as the song tab (`docs/sound.md`). The tab has its own speed, reverb and bass boost sliders; the reverb and bass boost follow the open tab's. The speed slider stops at 1×: emo can't play Spotify's sound before Spotify does.

The worker reads Spotify's Windows media session (`media.rs`), the session a keyboard's media keys use: whether it plays on every pass; its song and artist, and its position, on the pass after Spotify announces them (the session's events, held in `Announced`), and besides every `SONG_EVERY` and `TIMELINE_EVERY`. emo subscribes once per session, which one manager gives as the same object each time ([research](research/spotify-capture/spotify-capture.md), *A track change through the media session*). After a skip in Spotify, emo dropped the old song's sound 0.02–0.03 s after the command and began playing the new song 0.11–0.12 s after (`e2e skip 0.8`, 2026-12-17). Until then the title waited for the next `SONG_EVERY`, up to 0.5 s more. The window gets `Event::Song` (the song emo plays, below, and whether the user has Spotify playing; emo's own pauses don't count), or `Event::Waiting` when Spotify isn't open or plays on another device. A play emo has just pressed counts as playing before Windows reports it (`Worker::playing`): counted from Windows' report alone, a song report in between had the window hold its sound until the next one, up to `SONG_EVERY` of silence after some of emo's own resumes (found in the code, 2026-12-15). The play button sends `Live::press` to the worker, which presses play or pause as the user.

The tab names the song emo plays, not the one Spotify plays (the owner's call, 2026-12-17). When Spotify announces a new song, its sound starts after all emo holds, at `Stream::passed` plus what is held; the tab switches once the player has played that far (`Worker::read_song`, `reach_songs`). Slowed, a song that ends on its own goes on in emo for emo's lead after Spotify has moved on, and the title waits with it. A jump drops what emo holds, so the tab names Spotify's song at once (`hear_now`). Sound the stream drops unheard (`HELD_MAX`) counts as passed.

## Spotify's own slider

Spotify's volume slider acts inside Spotify, before the capture, and separately from the mixer level. emo reads where it is and divides its loudness out (`live/slider.rs`), so moving it doesn't change what emo plays. emo never moves it: held at 100%, it would stay there after a crash.

- **While the user drags it,** emo works the place out from the pointer and the bar's place on the screen, as Spotify does (`Slider::dragged`): exact to the pixel, and known before the sound changes. It counts only from a press on Spotify's own bar, not on a window over it.
- **Otherwise** emo asks for its value through UI Automation every `READ_EVERY`, on a thread of its own (`slider::Watch`). Spotify's slider is the one that runs from 0 to 1; its name changes with Spotify's language. The value comes rounded to a tenth, 5 dB apart, so the exact place from the last drag stands for as long as it rounds to that value, across launches too. After a move without the pointer (Spotify's shortcuts, a phone), or one made while emo wasn't reading, emo knows only the tenth and may play up to 2.5 dB off until the next drag.
- **Loudness:** `slider::loudness`, Spotify's measured curve ([research](research/spotify-capture/spotify-capture.md), *Spotify's volume slider*).
- **While the slider moves,** Spotify's sound follows up to about 0.1 s after the pointer, so a short dip or bump may be heard: up to 6 dB off for about 0.1 s, then within 3 dB until the drag ends, in a drag across half the slider in 0.5 s (measured). A stretch that comes out past `SAFETY_PEAK` is silenced.
- **At its left end, or muted,** Spotify makes no sound to turn up, so emo is silent; emo keeps the place from before.

**Before the first reading.** Spotify shows its slider to no one while its window is minimised or hidden, unless something had read it before that; from the first reading on, emo reads it hidden too. The slider can't be dragged in a hidden window, so until the first reading emo takes it to be where it last was, kept in the file `spotify-slider` (`slider::Known`):
- The first reading corrects the sound emo holds as well (`follow_slider`).
- Sound that comes out past full volume means the slider is further right than remembered, and emo moves its estimate up (`slider_is_higher`). Without it, a slider turned up while emo was closed would have every stretch silenced by `SAFETY_PEAK`.
- A volume the user sets in emo before the first reading is set by ear. The reading then leaves what is heard as loud as it is for as long as the tab stays open, and emo's volume is changed to fit when the tab next opens (`kept`). Changing both at once would play the sound already on its way at the wrong one.
- With no reading ever, emo plays as loud as Spotify does, and the first reading is taken as after a volume set by ear. So the first time, the tab starts as loud as Spotify was, and only emo's slider changes it from then on.

## Slowing down

Slowed down, emo plays less song a second than Spotify makes, so the stream it holds grows. The worker keeps it between `LIVE_LEAD_MIN` and `LIVE_LEAD_MAX` (`keep_lead`):
1. At `LIVE_LEAD_MAX`, it presses pause and cuts the held stream at the moment of the command, read on the clock the capture stamps its packets with (`clock`, `frames_after`). Spotify's fade-out starts after the command, so the stream ends on unfaded sound.
2. Once Spotify reports the pause and its position, emo moves it back `LIVE_REWIND` (`Seek::Done`). Without a fresh report within `REPORT_WAIT`, it works the position out from the last one.
3. At `LIVE_LEAD_MIN`, it presses play. Spotify fades in over the replayed stretch.
4. `Stream::replay` looks for the `JOIN_WINDOW` of sound just before the cut in the replay, within `JOIN_SLACK` of where the seek should have put it (`LIVE_REWIND − REPORT_LEAD` after the replay's first sound), by normalized correlation, computed with one FFT so the search holds the stream for milliseconds. `JOIN_SLACK` covers both Spotify timings measured ([research](research/spotify-capture/spotify-capture.md)): A replay outside it joins by timing and skips or repeats the difference, heard as a jump at every one of emo's pauses. On a match of at least `JOIN_MATCH` it crossfades into the replay over `JOIN_FADE` and carries on from there. The fades lie in the overlap and are never heard.
5. Sound before the cut quieter than `JOIN_QUIET`, or no match good enough, joins by the seek's timing instead.

The replay lands a fraction of a sample off the captured grid (0.3 of a sample, measured); the crossfade covers that step rather than a fractional shift. `join.rs`'s tests play pauses, fades, offset seeks, off-grid replays, silence and a different replay through a stream.

emo doesn't pause Spotify within `LIVE_EDGE` of a song's start or end, so a rewind stays inside one song and clear of Spotify's crossfade. Where Spotify allows no seek (during an ad), emo pauses and resumes it plainly (`Seek::Plain`): the fades are heard there.

## Following the user

- **Pause in Spotify:** Windows reports it about `PAUSE_REPORTED_AFTER` after the command, once the fade-out is done, so emo cuts that far back, before the fade, and rewinds Spotify as for its own pause. The window holds its sound at once. When too little of the stream is still held for a cut there (the window has already played past it, as at 1×), the pause is plain: what was captured plays out, and the resume carries on from Spotify's first sound.
- **Play in Spotify, or emo's play button:** the replay is joined as above, and the window carries on from what was heard.
- **A seek, next or previous in Spotify:** a position more than `JUMP` from where Spotify should be, other than one song ending into the next, drops everything held (`Event::Jump`), and emo plays the new spot at once. A move while the user has Spotify paused does the same on their resume (`Seek::Moved`); a move during one of emo's own pauses resumes Spotify at once (`keep_lead`), since the user wants to hear the new spot. Waiting for its lead to run low instead never resumes: emo resumes only from a rewind or a plain pause, so it played out what it held and went silent, with Spotify left paused (`e2e seekback`). Each jump carries what emo saw (`Moved`): how far Spotify was from where emo expected it, its position, how much of the song was left, how old Spotify's last report was, and whether emo had Spotify paused. With `EMO_E2E` set, emo prints each jump and join (`ui/log.rs`) for the end-to-end test's `live`, which shows them as they come.
  - Next or previous in Spotify during one of emo's own pauses starts Spotify playing at once, so emo sees the resume before the move. After a resume from its own rewind, emo expects Spotify at the rewind's target (`rejoin`), so the new song's first report is a jump. Until 2026-12-17 emo took that report as where Spotify should be: the old song's held sound played on for up to `LIVE_LEAD_MAX`, and the new song joined after it by timing, its first second dropped (measured with `e2e skip 0.8`).
  - Where Spotify should be is its last report carried forward by the time it has played since. A report made before the last resume was made while paused, so the time counts from the resume (`media::carried_forward`). Counting it from the report made every emo pause look like a jump at Spotify's next report (found on 2026-12-14).
- **Leaving the spotify tab or closing emo:** `give_back` moves Spotify back by what emo held, to what was last heard, when that was at least `GIVE_BACK_FROM`, and presses play if emo had paused it.

Measured on 2026-12-14 with Spotify playing a song at 0.8× (the old window, `node tests/e2e.mjs live 75 0.8`, release build): emo's lead rose to `LIVE_LEAD_MAX`, emo paused and rewound Spotify, resumed it at `LIVE_LEAD_MIN`, and joined on the sound, twice, with no jump seen; the tab kept saying "playing from spotify". emo's own output, recorded from its WebView2 audio service over 68 s, had no 25 ms stretch more than 15 dB below the second around it. While Spotify made no sound, the joins went by timing over the silence (`Joined::Silent`). A pause and a play on emo's button, 3 s apart with 3 s held, joined on the sound with no such dip either. Leaving the tab during one of emo's pauses left Spotify playing.

Measured on 2026-12-17 with the Rust player, release build (`e2e live 20 1`, `e2e live 75 0.8`, `e2e hold`): at 1× emo stayed 0.1 s behind Spotify; at 0.8× its lead rose to `LIVE_LEAD_MAX` and it made three joins, all matched on the sound (correlation 0.995 to 0.999), with no jump and no "paused in spotify" seen. With emo's window thread held for 4 s, its own sound stayed as unbroken as before: 98% of it not silence, before and during.

Measured on 2026-12-19 with Spotify 1.3.14, release build (`e2e live 300 0.8`): 12 joins, all matched on the sound (correlation 0.995 to 1.0), with no jump and no "paused in spotify" seen.

Not measured: a skip, a seek or a pause made in Spotify's own window while slowed, Spotify Free's ads, and Spotify's crossfade setting.

## Spotify on another device

While a phone plays, Spotify's app on the PC still reports playing, and pause, play and seek sent to its media session reach the phone. Its sound session here is inactive or gone, and the capture gives silence ([research](research/spotify-capture/spotify-capture.md), *Playing on another device*). Counted as song, that silence filled emo's lead when slowed, and emo paused the phone.

- Reported as playing with no active sound session for `AWAY_AFTER`, Spotify is on another device (`Worker::follow_device`). emo then drops what it holds, stops capturing, puts Spotify's mixer level back and shows the waiting view. It presses and moves nothing, on leaving the tab too.
- It picks Spotify up again at the first scan that finds its sound session active. Until that scan Spotify's own sound is heard, as when Spotify first opens.
- emo never pauses Spotify for its lead without an active session at that moment (`sounds_here`), so `AWAY_AFTER` doesn't leave a gap.
- A paused Spotify has no sound to tell by: emo's play button then plays whichever device Spotify is on.

## Guarding against loud bursts

The capture is multiplied by about 1,000 while Spotify sits at `LIVE_MIXER_LEVEL`, so sound captured at any other level would play far too loud.
- The gain uses the session's level read for each stretch, so a level the user raises in the Volume Mixer doesn't change how loud emo plays; the next scan turns it down again and saves it as Spotify's level.
- For `SETTLE` after emo turns a session down or starts a capture, the captured sound is silenced: it may still carry the old level.
- A stretch with a sample past `SAFETY_PEAK` after the gain is silenced.

## Putting Spotify's level back

Windows remembers an app's mixer level across restarts, so a level emo leaves turned down stays down. emo writes each level it changes to `LEVEL_FILE` in `%LOCALAPPDATA%\app.emo` before changing it, and puts it back:
- **Leaving the spotify tab, or closing emo:** `live::stop` ends the worker, which restores the levels and deletes the file.
- **A Windows shutdown:** tao turns `WM_ENDSESSION` into `RunEvent::Exit`, which calls `live::stop`.
- **Spotify moved to another device:** put back while the tab stays open, since Spotify's session on this PC can be gone by the time emo closes, and a level left down would keep Spotify silent here.
- **A crash, or emo ended in Task Manager:** the guard, `emo.exe --guard <pid> <file>`, started once per run when the spotify tab first opens, waits for emo's process to end and restores what the file still holds (`mixer::guard`). It is started outside any job emo runs in, so it outlives emo.
- **A power cut, or Spotify closed while the tab was open:** the file stays; the next emo start, or the end of Spotify mode, retries every `RESTORE_RETRY` until Spotify's session appears (`mixer::restore_left_over`).

A level the user has moved since emo turned it down is left as the user set it.

Measured on 2026-12-14 with Spotify playing: the tab held Spotify at 0.001 and emo's output was about 1,000 times Spotify's captured level; leaving the tab, a forced kill (restored within 0.5 s by the guard), a `WM_ENDSESSION` with the guard stopped, and a level file left at 0.001 before emo started (restored within 0.5 s) each put Spotify back at 1.0 and deleted the file.

## Measuring emo's own sound

emo plays its sound from its own process, so Windows' per-process capture of emo's pid records what it plays (the end-to-end test's `hold`). Until 0.4.0 the sound came from WebView2's audio-service process instead.
