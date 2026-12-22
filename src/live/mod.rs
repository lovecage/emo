//! Spotify mode: emo plays the Spotify desktop app's own sound with its speed and reverb, live
//! (docs/live.md). One worker thread owns the capture, Spotify's mixer level and its media
//! session; a feeder thread moves the sound into the ring the player reads (ring.rs).

pub mod capture;
mod join;
mod media;
mod mixer;
mod ring;

pub use media::cover;
pub use mixer::{guard, GUARD_FLAG};

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use capture::Capture;
use join::{Joined, Stream, JOIN_FADE, JOIN_WINDOW};
use media::{Announced, Media, Playback, Spotify, Timeline};
use mixer::{Saved, LIVE_MIXER_LEVEL};

use crate::sound::live::Ring;

/// How long the worker waits for sound before its other checks, in ms.
const WAIT_MS: u32 = 20;
/// How often Spotify's mixer sessions are checked: a new session is turned down, a moved level saved.
const SCAN_EVERY: Duration = Duration::from_millis(500);
/// How often the song's title and artist are read, besides when Spotify announces a new song.
const SONG_EVERY: Duration = Duration::from_millis(500);
/// How often Spotify's position is read, to see the user move it, besides when Spotify announces a
/// new report.
const TIMELINE_EVERY: Duration = Duration::from_millis(100);
/// After emo turns a session down or starts a capture, sound captured for this long may still carry
/// another level, so it's silenced.
const SETTLE: Duration = Duration::from_millis(200);
/// A captured stretch with a sample past this after the gain carries a level emo hasn't seen yet,
/// and is silenced rather than played far too loud.
const SAFETY_PEAK: f32 = 2.0;
/// The most sound emo holds for the window, in seconds; older sound goes.
const HELD_MAX: f64 = 30.0;

/// Slowed down, emo pauses Spotify once it holds this much song ahead of what is heard, in seconds.
pub const LIVE_LEAD_MAX: f64 = 6.0;
/// And resumes it once this much is left: more than the rewind and the join take.
const LIVE_LEAD_MIN: f64 = 2.5;
/// How far emo moves Spotify back after pausing it, in seconds: room for the fade-in before the join.
const LIVE_REWIND: f64 = 1.0;
/// emo doesn't pause Spotify this close to a song's start or end, in seconds, so a rewind stays in
/// one song and clear of Spotify's crossfade.
const LIVE_EDGE: f64 = 3.0;

// Spotify's timings, measured (docs/research/spotify-capture).
/// A seek back from the position Spotify reports after a pause replays as if that position lay this
/// far after the pause command, in seconds.
const REPORT_LEAD: f64 = 0.33;
/// Windows reports a pause about this long after the command, in seconds; the fade-out starts after
/// the command, so a cut this far before the report comes before the fade.
const PAUSE_REPORTED_AFTER: f64 = 0.3;
/// Spotify's sound comes back this long after a play command, in seconds.
const RESUME_DELAY: f64 = 0.035;
/// After emo presses play or pause, Windows may still report the old state for this long.
const COMMAND_SETTLE: Duration = Duration::from_secs(1);
/// emo waits this long for Spotify to report its position after a pause before working it out.
const REPORT_WAIT: Duration = Duration::from_secs(1);
/// emo gives up on a pause of its own that Spotify hasn't made after this, and carries on.
const PAUSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Spotify's position this far from where it should be means the user moved it, in seconds.
const JUMP: f64 = 1.5;
/// On leaving Spotify mode, emo moves Spotify back to what was heard when it held at least this much, in seconds.
const GIVE_BACK_FROM: f64 = 0.5;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Event {
    /// Spotify isn't open.
    Waiting,
    /// `playing`: whether the user has Spotify playing. emo's own pauses don't count.
    Song {
        title: String,
        artist: String,
        playing: bool,
    },
    /// The user moved Spotify elsewhere: the window drops the sound it holds.
    Jump(Moved),
    /// A join over Spotify's pause fades, `how`: "matched" on the sound, "silent" (silence before the
    /// cut), "timed" (no match good enough) or "plain" (no rewind). `score`: the best correlation
    /// found. `fresh`: whether the rewind went from a position Spotify reported after the pause.
    Joined {
        how: &'static str,
        score: Option<f64>,
        fresh: bool,
    },
    Error {
        text: String,
    },
}

