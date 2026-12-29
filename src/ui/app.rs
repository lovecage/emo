//! What the window shows and what its controls do (docs/window.md): the two tabs, loading a file or
//! a link, the transport, the sliders, export, and the spotify tab. Long work runs on other threads
//! and reports back as `Event`s.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use super::stage::{slide, smooth, Clock, Sound, Stage};
use super::ticker;
use super::view::{Bar, Id};
use super::window::{Notifier, Win};
use crate::cover::{Cover, Palette};
use crate::export::{self, Format};
use crate::link::{self, Fetches};
use crate::live::slider::Known;
use crate::live::{self, Live, LIVE_LEAD_MAX};
use crate::sound::beats::{self, Beat, Listener};
use crate::sound::decode::decode;
use crate::sound::live::Ring;
use crate::sound::player::Player;
use crate::sound::render::{render, Effects};
use crate::sound::spectrum::Lift;
use crate::sound::{waveform, Song, SPEED_MAX, SPEED_MIN};
use crate::update;

/// Where each tab's volume is remembered between launches, in emo's app-data folder.
const VOLUME_FILE: &str = "volume";
const LIVE_VOLUME_FILE: &str = "live-volume";
/// And where Spotify's own volume slider was when emo last read it.
const SPOTIFY_SLIDER_FILE: &str = "spotify-slider";
/// The spotify tab's speed stops at 1×: emo can't play Spotify's sound before Spotify does.
const LIVE_SPEED_MAX: f64 = 1.0;
/// The seconds an element takes to light up under the pointer, and the progress bar to grow.
const LIGHT: f32 = 0.12;
const BAR_GROWTH: f32 = 0.2;
/// The seconds one wave takes to grow out of the speaker, or its cross to be drawn.
const SPEAKER_STEP: f32 = 0.15;
/// The seconds one tab's page takes to slide out and the other's in.
const TURN: f32 = 0.42;
/// The seconds a song takes to come in, over what stood there before.
const ARRIVE: f32 = 0.6;
/// The parts of a song measured for its waveform: more than the window has room for.
const WAVE_PARTS: usize = 1024;
/// Spotify's sound has stopped once the player hasn't moved on for this many seconds.
const LIVE_STALL: f32 = 0.1;
/// How often the spotify tab's "behind" line is brought up to date, in seconds.
pub const LIVE_TICK: f64 = 0.25;
/// What a slider's arrow keys move it by, as a share of its range.
const KEY_STEP: f64 = 0.01;
/// What Page Up and Page Down move a slider by, as a share of its range.
const PAGE_STEP: f64 = 0.1;

/// What other threads report to the window.
pub enum Event {
    Update(update::Status),
    /// A newer emo is in place of this one's exe: it takes over the window, or starts next time.
    UpdateReady {
        version: String,
        exe: PathBuf,
    },
    LinkStatus {
        request: u64,
        text: String,
        progress: Option<f64>,
    },
    LinkDone {
        request: u64,
        result: Result<(Vec<u8>, link::Song), String>,
    },
    Decoded {
        request: u64,
        result: Result<Loaded, String>,
        names: Names,
    },
    /// The cover of the link `request` loads.
    Cover {
        request: u64,
        cover: Option<Arc<Cover>>,
    },
    /// The beats of the song `request` loaded, which take a moment longer than the song.
    Beats {
        request: u64,
        beats: Vec<f64>,
    },
    ExportProgress(f64),
    ExportSaving,
    ExportDone(Result<String, String>),
    Live(live::Event),
    /// The cover of the song Spotify plays, or that it has none.
    LiveCover {
        title: String,
        artist: String,
        cover: Option<Arc<Cover>>,
    },
}

/// A song as it comes from its worker thread.
pub struct Loaded {
    song: Arc<Song>,
    wave: Vec<f32>,
    cover: Option<Arc<Cover>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Song,
    Spotify,
}

/// The current song's names: the title, the artist for the export's tags, and the line under the
/// title (the artist, or a note about the match).
#[derive(Clone, Debug, Default)]
pub struct Names {
    pub title: String,
    pub artist: String,
    pub subtitle: String,
}

