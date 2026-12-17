# Spotify mode

**Status (2026-12-14):** all three phases built and released in v0.2.1: the spotify tab plays Spotify slowed down with reverb, joining over Spotify's pause fades, in the two-tab lowercase window (`docs/live.md`). What's left is the playtest below.

emo plays the sound of the Spotify desktop app with its own speed and reverb, live. Measurements behind this plan: [docs/research/spotify-capture](../../research/spotify-capture/spotify-capture.md).

## The owner's calls

- 2026-12-14: emo takes the sound coming out of the Spotify app and changes it ("What I want is that it gets the sound coming out of the app itself and modifies it"), rather than Spotify's web player inside emo. Go on the three phases below, with emo joining Spotify's sound every few seconds.
- 2026-12-14: two tabs, song and spotify (layout A), with "a lowercase aesthetic".
- 2026-12-14: a song from a link plays as soon as it is in, without a click on play.
- 2026-12-14: the spotify tab gets no volume of its own, even though Spotify's slider is heard late when slowed ("no" to emo's slider there).
- 2026-12-17: the spotify tab names the song emo plays, so slowed down a song's title changes when its sound does ("A", over keeping Spotify's current song).
- 2026-12-14: the song tab gets a volume control ("for the Song section, shouldnt there be a volume slider?"). In the spotify tab, Spotify's own volume slider sets the loudness ("shouldnt spotify volume slider decide the strength for the spotify side of emo?"), so that tab has none.

## Design

**Pros**
- Your own Spotify app: playlists, queue and likes, no link pasting, no YouTube Music matching.
- Slowed down with reverb, without dips: emo cuts Spotify's pause fades out and joins the replay in their place.
- At 1× (reverb only), Spotify never pauses.
- Spotify's window stays within a few seconds of what you hear.
- Pause, next, previous and seek in Spotify still work: emo follows them.

**Cons**
- No speeding up: the speed slider stops at 1× in the spotify tab, because emo can't play sound Spotify hasn't produced yet.
- When slowed, Spotify pauses for a few seconds at a time, and its progress bar steps back each time.
- A power cut in Spotify mode leaves Spotify at `LIVE_MIXER_LEVEL` (Windows remembers it) until emo opens again or the user raises it in the Volume Mixer.
- No export in the spotify tab: emo doesn't record Spotify's stream.
- Windows 10 build 20348 or later, or Windows 11.
- It relies on how Spotify fades and replays today. When a join doesn't match, emo joins plainly and the dip is heard.

### The sound path

1. emo finds Spotify's volume-mixer session (its process is named `Spotify.exe`) and captures that process's tree with process-loopback capture, as 32-bit float at the window's sample rate.
2. emo saves Spotify's mixer level and sets it to `LIVE_MIXER_LEVEL`, and multiplies the capture back up by the saved level divided by `LIVE_MIXER_LEVEL`, so emo plays as loud as Spotify did. Spotify's own volume slider is separate from its mixer level and acts inside Spotify before the capture, so it sets how loud emo plays Spotify.
3. Rust keeps the captured sound. The window pulls a short stretch at a time, and an AudioWorklet plays it at the chosen speed with linear interpolation, like `playbackRate` in the song tab, into the same reverb chain.

### Staying a few seconds ahead

Slowed, emo plays less song per second than Spotify produces, so its saved sound grows.
1. When emo holds `LIVE_LEAD_MAX` of song, it pauses Spotify, drops what was captured from the pause command on (the fade-out starts after it), and seeks Spotify back by `LIVE_REWIND`.
2. When emo is down to `LIVE_LEAD_MIN`, it presses play. Spotify fades in during the replayed stretch.
3. emo finds where the replay lines up with the end of its saved sound by correlation, with sub-sample precision, and continues from the replay after its fade-in. When the replay doesn't match (silence, a changed Spotify), it joins by the seek's timing.
4. emo doesn't pause Spotify within `LIVE_EDGE` of a song's start or end, so a join never crosses a song change or Spotify's crossfade, nor while Spotify doesn't allow seeking (an ad).

### Following the user

- Pause in Spotify: emo pauses at once and seeks Spotify back by `LIVE_REWIND`, so the user's resume is joined like emo's own.
- Next, previous or a seek in Spotify: emo drops its saved sound and plays the new spot straight away.
- emo's play button plays and pauses Spotify.
- Leaving the spotify tab or closing emo: emo restores Spotify's mixer level and seeks Spotify back to what was last heard.

### Spotify's mixer level

- The saved level is written to emo's app-data folder before the level changes, and deleted once restored.
- A watcher, `emo.exe` started with a guard argument, waits for emo's process to end and restores the level if the file is still there: a crash or a kill in Task Manager.
- emo restores the level when Windows ends the session (to verify in phase 1).
- At start, emo restores a level left by a power cut as soon as Spotify's session appears.

### The window

- Two tabs, song and spotify. The song tab is today's window with a small volume slider beside the song title; the volume is remembered between launches and doesn't change an export. The spotify tab shows Spotify's song and artist from the media session, the play button, how far emo is behind Spotify, speed (up to 1×) and reverb.
- All of emo's own text is lowercase. Song titles, artist names and file names keep their case.

## Phases

1. The spotify tab at 1× with reverb: the capture, the mixer level with its safety steps, the song display, emo's play button driving Spotify, and the two-tab lowercase window.
2. Slowing down: the lead, the pause, rewind and join, following the user, and returning Spotify to what was heard.
3. Rust tests for the join (fades, sub-sample offsets, silence, a replay that doesn't match), an end-to-end check at 1× with a test player, checks on the owner's Spotify, `docs/live.md`, the README, and v0.2.0.

## Open

- The owner: whether the song tab's volume sits beside the title (built that way) or in a full row under speed and reverb.
- The owner hears jumps in the song at about 0.8×, a skip of a few seconds or a short hiccup (reported 2026-12-15), with Spotify's crossfade off. The cause isn't known yet: a false `Event::Jump` (it drops up to `LIVE_LEAD_MAX` held) or a join made by timing. `cargo run --example e2e -- live 600 0.8` with Spotify playing prints each jump and join with what emo saw. Two runs on 2026-12-15, both on one song on repeat: 3 joins in 107 s (then the owner paused Spotify) and 21 joins in 600 s, every one matched on the sound, no jump. Not covered yet: song changes (a playlist with repeat off) and the owner's own actions in Spotify. The owner left the hunt there ("just leave it", 2026-12-15).
- The tab naming the song emo plays (2026-12-17) has passed its unit tests, but not `e2e skip 0.8`'s title check: on that run Spotify's queue held one song, so no title changed. Run it with a playlist playing.
- A playtest by the owner, slowed down: a skip, a seek and a pause in Spotify's own window; a song change; Spotify's crossfade setting; Spotify Free's ads, if the owner has a free account to try; whether the joins are heard.