/// What emo saw when it took Spotify's position for a move by the user, for the end-to-end test.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Moved {
    /// How far Spotify was from where emo expected it, in seconds.
    off: f64,
    /// Spotify's position, and how much of its song was left at the reading before, in seconds.
    position: f64,
    left: f64,
    /// Seconds since Spotify last reported its position.
    age: f64,
    /// Seen while emo had Spotify paused, where `off` counts from the rewind's target.
    paused: bool,
}

enum Command {
    Press(bool),
}

#[derive(Default)]
pub struct Live(Mutex<Option<Running>>);

struct Running {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    feeder: JoinHandle<()>,
    commands: Sender<Command>,
    file: PathBuf,
}

/// The process that plays Spotify's sound, for the end-to-end test's own recording of it.
pub fn spotify_pid() -> Option<u32> {
    mixer::com();
    mixer::spotify_sessions().first().map(|s| s.pid)
}

/// At start: puts back a Spotify level that a power cut left turned down.
pub fn restore_left_over(app_data: &Path) {
    mixer::restore_left_over(app_data.join(mixer::LEVEL_FILE));
}

/// What the worker tells the window.
pub type Events = Box<dyn Fn(Event) + Send>;

impl Live {
    /// Starts Spotify mode, capturing into `ring` at its rate, the output's. `app_data`: emo's
    /// folder, where Spotify's level is saved.
    pub fn start(&self, app_data: &Path, ring: Arc<Ring>, events: Events) {
        self.stop();
        let rate = ring.rate;
        let file = app_data.join(mixer::LEVEL_FILE);
        mixer::start_guard(&file);
        mixer::LIVE_RUNNING.store(true, Ordering::SeqCst);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream = Arc::new(Mutex::new(Stream::new(rate)));
        let (commands, received) = channel();
        let worker = std::thread::spawn({
            let (file, stop, stream) = (file.clone(), stop_flag.clone(), stream.clone());
            let ring = ring.clone();
            move || Worker::new(file, rate, stream, ring, events).run(&stop, &received)
        });
        let feeder = std::thread::spawn({
            let (stop, ring) = (stop_flag.clone(), ring.clone());
            move || ring::feed(&ring, &stream, rate, &stop)
        });
        *self.0.lock().unwrap() = Some(Running {
            stop: stop_flag,
            worker,
            feeder,
            commands,
            file,
        });
    }

    /// Ends Spotify mode and gives Spotify back. Also called on exit, a Windows shutdown included.
    pub fn stop(&self) {
        let Some(running) = self.0.lock().unwrap().take() else {
            return;
        };
        running.stop.store(true, Ordering::SeqCst);
        let _ = running.worker.join();
        let _ = running.feeder.join();
        mixer::LIVE_RUNNING.store(false, Ordering::SeqCst);
        // Spotify closed meanwhile: its level is put back once it opens again.
        mixer::restore_left_over(running.file);
    }

    /// The window's play button: plays (`true`) or pauses Spotify, as the user.
    pub fn press(&self, play: bool) {
        if let Some(running) = self.0.lock().unwrap().as_ref() {
            let _ = running.commands.send(Command::Press(play));
        }
    }
}