/// The song that's in.
pub struct Track {
    pub names: Names,
    /// Its loudness from start to end, for the seek bar.
    pub wave: Vec<f32>,
    cover: Option<Arc<Cover>>,
    /// Its beats in song seconds, once they're found.
    beats: Option<Vec<f64>>,
    /// The load that brought it in.
    request: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusKind {
    /// Working, with no measure of how far: the bar sweeps.
    Busy,
    Progress,
    Error,
    Done,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub text: String,
    pub kind: StatusKind,
    pub cancel: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LiveView {
    /// Spotify isn't open, or plays on another device.
    Waiting,
    Song {
        title: String,
        artist: String,
        playing: bool,
    },
}

/// Spotify mode runs on a thread of its own, so starting and stopping it, which waits for its
/// threads and gives Spotify back, never holds up the window.
struct LiveControl {
    orders: Option<Sender<Order>>,
    thread: Option<JoinHandle<()>>,
}

enum Order {
    Start(PathBuf, Arc<Ring>, Known, live::Events),
    Stop,
    Press(bool),
    ByEar,
}

impl LiveControl {
    fn new() -> LiveControl {
        let (orders, received) = std::sync::mpsc::channel::<Order>();
        let thread = std::thread::spawn(move || {
            let live = Live::default();
            for order in received {
                match order {
                    Order::Start(app_data, ring, known, events) => live.start(&app_data, ring, known, events),
                    Order::Stop => live.stop(),
                    Order::Press(play) => live.press(play),
                    Order::ByEar => live.by_ear(),
                }
            }
            // The window is closing.
            live.stop();
        });
        LiveControl {
            orders: Some(orders),
            thread: Some(thread),
        }
    }

    fn send(&self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    /// Ends Spotify mode and waits until Spotify has been given back.
    fn close(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct App {
    pub player: Player,
    live: LiveControl,
    fetches: Arc<Fetches>,
    notify: Notifier,
    app_data: PathBuf,
    pub win: Win,
    pub tab: Tab,
    pub song: Option<Track>,
    /// Counts loads, so a cancelled or replaced one is ignored when it finishes.
    load_request: u64,
    /// A link's cover that came before its song was decoded, and its load.
    early_cover: Option<(u64, Arc<Cover>)>,
    pub status: Option<Status>,
    /// The seek slider's place while it's dragged.
    pub seeking: Option<f64>,
    pub speed: f64,
    pub reverb: f64,
    pub bass: f64,
    pub volume: f64,
    pub format: Format,
    pub format_open: bool,
    /// The format list's lit row.
    pub menu_choice: usize,
    pub exporting: bool,
    pub link_focused: bool,
    pub live_view: LiveView,
    pub live_error: Option<String>,
    pub live_speed: f64,
    pub live_reverb: f64,
    pub live_bass: f64,
    pub live_volume: f64,
    /// What emo knows of Spotify's own slider, and whether it has been read since the tab opened.
    spotify_slider: Known,
    slider_read: bool,
    /// What the tab's loudness is multiplied by until it's opened again (`live::Event::Slider`).
    live_kept: f64,
    /// Seconds of song emo is behind Spotify.
    pub behind: f64,
    live_ring: Option<Arc<Ring>>,
    /// The cover shown on the spotify tab, and the song it was last asked for.
    live_cover: Option<Arc<Cover>>,
    live_cover_for: (String, String),
    /// How far the player was in Spotify's sound when last looked at, and the seconds since it moved.
    live_played: (f64, f32),
    /// Finds the beat of Spotify's sound.
    listener: Listener,
    lift: Lift,
    /// The rings and him.
    pub stage: Stage,
    clock: Clock,
    pub hover: Option<Id>,
    /// Where the pointer is on the waveform, 0 to 1.
    pub seek_over: Option<f32>,
    /// The element the pointer went down on.
    pub pressed: Option<Id>,
    pub focus: Option<Id>,
    /// The focus came from the keyboard, so its ring shows.
    pub focus_visible: bool,
    /// A file or a link is being dragged over the window.
    pub dragging_over: bool,
    pub started: Instant,
    pub lights: Lights,
    /// The status bar's fill.
    bar_fill: Growth,
    /// What the speaker beside the volume shows, on its way to `speaker_level` (view.rs, `speaker`).
    pub speaker: f32,
    /// The page shown: 0 is the song tab's, 1 the spotify tab's, and in between they slide.
    page: f32,
    /// The same for the song tab: 0 is its page with no song in, 1 a song's.
    filled: f32,
    /// How far the last song has come in, 1 once it's there.
    fresh: f32,
    /// The ring around him as it was when the first song came in.
    pub last_ring: Option<Bar>,
}

impl App {
    pub fn new(app_data: PathBuf, notify: Notifier, win: Win) -> App {
        let mut player = Player::start();
        let remembered = |file: &str| {
            std::fs::read_to_string(app_data.join(file))
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| (0.0..=1.0).contains(v))
                .unwrap_or(1.0)
        };
        // The end-to-end test plays its songs unheard.
        let (volume, live_volume, spotify_slider) = if super::log::on() {
            (0.0, 1.0, Known::NOTHING)
        } else {
            let slider = std::fs::read_to_string(app_data.join(SPOTIFY_SLIDER_FILE)).unwrap_or_default();
            (
                remembered(VOLUME_FILE),
                remembered(LIVE_VOLUME_FILE),
                Known::parse(&slider),
            )
        };
        player.set_volume(volume);
        player.set_live_volume(live_volume);
        App {
            player,
            live: LiveControl::new(),
            fetches: Arc::new(Fetches::default()),
            notify,
            app_data,
            win,
            tab: Tab::Song,
            song: None,
            load_request: 0,
            early_cover: None,
            status: None,
            seeking: None,
            speed: 1.0,
            reverb: 0.0,
            bass: 0.0,
            volume,
            format: Format::Mp3,
            format_open: false,
            menu_choice: 0,
            exporting: false,
            link_focused: false,
            live_view: LiveView::Waiting,
            live_error: None,
            live_speed: 1.0,
            live_reverb: 0.0,
            live_bass: 0.0,
            live_volume,
            spotify_slider,
            slider_read: false,
            live_kept: 1.0,
            behind: 0.0,
            live_ring: None,
            live_cover: None,
            live_cover_for: Default::default(),
            live_played: (0.0, 0.0),
            listener: Listener::default(),
            lift: Lift::default(),
            stage: Stage::default(),
            clock: Clock::default(),
            hover: None,
            seek_over: None,
            pressed: None,
            focus: None,
            focus_visible: false,
            dragging_over: false,
            started: Instant::now(),
            lights: Lights::default(),
            bar_fill: Growth::default(),
            speaker: speaker_level(volume),
            page: 0.0,
            filled: 0.0,
            fresh: 1.0,
            last_ring: None,
        }
    }

    // What moves ----------------------------------------------------------------------------------

    /// How far the tabs' pages have slid, 0 for the song tab's to 1 for the spotify tab's.
    pub fn page(&self) -> f32 {
        smooth(self.page)
    }

    /// Whether one tab's page is still sliding out and the other's in.
    pub fn turning(&self) -> bool {
        self.page != self.open_page()
    }

    fn open_page(&self) -> f32 {
        match self.tab {
            Tab::Song => 0.0,
            Tab::Spotify => 1.0,
        }
    }

    /// How far the song tab has gone from its page with no song in, 0, to a song's, 1.
    pub fn filled(&self) -> f32 {
        smooth(self.filled)
    }

    fn full(&self) -> f32 {
        if self.song.is_some() {
            1.0
        } else {
            0.0
        }
    }

    /// How far a song that has just come in shows, 0 to 1.
    pub fn fresh(&self) -> f32 {
        smooth(self.fresh)
    }

    /// Whether the link box is on its way somewhere: its page slides, or a song's page comes in.
    pub fn link_moves(&self) -> bool {
        self.turning() || self.filled != self.full()
    }

    /// Whether one page still takes another's place.
    pub fn changing(&self) -> bool {
        self.link_moves() || self.fresh < 1.0
    }

    /// Moves the pages `dt` seconds on.
    pub fn change(&mut self, dt: f32) {
        let (open, full) = (self.open_page(), self.full());
        slide(&mut self.page, open, TURN, dt);
        slide(&mut self.filled, full, ARRIVE, dt);
        slide(&mut self.fresh, 1.0, ARRIVE, dt);
    }

    /// The open tab, and the song in the song tab: another of either is another page.
    pub fn shown(&self) -> (Tab, u64) {
        (self.tab, self.song.as_ref().map_or(0, |s| s.request))
    }

    /// Moves the controls `dt` seconds on. Returns whether one of them looks different.
    pub fn step(&mut self, dt: f32) -> bool {
        let lit = self.lit();
        let moved = self.controls_moving();
        self.lights.step(lit, dt);
        self.bar_fill.step(dt);
        let level = self.speaker_level();
        slide(&mut self.speaker, level, SPEAKER_STEP, dt);
        self.change(dt);
        moved
    }

    /// The element that's lit: the one under the pointer, or what a dragged song would land on.
    fn lit(&self) -> Option<Id> {
        if self.dragging_over {
            Some(Id::Drop)
        } else {
            self.hover
        }
    }

    fn controls_moving(&self) -> bool {
        self.lights.moving(self.lit())
            || self.bar_fill.moving()
            || self.speaker != self.speaker_level()
            || self.changing()
            || self.busy()
    }

    /// The speaker's level for the open tab's volume.
    fn speaker_level(&self) -> f32 {
        speaker_level(match self.tab {
            Tab::Song => self.volume,
            Tab::Spotify => self.live_volume,
        })
    }

    /// A bar or a ring goes around with no measure of how far.
    fn busy(&self) -> bool {
        self.tab == Tab::Song && self.status.as_ref().is_some_and(|s| s.kind == StatusKind::Busy)
    }

    /// Whether the open tab's sound plays.
    pub fn sounding(&self) -> bool {
        match self.tab {
            Tab::Song => self.player.playing(),
            Tab::Spotify => matches!(self.live_view, LiveView::Song { playing: true, .. }),
        }
    }

    /// Whether the next frame would look different.
    pub fn moving(&self) -> bool {
        self.stage.moving() || self.sounding() || self.controls_moving()
    }

    /// Seconds the player's position is ahead of the sound heard when a frame drawn now is seen.
    fn ahead(&self) -> f64 {
        self.player.delay() - ticker::seen_in()
    }

    /// Moves the rings and him `dt` seconds on, to the sound heard when the frame is seen.
    pub fn move_stage(&mut self, dt: f32) {
        let look = self.dragging_over;
        if self.tab == Tab::Spotify {
            return self.move_live_stage(dt, look);
        }
        // While a song or an update loads, the rings stand as circles around the ring that fills.
        let loads = self
            .status
            .as_ref()
            .is_some_and(|s| matches!(s.kind, StatusKind::Busy | StatusKind::Progress));
        let idle = self.song.is_none() && !loads;
        let song = self.player.song().filter(|_| self.player.playing()).cloned();
        let Some(song) = song else {
            return self.stage.step(dt, None, self.reverb as f32, idle, look);
        };
        let (rate, speed) = (song.rate as f64, self.player.speed());
        let position = self.player.position() - self.ahead() * speed;
        let at = self.clock.follow(position * rate, rate * speed, dt);
        let (left, right) = (song.channel(0), song.channel(1));
        let frame = |i: i64| match usize::try_from(i) {
            Ok(i) if i < left.len() => [left[i], right[i]],
            _ => [0.0; 2],
        };
        let beats = self.song.as_ref().and_then(|s| s.beats.as_ref());
        let sound = Sound {
            frame: &frame,
            at,
            rate: (rate * speed) as f32,
            speed: speed as f32,
            boost: self.bass as f32,
            beat: beats.map_or(Beat::Outside, |b| beats::at(b, at / rate)),
        };
        self.stage.step(dt, Some(&sound), self.reverb as f32, idle, look);
    }

    fn move_live_stage(&mut self, dt: f32, look: bool) {
        let reverb = self.live_reverb as f32;
        let Some(ring) = self.live_ring.clone() else { return };
        let played = ring.played();
        let still = if played == self.live_played.0 {
            self.live_played.1 + dt
        } else {
            0.0
        };
        self.live_played = (played, still);
        if still > LIVE_STALL || played == 0.0 {
            let idle = self.live_view == LiveView::Waiting;
            return self.stage.step(dt, None, reverb, idle, look);
        }
        let rate = ring.rate as f64 * self.live_speed;
        let at = self.clock.follow(played - self.ahead() * rate, rate, dt);
        let lift = self.lift.follow(|i| ring.frame(i), at as i64, dt);
        let frame = |i: i64| ring.frame(i).map(|v| v * lift);
        let sound = Sound {
            frame: &frame,
            at,
            rate: rate as f32,
            speed: self.live_speed as f32,
            boost: self.live_bass as f32,
            beat: self.listener.listen(frame, at, ring.rate as f32, dt),
        };
        self.stage.step(dt, Some(&sound), reverb, false, look);
    }

    /// The picture for when nothing moves: Windows' animations are off, or drawing is slow.
    pub fn stand_still(&mut self) {
        self.step(f32::INFINITY);
        let reverb = match self.tab {
            Tab::Song => self.reverb,
            Tab::Spotify => self.live_reverb,
        };
        self.stage.stand_still(self.sounding(), reverb as f32);
    }

    /// What a playing song changes on the controls: its time, its place in `steps` to its end, and
    /// whether it still plays.
    pub fn transport(&self, steps: f64) -> (String, i64, bool) {
        let place = (self.seek_fraction() * steps).round() as i64;
        (self.times().0, place, self.sounding())
    }

    // The cover -----------------------------------------------------------------------------------

    /// The cover of the open tab's song.
    pub fn cover(&self) -> Option<&Arc<Cover>> {
        match self.tab {
            Tab::Song => self.song.as_ref()?.cover.as_ref(),
            Tab::Spotify if self.live_view == LiveView::Waiting => None,
            Tab::Spotify => self.live_cover.as_ref(),
        }
    }

    /// The colours the window turns to: the cover's, or emo's own.
    pub fn palette(&self) -> Palette {
        self.cover().map_or(Palette::EMO, |c| c.palette)
    }

    /// Asks Spotify for the cover of the song it plays, on a thread of its own.
    fn read_live_cover(&mut self, title: &str, artist: &str) {
        let song = (title.to_string(), artist.to_string());
        if self.live_cover_for == song {
            return;
        }
        self.live_cover_for = song;
        let (title, artist) = (title.to_string(), artist.to_string());
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let cover = live::cover(&title).and_then(|art| Cover::read(&art)).map(Arc::new);
            notify.send(Event::LiveCover { title, artist, cover });
        });
    }

    /// Starts the update check, which reports through the status line.
    pub fn start_update(&self) {
        let (status, ready) = (self.notify.clone(), self.notify.clone());
        std::thread::spawn(move || {
            update::at_launch(
                move |s| status.send(Event::Update(s)),
                move |version, exe| ready.send(Event::UpdateReady { version, exe }),
            )
        });
    }

    /// Whether closing now would lose something: a song, a load, an export, Spotify mode, a link.
    fn in_use(&self) -> bool {
        self.song.is_some()
            || self.tab == Tab::Spotify
            || self.exporting
            || self.loading()
            || !self.win.link_text().is_empty()
    }

    /// A file or a link is loading: its status line has a cancel.
    fn loading(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.cancel)
    }

    /// Starts the new emo in this window's place; it closes this one once it has drawn. Should it
    /// end before that, this window stays, and the new emo starts next time.
    fn hand_off(&mut self, version: String, exe: &Path) {
        match update::start(exe, &self.win.placement()) {
            Ok(mut child) => {
                let notify = self.notify.clone();
                std::thread::spawn(move || {
                    if child.wait().is_ok() {
                        notify.send(Event::Update(update::Status {
                            text: format!("couldn't start emo {version}: it starts next time"),
                            progress: None,
                            error: true,
                        }));
                    }
                });
            }
            Err(e) => self.show_error(&format!("couldn't start emo {version}: {e}")),
        }
    }

    /// Ends everything that must end before emo exits: Spotify mode gives Spotify back, a fetch stops.
    pub fn close(&mut self) {
        self.fetches.cancel();
        self.player.live_stop();
        self.live.close();
    }

    // Status line ---------------------------------------------------------------------------------

    /// A status's bar: filled as far as it is, or going around.
    pub fn bar(&self, status: &Status) -> Bar {
        if status.kind == StatusKind::Progress {
            Bar::Fill(self.bar_fill.value())
        } else {
            Bar::Busy
        }
    }

    fn show_status(&mut self, text: &str, progress: Option<f64>, cancel: bool) {
        if let Some(progress) = progress {
            let going = self.status.as_ref().is_some_and(|s| s.kind == StatusKind::Progress);
            self.bar_fill.grow(progress as f32, going);
        }
        self.status = Some(Status {
            text: text.into(),
            kind: if progress.is_some() {
                StatusKind::Progress
            } else {
                StatusKind::Busy
            },
            cancel,
        });
    }

    fn show_error(&mut self, text: &str) {
        self.status = Some(Status {
            text: text.into(),
            kind: StatusKind::Error,
            cancel: false,
        });
    }

    /// The song asked for can't be played: he shakes his head.
    fn show_no_song(&mut self, text: &str) {
        self.show_error(text);
        self.stage.shake_head();
    }

    /// Says something is done; the window clears it after a while.
    fn show_done(&mut self, text: &str) {
        self.status = Some(Status {
            text: text.into(),
            kind: StatusKind::Done,
            cancel: false,
        });
    }

    /// The time a done line stays is over.
    pub fn clear_done(&mut self) {
        self.status = self.status.take().filter(|s| s.kind != StatusKind::Done);
    }

    /// Whether a done line shows.
    pub fn done(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.kind == StatusKind::Done)
    }

    // Tabs ----------------------------------------------------------------------------------------

    /// Shows a tab. The spotify tab is Spotify mode: opening it starts emo playing Spotify, leaving
    /// it stops.
    pub fn show_tab(&mut self, tab: Tab) {
        if tab == self.tab {
            return;
        }
        self.tab = tab;
        self.format_open = false;
        self.win.show_link(tab == Tab::Song);
        if tab == Tab::Spotify {
            if self.player.playing() {
                self.player.pause();
            }
            self.apply_effects();
            self.live_volume = self.next_live_volume();
            self.live_kept = 1.0;
            self.slider_read = false;
            self.player.set_live_volume(self.live_volume);
            let ring = Arc::new(Ring::new(self.player.rate()));
            self.player.live_start(ring.clone(), self.live_speed);
            let notify = self.notify.clone();
            self.live.send(Order::Start(
                self.app_data.clone(),
                ring.clone(),
                self.spotify_slider,
                Box::new(move |event| notify.send(Event::Live(event))),
            ));
            self.live_ring = Some(ring);
            self.live_played = (0.0, 0.0);
            self.listener = Listener::default();
            self.lift = Lift::default();
            self.live_cover = None;
            self.live_cover_for = Default::default();
        } else {
            self.player.live_stop();
            self.live.send(Order::Stop);
            self.live_ring = None;
            self.apply_effects();
        }
    }