/// Now, in the performance counter's 100 ns units that capture packets are stamped in.
fn clock() -> u64 {
    let (mut count, mut frequency) = (0i64, 1i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (count as u128 * 10_000_000 / frequency.max(1) as u128) as u64
}

/// Seconds since `reported`, a `DateTime` reading.
fn age(reported: i64) -> f64 {
    (media::now_utc() - reported) as f64 / 1e7
}

fn due(last: &mut Option<Instant>, every: Duration) -> bool {
    let now = Instant::now();
    if last.is_some_and(|t| now - t < every) {
        return false;
    }
    *last = Some(now);
    true
}

/// Where Spotify paused, at `at`: the position it reported after the pause, or else its last report
/// carried forward to `at`, counted from `resumed` when that report was made during an earlier pause.
fn paused_at(timeline: &Timeline, at: i64, resumed: i64) -> f64 {
    if timeline.reported >= at {
        timeline.position
    } else {
        media::carried_forward(timeline.position, timeline.reported, resumed, at)
    }
}

/// Spotify paused with emo holding sound back.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seek {
    /// Waiting for Spotify to report its position, then emo moves it back.
    Pending,
    /// Moved back to this position; the replay is joined on the sound before the cut.
    Done(f64),
    /// No rewind: Spotify carries on where it stopped (too little held, or no seek allowed).
    Plain,
    /// The user moved Spotify while it was paused: its sound starts afresh.
    Moved(Moved),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hold {
    Free,
    Paused {
        since: Instant,
        /// When the cut is, by the system clock, to check that a position report came after it.
        at: i64,
        seek: Seek,
        /// The user paused, so emo waits for them; otherwise emo resumes once its lead runs low.
        by_user: bool,
    },
}

struct Worker {
    rate: u32,
    stream: Arc<Mutex<Stream>>,
    /// The player's ring, to see how far it has played.
    ring: Arc<Ring>,
    events: Events,
    saved: Saved,
    media: Media,
    spotify: Option<Spotify>,
    announced: Arc<Announced>,
    sessions: Vec<mixer::Session>,
    capture: Option<Capture>,
    capture_error: Option<String>,
    /// Frames captured so far, and the recording time of recent packets' first frames.
    captured: u64,
    times: VecDeque<(u64, u64)>,
    quiet_until: Instant,
    hold: Hold,
    user_paused: bool,
    playback: Playback,
    /// A play or pause emo pressed, which Windows may not report yet.
    expect: Option<(Playback, Instant)>,
    /// Spotify's position at the last reading, and when that was. From a rewind of emo's own until
    /// the resume after it, the rewind's target.
    timeline: Option<(Timeline, Instant)>,
    /// Spotify's song, title and artist, at the last reading.
    song: Option<(String, String)>,
    /// The song emo plays, which the tab names.
    heard: Option<(String, String)>,
    /// Songs Spotify moved on to that emo hasn't played yet, each with where its sound starts, by
    /// `Stream::passed`.
    coming: VecDeque<(u64, Option<(String, String)>)>,
    /// Whether the last rewind went from a position Spotify reported after the pause.
    seek_fresh: bool,
    /// When Spotify last resumed after a pause, in `DateTime` units: Spotify's position counts on
    /// from there, not from a report it made while paused.
    resumed_at: i64,
    sent: Option<Event>,
    last_scan: Option<Instant>,
    last_song: Option<Instant>,
    last_timeline: Option<Instant>,
}

impl Worker {
    fn new(file: PathBuf, rate: u32, stream: Arc<Mutex<Stream>>, ring: Arc<Ring>, events: Events) -> Worker {
        mixer::com();
        Worker {
            rate,
            stream,
            ring,
            events,
            saved: Saved::load(file),
            media: Media::default(),
            spotify: None,
            announced: Arc::default(),
            sessions: Vec::new(),
            capture: None,
            capture_error: None,
            captured: 0,
            times: VecDeque::new(),
            quiet_until: Instant::now(),
            hold: Hold::Free,
            user_paused: false,
            playback: Playback::Other,
            expect: None,
            timeline: None,
            song: None,
            heard: None,
            coming: VecDeque::new(),
            seek_fresh: false,
            resumed_at: 0,
            sent: None,
            last_scan: None,
            last_song: None,
            last_timeline: None,
        }
    }

    fn run(mut self, stop: &AtomicBool, commands: &Receiver<Command>) {
        while !stop.load(Ordering::SeqCst) {
            if due(&mut self.last_scan, SCAN_EVERY) {
                self.scan();
            }
            self.read_sound();
            while let Ok(Command::Press(play)) = commands.try_recv() {
                self.press(play);
            }
            self.follow_spotify();
            self.keep_lead();
            if due(&mut self.last_song, SONG_EVERY) | self.announced.take_song() {
                let song = self.spotify.as_ref().and_then(Spotify::song);
                self.read_song(song);
            }
            self.reach_songs();
        }
        self.give_back();
    }

    fn seconds(&self, frames: usize) -> f64 {
        frames as f64 / self.rate as f64
    }

    fn frames(&self, seconds: f64) -> usize {
        (seconds.max(0.0) * self.rate as f64).round() as usize
    }

    fn lead(&self) -> f64 {
        self.seconds(self.stream.lock().unwrap().held_frames())
    }

    fn send(&mut self, event: Event) {
        (self.events)(event);
    }

    /// Whether the user has Spotify playing, as the window shows it. emo's own pauses don't count. A
    /// play emo just pressed counts before Windows reports it; otherwise a report in between would
    /// have the window hold its sound until the next one.
    fn playing(&self) -> bool {
        let pressed_play = matches!(self.expect, Some((Playback::Playing, _)));
        !self.user_paused && (self.playback == Playback::Playing || pressed_play || self.hold != Hold::Free)
    }

    /// Spotify plays `song` now. Its sound starts after all emo holds, so the tab names it once emo
    /// has played that (`reach_songs`): slowed, a song that ends on its own goes on in emo for
    /// emo's lead after Spotify has moved on.
    fn read_song(&mut self, song: Option<(String, String)>) {
        if song != self.song {
            self.song = song.clone();
            let stream = self.stream.lock().unwrap();
            let starts = stream.passed() + stream.held_frames() as u64;
            drop(stream);
            self.coming.push_back((starts, song));
        }
        self.reach_songs();
    }

    /// Names in the tab the songs whose sound emo has started playing.
    fn reach_songs(&mut self) {
        let played = self.ring.played() as u64 + self.stream.lock().unwrap().limited();
        let mut reached = false;
        while self.coming.front().is_some_and(|(starts, _)| *starts <= played) {
            self.heard = self.coming.pop_front().and_then(|(_, song)| song);
            reached = true;
        }
        if reached {
            self.report();
        }
    }

    /// After a jump emo plays Spotify's sound from now on, so the tab names Spotify's song at once.
    fn hear_now(&mut self) {
        self.coming.clear();
        self.heard = self.song.clone();
        self.report();
    }

    /// Sends the window what emo plays, when it changed.
    fn report(&mut self) {
        let event = match (&self.capture_error, &self.spotify, &self.heard) {
            (Some(text), _, _) => Event::Error { text: text.clone() },
            (None, None, _) => Event::Waiting,
            (None, Some(_), song) => {
                let (title, artist) = song.clone().unwrap_or_default();
                Event::Song {
                    title,
                    artist,
                    playing: self.playing(),
                }
            }
        };
        if self.sent.as_ref() != Some(&event) {
            self.send(event.clone());
            self.sent = Some(event);
        }
    }

    /// Spotify's mixer sessions, its media session and the capture.
    fn scan(&mut self) {
        self.sessions = mixer::spotify_sessions();
        if self.saved.hold_down(&self.sessions) {
            self.quiet_until = Instant::now() + SETTLE;
        }
        let found = self.media.find();
        if found.as_ref() != self.spotify.as_ref().map(Spotify::session) {
            self.spotify = found.map(|session| Spotify::watch(session, &self.announced));
        }
        let pid = self.sessions.first().map(|s| s.pid);
        if self.capture.as_ref().map(|c| c.pid) != pid {
            self.capture = None;
            if let Some(pid) = pid {
                match Capture::start(pid, self.rate) {
                    Ok(started) => {
                        self.capture = Some(started);
                        self.capture_error = None;
                        self.quiet_until = self.quiet_until.max(Instant::now() + SETTLE);
                    }
                    Err(text) => self.capture_error = Some(text),
                }
            }
        }
    }

    fn read_sound(&mut self) {
        let Some(capture) = &self.capture else {
            std::thread::sleep(Duration::from_millis(WAIT_MS as u64));
            return;
        };
        capture.wait(WAIT_MS);
        let mut chunk = Vec::new();
        let packets = match capture.read(&mut chunk) {
            Ok(packets) => packets,
            Err(_) => {
                // Spotify closed or switched devices: the next scan starts a new capture.
                self.capture = None;
                self.last_scan = None;
                return;
            }
        };
        for (frames, recorded) in packets {
            self.times.push_back((self.captured, recorded));
            self.captured += frames as u64;
        }
        let oldest = self.captured.saturating_sub(self.frames(HELD_MAX) as u64);
        while self.times.len() > 1 && self.times[1].0 < oldest {
            self.times.pop_front();
        }
        if chunk.is_empty() {
            return;
        }
        let gain = self
            .sessions
            .first()
            .and_then(|s| Some(self.saved.level(&s.device) / s.level()?.max(LIVE_MIXER_LEVEL)))
            .unwrap_or(0.0);
        let silence = Instant::now() < self.quiet_until || chunk.iter().any(|s| (s * gain).abs() > SAFETY_PEAK);
        for sample in chunk.iter_mut() {
            *sample = if silence { 0.0 } else { *sample * gain };
        }
        let joined = {
            let mut stream = self.stream.lock().unwrap();
            let joined = stream.push(&chunk);
            stream.limit(self.frames(HELD_MAX));
            joined
        };
        if let Some(joined) = joined {
            let (how, score) = match joined {
                Joined::Matched(score) => ("matched", Some(score)),
                Joined::Silent => ("silent", None),
                Joined::Timed { best } => ("timed", best),
                Joined::Plain => ("plain", None),
            };
            self.send(Event::Joined {
                how,
                score,
                fresh: self.seek_fresh,
            });
        }
    }

    /// How many of the frames captured so far were recorded after `time` (a `clock` reading).
    fn frames_after(&self, time: u64) -> usize {
        let at = match self.times.iter().rev().find(|(_, recorded)| *recorded <= time) {
            Some(&(frame, recorded)) => frame + (time - recorded) * self.rate as u64 / 10_000_000,
            None => self.times.front().map_or(self.captured, |&(frame, _)| frame),
        };
        self.captured.saturating_sub(at) as usize
    }

    /// Spotify paused at `time`: cuts the held sound there when enough of it is still held to rewind
    /// and join; otherwise the window has already played past it, and the pause is plain.
    fn cut(&mut self, time: u64, by_user: bool) {
        let after = self.frames_after(time);
        let mut stream = self.stream.lock().unwrap();
        let room = self.frames(JOIN_WINDOW) + self.frames(JOIN_FADE);
        let (after, seek) = if after + room <= stream.held_frames() {
            (after, Seek::Pending)
        } else {
            (0, Seek::Plain)
        };
        stream.cut(after);
        drop(stream);
        let at = media::now_utc() - (self.seconds(after) * 1e7) as i64;
        self.hold = Hold::Paused {
            since: Instant::now(),
            at,
            seek,
            by_user,
        };
    }

    /// Spotify plays again: joins its sound on to what emo holds.
    fn rejoin(&mut self) {
        let Hold::Paused { seek, .. } = self.hold else { return };
        self.resumed_at = media::now_utc();
        let mut stream = self.stream.lock().unwrap();
        match seek {
            Seek::Done(_) => {
                let expected = self.frames(LIVE_REWIND - REPORT_LEAD);
                stream.replay(expected, self.frames(RESUME_DELAY) + expected);
            }
            Seek::Plain | Seek::Pending => stream.resume_plain(),
            Seek::Moved(moved) => {
                stream.clear();
                drop(stream);
                self.send(Event::Jump(moved));
                self.hold = Hold::Free;
                self.timeline = None;
                self.hear_now();
                return;
            }
        }
        drop(stream);
        self.hold = Hold::Free;
        // Spotify resumes from the rewind's target, so its first report after the resume is checked
        // against that. A skip in Spotify during emo's pause resumes it at once, and the new song's
        // report would otherwise become where Spotify should be, and its old song play on.
        self.timeline = match seek {
            Seek::Done(_) => self.timeline.map(|(timeline, _)| (timeline, Instant::now())),
            _ => None,
        };
    }

    /// The window's play button.
    fn press(&mut self, play: bool) {
        if let (false, Hold::Paused { by_user, .. }) = (play, &mut self.hold) {
            // Spotify is already paused for emo's lead: now emo waits for the user.
            *by_user = true;
            self.user_paused = true;
            self.report();
            return;
        }
        let Some(spotify) = &self.spotify else { return };
        let time = clock();
        if !spotify.press(play) {
            return;
        }
        self.expect = Some((
            if play { Playback::Playing } else { Playback::Paused },
            Instant::now() + COMMAND_SETTLE,
        ));
        if play {
            self.rejoin();
            self.user_paused = false;
        } else {
            self.cut(time, true);
            self.user_paused = true;
        }
        self.report();
    }

    /// Follows what the user does in Spotify: pause, play, and moving it elsewhere.
    fn follow_spotify(&mut self) {
        let Some(spotify) = &self.spotify else { return };
        let observed = spotify.playback();
        if let Some((want, until)) = self.expect {
            if observed != want && Instant::now() < until {
                return;
            }
            self.expect = None;
            self.playback = observed;
        }
        if observed != self.playback {
            let was = self.playback;
            self.playback = observed;
            match (observed, self.hold) {
                (Playback::Paused, Hold::Free) if was == Playback::Playing => {
                    // The user paused in Spotify; Windows reports it after the fade-out.
                    let time = clock().saturating_sub((PAUSE_REPORTED_AFTER * 1e7) as u64);
                    self.cut(time, true);
                    self.user_paused = true;
                    self.report();
                }
                (Playback::Playing, Hold::Paused { .. }) => {
                    // The user played: after their own pause, or during one of emo's.
                    self.rejoin();
                    self.user_paused = false;
                    self.report();
                }
                _ => {}
            }
        }

        let Some(spotify) = &self.spotify else { return };
        match self.hold {
            Hold::Paused {
                since,
                at,
                seek: Seek::Pending,
                by_user,
            } if observed == Playback::Paused => {
                // Move Spotify back, from the position it reported after the pause.
                let Some(timeline) = spotify.timeline(false, 0) else {
                    return;
                };
                let fresh = timeline.reported >= at;
                if !fresh && since.elapsed() < REPORT_WAIT {
                    return;
                }
                let paused_at = paused_at(&timeline, at, self.resumed_at);
                self.seek_fresh = fresh;
                let target = (paused_at - LIVE_REWIND).max(0.0);
                let seek = if spotify.can_seek() && spotify.seek(target) {
                    self.timeline = Some((
                        Timeline {
                            position: target,
                            ..timeline
                        },
                        Instant::now(),
                    ));
                    Seek::Done(target)
                } else {
                    Seek::Plain
                };
                self.hold = Hold::Paused {
                    since,
                    at,
                    seek,
                    by_user,
                };
            }
            Hold::Paused {
                since,
                by_user: false,
                seek: Seek::Pending,
                ..
            } if since.elapsed() > PAUSE_TIMEOUT => {
                // Spotify never paused: carry on.
                self.stream.lock().unwrap().resume_plain();
                self.hold = Hold::Free;
            }
            Hold::Paused {
                since,
                at,
                seek: Seek::Done(target),
                by_user,
            } => {
                // The user moving Spotify while it's paused.
                if due(&mut self.last_timeline, TIMELINE_EVERY) | self.announced.take_timeline() {
                    if let Some(timeline) = spotify.timeline(false, 0) {
                        let off = timeline.position - target;
                        if off.abs() > JUMP {
                            let moved = Moved {
                                off,
                                position: timeline.position,
                                left: timeline.end - timeline.position,
                                age: age(timeline.reported),
                                paused: true,
                            };
                            self.hold = Hold::Paused {
                                since,
                                at,
                                seek: Seek::Moved(moved),
                                by_user,
                            };
                        }
                    }
                }
            }
            Hold::Free
                if observed == Playback::Playing
                    && (due(&mut self.last_timeline, TIMELINE_EVERY) | self.announced.take_timeline()) =>
            {
                self.watch_for_jumps();
            }
            _ => {}
        }
    }

    /// A position far from where Spotify should be is the user moving it, unless one song ran out
    /// and the next began.
    fn watch_for_jumps(&mut self) {
        let Some(spotify) = &self.spotify else { return };
        let Some(now) = spotify.timeline(true, self.resumed_at) else {
            return;
        };
        if let Some((before, read)) = self.timeline {
            let predicted = before.position + read.elapsed().as_secs_f64();
            let left = before.end - before.position;
            let next_song = left < LIVE_EDGE + 1.0 && now.position < LIVE_EDGE + 1.0;
            let off = now.position - predicted;
            if off.abs() > JUMP && !next_song {
                self.stream.lock().unwrap().clear();
                self.send(Event::Jump(Moved {
                    off,
                    position: now.position,
                    left,
                    age: age(now.reported),
                    paused: false,
                }));
                self.hear_now();
            }
        }
        self.timeline = Some((now, Instant::now()));
    }

    /// Slowed down: pauses Spotify once emo holds `LIVE_LEAD_MAX` ahead, and resumes it at `LIVE_LEAD_MIN`.
    fn keep_lead(&mut self) {
        if self.expect.is_some() {
            return;
        }
        let Some(spotify) = &self.spotify else { return };
        let lead = self.lead();
        match self.hold {
            Hold::Free if !self.user_paused && self.playback == Playback::Playing && lead >= LIVE_LEAD_MAX => {
                if !self.stream.lock().unwrap().is_flowing() {
                    return;
                }
                let Some(timeline) = spotify.timeline(true, self.resumed_at) else {
                    return;
                };
                let clear_of_edges = timeline.position >= LIVE_EDGE
                    && (timeline.end <= 0.0 || timeline.end - timeline.position >= LIVE_EDGE);
                if !clear_of_edges {
                    return;
                }
                let time = clock();
                let can_seek = spotify.can_seek();
                if spotify.press(false) {
                    self.expect = Some((Playback::Paused, Instant::now() + COMMAND_SETTLE));
                    self.cut(time, false);
                    if !can_seek {
                        if let Hold::Paused { seek, .. } = &mut self.hold {
                            *seek = Seek::Plain;
                        }
                    }
                }
            }
            // A move by the user during one of emo's pauses resumes at once: they want to hear the new
            // spot now, and `rejoin` drops what emo held.
            Hold::Paused {
                by_user: false, seek, ..
            } if matches!(seek, Seek::Moved(_))
                || (matches!(seek, Seek::Done(_) | Seek::Plain) && lead <= LIVE_LEAD_MIN) =>
            {
                if spotify.press(true) {
                    self.expect = Some((Playback::Playing, Instant::now() + COMMAND_SETTLE));
                    self.rejoin();
                }
            }
            _ => {}
        }
    }

    /// Leaving Spotify mode: Spotify goes back to what was last heard, plays again if emo paused it,
    /// and gets its mixer level back.
    fn give_back(mut self) {
        self.capture = None;
        let lead = self.lead();
        if let Some(spotify) = &self.spotify {
            match self.hold {
                Hold::Free if self.playback == Playback::Playing && lead > GIVE_BACK_FROM => {
                    if let Some(timeline) = spotify.timeline(true, self.resumed_at) {
                        if timeline.position >= lead {
                            spotify.seek(timeline.position - lead);
                        }
                    }
                }
                Hold::Paused { seek, by_user, .. } => {
                    if let Seek::Done(target) = seek {
                        let heard = target + LIVE_REWIND - REPORT_LEAD - lead;
                        if heard >= 0.0 {
                            spotify.seek(heard);
                        }
                    }
                    if !by_user {
                        spotify.press(true);
                    }
                }
                _ => {}
            }
        }
        self.saved.restore(&mixer::spotify_sessions());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::live::Reader;
    use crate::sound::resample::Resampler;

    fn worker() -> Worker {
        let file = std::env::temp_dir().join("emo-test-no-level-file.json");
        let stream = Arc::new(Mutex::new(Stream::new(48_000)));
        Worker::new(file, 48_000, stream, Arc::new(Ring::new(48_000)), Box::new(|_| ()))
    }

    #[test]
    fn a_play_emo_pressed_shows_as_playing_before_windows_reports_it() {
        let mut worker = worker();
        // emo resumed Spotify after its own pause; Windows still reports the pause.
        worker.playback = Playback::Paused;
        worker.expect = Some((Playback::Playing, Instant::now() + COMMAND_SETTLE));
        assert!(worker.playing());
        // Without that press, Spotify reported paused and not held by emo is paused.
        worker.expect = None;
        assert!(!worker.playing());
    }

    #[test]
    fn a_resume_after_a_rewind_checks_spotify_against_the_rewinds_target() {
        let mut worker = worker();
        // emo rewound Spotify to 30 s four seconds ago, during its own pause.
        let target = Timeline {
            position: 30.0,
            end: 200.0,
            reported: 0,
        };
        worker.timeline = Some((target, Instant::now() - Duration::from_secs(4)));
        worker.hold = Hold::Paused {
            since: Instant::now(),
            at: 0,
            seek: Seek::Done(30.0),
            by_user: false,
        };
        worker.rejoin();
        // Spotify should be at 30 s from the resume on, so a skip's report at 0 s is a jump.
        let (expected, from) = worker.timeline.expect("a position to check the next report against");
        assert_eq!(expected.position, 30.0);
        assert!(from.elapsed() < Duration::from_secs(1));
    }

    fn song(title: &str) -> Option<(String, String)> {
        Some((title.to_string(), "artist".to_string()))
    }

    /// Spotify sends `seconds` more sound.
    fn capture(worker: &Worker, seconds: f64) {
        let frames = (seconds * 48_000.0) as usize;
        worker.stream.lock().unwrap().push(&vec![0.0; frames * 2]);
    }

    /// The feeder and the player: `seconds` of the held sound go into the ring and are played.
    fn play(worker: &Worker, reader: &mut Reader, seconds: f64) {
        let mut resampler = Resampler::default();
        for _ in 0..(seconds / 0.05).round() as usize {
            let samples = worker.stream.lock().unwrap().take(2_400);
            worker.ring.write(&samples, 0.0);
            reader.play(&mut [0.0; 2_400 * 2], 48_000, &mut resampler);
        }
    }

    #[test]
    fn the_tab_names_a_song_once_emo_plays_its_sound() {
        let mut worker = worker();
        let mut reader = Reader::new(worker.ring.clone(), 1.0);
        worker.read_song(song("first"));
        assert_eq!(worker.heard, song("first"));
        // Spotify moves on to the next song while 2 s of the first is held.
        capture(&worker, 2.0);
        worker.read_song(song("next"));
        capture(&worker, 1.0);
        play(&worker, &mut reader, 1.9);
        worker.reach_songs();
        assert_eq!(worker.heard, song("first"));
        play(&worker, &mut reader, 0.2);
        worker.reach_songs();
        assert_eq!(worker.heard, song("next"));
    }

    #[test]
    fn after_a_jump_the_tab_names_spotifys_song_at_once() {
        let mut worker = worker();
        worker.read_song(song("first"));
        capture(&worker, 3.0);
        worker.read_song(song("next"));
        assert_eq!(worker.heard, song("first"));
        worker.stream.lock().unwrap().clear();
        worker.hear_now();
        assert_eq!(worker.heard, song("next"));
        assert!(worker.coming.is_empty());
    }

    #[test]
    fn sound_dropped_unheard_counts_as_passed() {
        let mut worker = worker();
        let mut reader = Reader::new(worker.ring.clone(), 1.0);
        worker.read_song(song("first"));
        capture(&worker, 3.0);
        worker.read_song(song("next"));
        // Only the last second is kept: the next song starts 1 s on.
        worker.stream.lock().unwrap().limit(48_000);
        capture(&worker, 1.0);
        play(&worker, &mut reader, 0.9);
        worker.reach_songs();
        assert_eq!(worker.heard, song("first"));
        play(&worker, &mut reader, 0.2);
        worker.reach_songs();
        assert_eq!(worker.heard, song("next"));
    }

    #[test]
    fn a_pause_without_a_fresh_report_counts_only_the_time_played_since_the_resume() {
        let second = 10_000_000;
        // Spotify last reported 30 s while paused at 100 s, resumed at 104 s, paused again at 120 s
        // and sent no report after: it paused 16 s on, at 46 s.
        let timeline = Timeline {
            position: 30.0,
            end: 200.0,
            reported: 100 * second,
        };
        assert_eq!(paused_at(&timeline, 120 * second, 104 * second), 46.0);
        // A report made after the pause is where it paused.
        let fresh = Timeline {
            reported: 121 * second,
            ..timeline
        };
        assert_eq!(paused_at(&fresh, 120 * second, 104 * second), 30.0);
    }

    #[test]
    fn emos_own_pause_shows_as_playing() {
        let mut worker = worker();
        worker.playback = Playback::Paused;
        worker.hold = Hold::Paused {
            since: Instant::now(),
            at: 0,
            seek: Seek::Pending,
            by_user: false,
        };
        assert!(worker.playing());
    }
}