    // Loading -------------------------------------------------------------------------------------

    /// Opens a file: reads and decodes it on another thread, then plays it.
    pub fn open_file(&mut self, path: PathBuf) {
        self.show_tab(Tab::Song);
        // A link still loading is replaced.
        self.fetches.cancel();
        self.load_request += 1;
        let request = self.load_request;
        self.show_status("reading the song…", None, false);
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let names = Names {
            title,
            artist: String::new(),
            subtitle: String::new(),
        };
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
            let file = std::fs::read(&path).map_err(|_| crate::sound::decode::UNREADABLE.to_string());
            read_song(&notify, request, names, file, extension.as_deref());
        });
    }

    /// Loads a pasted, dropped or typed link.
    pub fn load_link(&mut self, text: &str) {
        self.show_tab(Tab::Song);
        let url = as_link(text);
        self.win.set_link_text(&url);
        self.load_request += 1;
        let request = self.load_request;
        self.show_status("starting…", None, true);
        let (fetches, notify) = (self.fetches.clone(), self.notify.clone());
        std::thread::spawn(move || {
            let mut status = |text: &str, progress: Option<f64>| {
                notify.send(Event::LinkStatus {
                    request,
                    text: text.into(),
                    progress,
                })
            };
            let result = fetches.fetch(&url, &mut status);
            let art = result.as_ref().ok().and_then(|(_, song)| song.art.clone());
            notify.send(Event::LinkDone { request, result });
            // The song doesn't wait for its cover.
            if let Some(file) = art.and_then(|url| link::picture(&url)) {
                let cover = Cover::read(&file).map(Arc::new);
                notify.send(Event::Cover { request, cover });
            }
        });
    }

    /// The cancel button: the link being fetched is dropped.
    pub fn cancel(&mut self) {
        self.load_request += 1;
        self.fetches.cancel();
        self.status = None;
    }

    /// The ok on an error.
    pub fn dismiss(&mut self) {
        self.status = None;
    }

    /// The link box's Enter.
    pub fn submit_link(&mut self) {
        let text = self.win.link_text();
        if !text.trim().is_empty() {
            self.load_link(&text);
        }
    }

    /// Ctrl+V outside the link box: loads the clipboard when it holds one link.
    pub fn paste(&mut self, text: &str) {
        if is_link(text) {
            self.load_link(text);
        }
    }

    // Events from other threads -------------------------------------------------------------------

    pub fn handle(&mut self, event: Event) {
        match event {
            // A load's own status line comes first; while emo is in use, only an error shows.
            Event::Update(_) if self.loading() => {}
            Event::Update(status) => {
                if status.error {
                    self.show_error(&status.text);
                } else if !self.in_use() {
                    self.show_status(&status.text, status.progress, false);
                }
            }
            Event::UpdateReady { version, exe } => {
                if !self.in_use() {
                    self.hand_off(version, &exe);
                } else if !self.loading() {
                    self.show_done(&format!("emo {version} starts next time"));
                }
            }
            Event::LinkStatus {
                request,
                text,
                progress,
            } => {
                if request == self.load_request {
                    self.show_status(&text, progress, true);
                }
            }
            Event::LinkDone { request, result } => {
                if request != self.load_request {
                    return;
                }
                match result {
                    Ok((bytes, song)) => {
                        let names = Names {
                            subtitle: if song.note.is_empty() {
                                song.artist.clone()
                            } else {
                                song.note
                            },
                            title: song.title,
                            artist: song.artist,
                        };
                        self.show_status("reading the song…", None, false);
                        let notify = self.notify.clone();
                        std::thread::spawn(move || {
                            read_song(&notify, request, names, Ok(bytes), None);
                        });
                    }
                    Err(error) if error == link::CANCELLED => {}
                    Err(error) => self.show_no_song(&error),
                }
            }
            Event::Decoded { request, result, names } => {
                if request != self.load_request {
                    return;
                }
                match result {
                    Ok(loaded) => self.loaded(loaded, names),
                    Err(error) => self.show_no_song(&error),
                }
            }
            Event::Cover { request, cover } => {
                if let Some(song) = self.song.as_mut().filter(|s| s.request == request) {
                    song.cover = cover.or(song.cover.take());
                } else if request == self.load_request {
                    self.early_cover = cover.map(|cover| (request, cover));
                }
            }
            Event::Beats { request, beats } => {
                if let Some(song) = self.song.as_mut().filter(|s| s.request == request) {
                    song.beats = Some(beats);
                }
            }
            Event::ExportProgress(progress) => self.show_status("rendering…", Some(progress), false),
            Event::ExportSaving => self.show_status("saving…", None, false),
            Event::ExportDone(result) => {
                self.exporting = false;
                match result {
                    Ok(name) => self.show_done(&format!("saved {name}")),
                    Err(error) => self.show_error(&format!("couldn't export: {error}")),
                }
            }
            Event::Live(event) => self.live_event(event),
            Event::LiveCover { title, artist, cover } => {
                if self.live_cover_for == (title, artist) {
                    self.live_cover = cover;
                }
            }
        }
    }

    /// A song is in: it plays at once (the owner's call, 2026-12-14).
    fn loaded(&mut self, loaded: Loaded, names: Names) {
        self.player.load(loaded.song);
        if self.tab == Tab::Song {
            self.fresh = 0.0;
            let loads = self.status.as_ref().filter(|_| self.song.is_none());
            self.last_ring = loads.map(|status| self.bar(status));
        }
        let early = self.early_cover.take().filter(|early| early.0 == self.load_request);
        self.song = Some(Track {
            names,
            wave: loaded.wave,
            cover: early.map(|early| early.1).or(loaded.cover),
            beats: None,
            request: self.load_request,
        });
        self.seeking = None;
        self.status = None;
        self.win.set_placeholder("paste a link");
        self.player.play();
    }

    // Transport -----------------------------------------------------------------------------------

    pub fn toggle_play(&mut self) {
        if self.player.playing() {
            self.player.pause();
        } else {
            self.player.play();
        }
    }

    /// The position as the seek slider shows it, 0 to 1.
    pub fn seek_fraction(&self) -> f64 {
        if let Some(fraction) = self.seeking {
            return fraction;
        }
        let duration = self.player.duration();
        if duration > 0.0 {
            self.player.position() / duration
        } else {
            0.0
        }
    }

    /// The position and the length as heard: song seconds divided by the speed.
    pub fn times(&self) -> (String, String) {
        let duration = self.player.duration();
        let position = self.seeking.map_or(self.player.position(), |f| f * duration);
        let speed = self.player.speed();
        (clock(position / speed), clock(duration / speed))
    }

    // Sliders -------------------------------------------------------------------------------------

    pub fn speed_fraction(&self) -> f64 {
        (self.speed - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)
    }

    /// Where 1× is on the speed slider.
    pub fn normal_speed(&self) -> f64 {
        (1.0 - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)
    }

    pub fn live_speed_fraction(&self) -> f64 {
        (self.live_speed - SPEED_MIN) / (LIVE_SPEED_MAX - SPEED_MIN)
    }

    /// A slider's value as a share of its range.
    pub fn slider_fraction(&self, id: Id) -> f64 {
        match id {
            Id::Volume => self.volume,
            Id::LiveVolume => self.live_volume,
            Id::Seek => self.seek_fraction(),
            Id::Speed => self.speed_fraction(),
            Id::Reverb => self.reverb,
            Id::LiveSpeed => self.live_speed_fraction(),
            Id::LiveReverb => self.live_reverb,
            Id::Bass => self.bass,
            Id::LiveBass => self.live_bass,
            _ => 0.0,
        }
    }

    /// A slider's step as a share of its range: 0.01 of the value, as the page's inputs had.
    fn slider_step(&self, id: Id) -> f64 {
        match id {
            Id::Speed => 0.01 / (SPEED_MAX - SPEED_MIN),
            Id::LiveSpeed => 0.01 / (LIVE_SPEED_MAX - SPEED_MIN),
            Id::Seek => 0.0,
            _ => 0.01,
        }
    }

    /// Keeps a volume for the next launch. The end-to-end test's own volumes aren't the user's.
    fn remember(&self, file: &str, level: f64) {
        self.save(file, &level.to_string());
    }

    fn save(&self, file: &str, text: &str) {
        if !super::log::on() {
            let _ = std::fs::write(self.app_data.join(file), text);
        }
    }

    /// The spotify tab's volume for when the tab next opens, as loud as it is now. The volume is
    /// heard as its square.
    fn next_live_volume(&self) -> f64 {
        (self.live_volume * self.live_kept.sqrt()).min(1.0)
    }

    /// Sets a slider to `fraction` of its range. `done`: the pointer was let go or a key pressed,
    /// which commits a seek.
    pub fn set_slider(&mut self, id: Id, fraction: f64, done: bool) {
        let step = self.slider_step(id);
        let mut f = fraction.clamp(0.0, 1.0);
        if step > 0.0 {
            f = ((f / step).round() * step).clamp(0.0, 1.0);
        }
        match id {
            Id::Volume => {
                self.volume = round2(f);
                self.player.set_volume(self.volume);
                if done {
                    self.remember(VOLUME_FILE, self.volume);
                }
            }
            Id::LiveVolume => {
                self.live_volume = round2(f);
                self.player.set_live_volume(self.live_volume);
                if self.live_ring.is_some() && !self.slider_read && !self.spotify_slider.by_ear {
                    self.spotify_slider.by_ear = true;
                    self.save(SPOTIFY_SLIDER_FILE, &self.spotify_slider.text());
                    self.live.send(Order::ByEar);
                }
                if done {
                    self.remember(LIVE_VOLUME_FILE, self.next_live_volume());
                }
            }
            Id::Seek => {
                if done {
                    self.seeking = None;
                    self.player.seek(f * self.player.duration());
                } else {
                    self.seeking = Some(f);
                }
            }
            Id::Speed => {
                self.speed = round2(SPEED_MIN + f * (SPEED_MAX - SPEED_MIN));
                self.player.set_speed(self.speed);
            }
            Id::Reverb => {
                self.reverb = round2(f);
                self.apply_effects();
            }
            Id::LiveSpeed => {
                self.live_speed = round2(SPEED_MIN + f * (LIVE_SPEED_MAX - SPEED_MIN));
                self.player.live_speed(self.live_speed);
            }
            Id::LiveReverb => {
                self.live_reverb = round2(f);
                self.apply_effects();
            }
            Id::Bass => {
                self.bass = round2(f);
                self.apply_effects();
            }
            Id::LiveBass => {
                self.live_bass = round2(f);
                self.apply_effects();
            }
            _ => {}
        }
    }

    /// Double-click: back to the slider's starting value.
    pub fn reset_slider(&mut self, id: Id) {
        let fraction = match id {
            Id::Volume | Id::LiveVolume => 1.0,
            Id::Speed => self.normal_speed(),
            Id::LiveSpeed => 1.0,
            Id::Reverb | Id::LiveReverb | Id::Bass | Id::LiveBass => 0.0,
            _ => return,
        };
        self.set_slider(id, fraction, true);
    }

    /// Arrow keys, Page Up and Down, Home and End on a focused slider.
    pub fn step_slider(&mut self, id: Id, key: SliderKey) {
        let step = match self.slider_step(id) {
            0.0 => KEY_STEP,
            s => s,
        };
        let now = self.slider_fraction(id);
        let next = match key {
            SliderKey::Up => now + step,
            SliderKey::Down => now - step,
            SliderKey::PageUp => now + PAGE_STEP,
            SliderKey::PageDown => now - PAGE_STEP,
            SliderKey::Home => 0.0,
            SliderKey::End => 1.0,
        };
        self.set_slider(id, next, true);
    }

    /// The reverb and the bass boost are shared: the open tab's sliders set them.
    fn apply_effects(&mut self) {
        let (reverb, bass) = match self.tab {
            Tab::Song => (self.reverb, self.bass),
            Tab::Spotify => (self.live_reverb, self.live_bass),
        };
        self.player.set_reverb(reverb);
        self.player.set_bass(bass);
    }

    // Export --------------------------------------------------------------------------------------

    /// The title tag: "Song (slowed + reverb + bass boosted)", "Song (sped up)", or just "Song".
    fn export_title(&self) -> String {
        let title = self.song.as_ref().map_or("", |s| s.names.title.as_str());
        let speed_word = if self.speed < 1.0 {
            "slowed"
        } else if self.speed > 1.0 {
            "sped up"
        } else {
            ""
        };
        let words: Vec<&str> = [
            speed_word,
            if self.reverb > 0.0 { "reverb" } else { "" },
            if self.bass > 0.0 { "bass boosted" } else { "" },
        ]
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect();
        if words.is_empty() {
            title.to_string()
        } else {
            format!("{title} ({})", words.join(" + "))
        }
    }

    /// The suggested file name for an export, "emo_Song", or `None` when there's nothing to export now.
    pub fn export_file_name(&self) -> Option<String> {
        let title = self.song.as_ref().map_or("", |s| s.names.title.as_str());
        let name = if title.trim().is_empty() {
            "emo".to_string()
        } else {
            format!("emo_{title}")
        };
        (!self.exporting && self.player.song().is_some()).then(|| export::file_name(&name))
    }

    /// Renders and saves the song to `path`, chosen in the save dialog.
    pub fn export_to(&mut self, path: PathBuf) {
        let Some(song) = self.player.song().cloned() else {
            return;
        };
        if self.exporting {
            return;
        }
        let name = self.export_title();
        self.exporting = true;
        self.show_status("rendering…", Some(0.0), false);
        let effects = Effects {
            speed: self.speed,
            reverb: self.reverb,
            bass: self.bass,
        };
        let (rate, format) = (self.player.rate(), self.format);
        let artist = self.song.as_ref().map(|s| s.names.artist.clone()).unwrap_or_default();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let rendered = render(&song, &effects, rate, &|p| notify.send(Event::ExportProgress(p)));
            notify.send(Event::ExportSaving);
            let saved = export::save(&path, format, &rendered, &name, &artist).map(|()| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            notify.send(Event::ExportDone(saved));
        });
    }

    pub fn choose_format(&mut self, format: Format) {
        self.format = format;
        self.format_open = false;
    }

    // Spotify tab ---------------------------------------------------------------------------------

    fn live_event(&mut self, event: live::Event) {
        super::log::live(&event);
        match event {
            // The ring carries the jump to the sound itself; joins are only logged.
            live::Event::Jump(_) | live::Event::Joined { .. } => {}
            live::Event::Slider { place, kept } => {
                self.slider_read = true;
                self.live_kept *= kept;
                self.spotify_slider = Known {
                    place: Some(place),
                    by_ear: false,
                };
                // The volume first: emo ending in between then leaves it too quiet, never too loud.
                self.remember(LIVE_VOLUME_FILE, self.next_live_volume());
                self.save(SPOTIFY_SLIDER_FILE, &self.spotify_slider.text());
            }
            live::Event::Error { text } => self.live_error = Some(text),
            live::Event::Waiting => {
                self.live_error = None;
                self.live_view = LiveView::Waiting;
            }
            live::Event::Song { title, artist, playing } => {
                self.live_error = None;
                self.player.live_paused(!playing);
                self.read_live_cover(&title, &artist);
                self.live_view = LiveView::Song { title, artist, playing };
            }
        }
    }

    /// The spotify tab's play button, or Space there: plays or pauses Spotify as the user; emo's own
    /// sound pauses at once.
    pub fn press_live(&mut self) {
        let LiveView::Song { playing, .. } = self.live_view else {
            return;
        };
        if playing {
            self.player.live_paused(true);
        }
        self.live.send(Order::Press(!playing));
    }

    /// Brings the "behind" line up to date.
    pub fn tick_live(&mut self) {
        self.behind = self.live_ring.as_ref().map_or(0.0, |r| r.behind());
    }

    pub fn lead_fraction(&self) -> f64 {
        (self.behind / LIVE_LEAD_MAX).min(1.0)
    }
}

/// Decodes a song and what the window shows of it, on the thread it's called on; then finds its
/// beats, which the song doesn't wait for.
fn read_song(notify: &Notifier, request: u64, names: Names, file: Result<Vec<u8>, String>, extension: Option<&str>) {
    let result = file
        .and_then(|bytes| decode(bytes, extension))
        .map(|(song, cover)| Loaded {
            wave: waveform(&song, WAVE_PARTS),
            song: Arc::new(song),
            cover: cover.and_then(|file| Cover::read(&file)).map(Arc::new),
        });
    let song = result.as_ref().ok().map(|loaded| loaded.song.clone());
    notify.send(Event::Decoded { request, result, names });
    if let Some(song) = song {
        let beats = beats::of_song(&song);
        notify.send(Event::Beats { request, beats });
    }
}

/// How lit each element is, 0 to 1: it lights up under the pointer and goes out after it.
#[derive(Default)]
pub struct Lights(Vec<(Id, f32)>);

impl Lights {
    pub fn of(&self, id: Id) -> f32 {
        self.0.iter().find(|l| l.0 == id).map_or(0.0, |l| l.1)
    }

    fn step(&mut self, on: Option<Id>, dt: f32) {
        if let Some(id) = on.filter(|id| self.0.iter().all(|l| l.0 != *id)) {
            self.0.push((id, 0.0));
        }
        for (id, lit) in &mut self.0 {
            let by = if on == Some(*id) { dt / LIGHT } else { -dt / LIGHT };
            *lit = (*lit + by).clamp(0.0, 1.0);
        }
        self.0.retain(|l| l.1 > 0.0 || on == Some(l.0));
    }

    /// Whether any is still on its way.
    fn moving(&self, on: Option<Id>) -> bool {
        on.is_some_and(|id| self.of(id) < 1.0) || self.0.iter().any(|l| on != Some(l.0))
    }
}

/// What the speaker shows at a volume: a cross, the speaker alone, one wave or two.
fn speaker_level(volume: f64) -> f32 {
    if volume == 0.0 {
        0.0
    } else {
        1.0 + (volume * 3.0).floor().min(2.0) as f32
    }
}

/// A bar's fill, which grows to each new value over a moment.
struct Growth {
    from: f32,
    to: f32,
    /// How far from one to the other, 0 to 1.
    part: f32,
}

impl Default for Growth {
    fn default() -> Growth {
        Growth {
            from: 0.0,
            to: 0.0,
            part: 1.0,
        }
    }
}

impl Growth {
    /// `on`: the bar already shows; a new one starts at its value.
    fn grow(&mut self, to: f32, on: bool) {
        if on && to != self.to {
            *self = Growth {
                from: self.value(),
                to,
                part: 0.0,
            };
        } else if !on {
            *self = Growth {
                from: to,
                to,
                part: 1.0,
            };
        }
    }

    fn step(&mut self, dt: f32) {
        self.part = (self.part + dt / BAR_GROWTH).min(1.0);
    }

    fn value(&self) -> f32 {
        self.from + (self.to - self.from) * super::view::bezier(self.part, (0.25, 0.1), (0.25, 1.0))
    }

    fn moving(&self) -> bool {
        self.part < 1.0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SliderKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

/// Rounds to hundredths, as the page's 0.01 step did.
fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// "m:ss", or "h:mm:ss" from an hour on.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).floor() as u64;
    let (h, m, ss) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{ss:02}")
    } else {
        format!("{m}:{ss:02}")
    }
}

/// Adds https:// to a link pasted without it ("youtu.be/…").
pub fn as_link(text: &str) -> String {
    let link = text.trim();
    if starts_with_domain(link) {
        format!("https://{link}")
    } else {
        link.to_string()
    }
}

/// "name.name/…": a domain then a slash, with no scheme.
fn starts_with_domain(text: &str) -> bool {
    let Some(slash) = text.find('/') else { return false };
    let host = &text[..slash];
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|p| word(p))
}

/// One link and nothing else: "https://…", "http://…" or "domain.tld/…", with no spaces inside.
pub fn is_link(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return false;
    }
    let rest = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://"));
    match rest {
        Some(rest) => !rest.is_empty(),
        None => starts_with_domain(t) && t.len() > t.find('/').unwrap() + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lights_up_under_the_pointer_and_goes_out_again() {
        let mut lights = Lights::default();
        assert!(!lights.moving(None) && lights.moving(Some(Id::Play)));
        lights.step(Some(Id::Play), LIGHT / 2.0);
        assert!((lights.of(Id::Play) - 0.5).abs() < 1e-6 && lights.moving(Some(Id::Play)));
        lights.step(Some(Id::Play), LIGHT);
        assert!(lights.of(Id::Play) == 1.0 && !lights.moving(Some(Id::Play)));
        // On to the next one: both move, then only that one is lit.
        lights.step(Some(Id::Open), LIGHT / 2.0);
        assert!(lights.of(Id::Play) > 0.0 && lights.of(Id::Open) > 0.0);
        lights.step(Some(Id::Open), LIGHT);
        assert!(lights.of(Id::Play) == 0.0 && !lights.moving(Some(Id::Open)));
        lights.step(None, f32::INFINITY);
        assert!(!lights.moving(None));
    }

    #[test]
    fn a_bar_grows_to_each_value() {
        let near = |bar: &Growth, value: f32| (bar.value() - value).abs() < 1e-3;
        let mut bar = Growth::default();
        bar.grow(0.4, false);
        assert!(near(&bar, 0.4) && !bar.moving());
        bar.grow(0.8, true);
        assert!(near(&bar, 0.4) && bar.moving());
        bar.step(BAR_GROWTH / 2.0);
        assert!(bar.value() > 0.4 && bar.value() < 0.8);
        bar.step(BAR_GROWTH);
        assert!(near(&bar, 0.8) && !bar.moving());
    }

    #[test]
    fn writes_times_as_the_page_did() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(65.9), "1:05");
        assert_eq!(clock(3725.0), "1:02:05");
    }

    #[test]
    fn finds_links() {
        assert_eq!(as_link("youtu.be/abc"), "https://youtu.be/abc");
        assert_eq!(as_link(" https://x.com/a "), "https://x.com/a");
        assert_eq!(as_link("hello"), "hello");
        assert!(is_link("https://www.youtube.com/watch?v=1"));
        assert!(is_link("  youtu.be/abc  "));
        assert!(!is_link("youtu.be/"));
        assert!(!is_link("two words"));
        assert!(!is_link("https://"));
        assert!(!is_link("not a link"));
        assert!(!is_link("file.txt"));
    }
}
