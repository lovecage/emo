//! What the window shows and what its controls do (docs/window.md): the two tabs, loading a file or
//! a link, the transport, the sliders, export, and the spotify tab. Long work runs on other threads
//! and reports back as `Event`s.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use super::window::{Notifier, Win};
use crate::export::{self, Format};
use crate::link::{self, Fetches};
use crate::live::{self, Live, LIVE_LEAD_MAX};
use crate::sound::decode::decode;
use crate::sound::live::Ring;
use crate::sound::player::Player;
use crate::sound::render::{render, Effects};
use crate::sound::{Song, SPEED_MAX, SPEED_MIN};
use crate::update;

use super::view::Id;

/// Where the song tab's volume is remembered between launches, in emo's app-data folder.
const VOLUME_FILE: &str = "volume";
/// The spotify tab's speed stops at 1×: emo can't play Spotify's sound before Spotify does.
const LIVE_SPEED_MAX: f64 = 1.0;
/// The drop zone's hover fade and the progress bar's growth, in seconds, as the page's CSS had them.
const DROP_FADE: f32 = 0.15;
const BAR_GROWTH: f32 = 0.2;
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
        result: Result<Song, String>,
        names: Names,
    },
    ExportProgress(f64),
    ExportSaving,
    ExportDone(Result<String, String>),
    Live(live::Event),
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
    pub progress: Option<f64>,
    pub kind: StatusKind,
    pub cancel: bool,
}

impl Status {
    pub fn bar(&self) -> Option<Bar> {
        match self.kind {
            StatusKind::Busy => Some(Bar::Busy),
            StatusKind::Progress => Some(Bar::Fill(self.progress.unwrap_or(0.0) as f32)),
            StatusKind::Error | StatusKind::Done => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bar {
    Fill(f32),
    Busy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LiveView {
    /// Spotify isn't playing anything emo can see.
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
    Start(PathBuf, Arc<Ring>, live::Events),
    Stop,
    Press(bool),
}

impl LiveControl {
    fn new() -> LiveControl {
        let (orders, received) = std::sync::mpsc::channel::<Order>();
        let thread = std::thread::spawn(move || {
            let live = Live::default();
            for order in received {
                match order {
                    Order::Start(app_data, ring, events) => live.start(&app_data, ring, events),
                    Order::Stop => live.stop(),
                    Order::Press(play) => live.press(play),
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
    pub song: Option<Names>,
    /// Counts loads, so a cancelled or replaced one is ignored when it finishes.
    load_request: u64,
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
    /// Seconds of song emo is behind Spotify.
    pub behind: f64,
    live_ring: Option<Arc<Ring>>,
    pub hover: Option<Id>,
    /// The element the pointer went down on.
    pub pressed: Option<Id>,
    pub focus: Option<Id>,
    /// The focus came from the keyboard, so its ring shows.
    pub focus_visible: bool,
    /// A file or a link is being dragged over the window.
    pub dragging_over: bool,
    pub started: Instant,
    /// The drop zone's highlight, 0 to 1, and the status bar's fill.
    pub drop_lit: Transition,
    pub bar_fill: Transition,
}

impl App {
    pub fn new(app_data: PathBuf, notify: Notifier, win: Win) -> App {
        let mut player = Player::start();
        let volume = std::fs::read_to_string(app_data.join(VOLUME_FILE))
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| (0.0..=1.0).contains(v))
            .unwrap_or(1.0);
        player.set_volume(volume);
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
            behind: 0.0,
            live_ring: None,
            hover: None,
            pressed: None,
            focus: None,
            focus_visible: false,
            dragging_over: false,
            started: Instant::now(),
            drop_lit: Transition::new(0.0, DROP_FADE),
            bar_fill: Transition::new(0.0, BAR_GROWTH),
        }
    }

    /// Points the transitions at what the state shows now; called before each frame.
    pub fn update_transitions(&mut self) {
        let lit = self.hover == Some(Id::Drop) || self.dragging_over;
        self.drop_lit.set(if lit { 1.0 } else { 0.0 });
        if let Some(Status {
            kind: StatusKind::Progress,
            progress: Some(p),
            ..
        }) = &self.status
        {
            self.bar_fill.set(*p as f32);
        }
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

    fn show_status(&mut self, text: &str, progress: Option<f64>, cancel: bool) {
        self.status = Some(Status {
            text: text.into(),
            progress,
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
            progress: None,
            kind: StatusKind::Error,
            cancel: false,
        });
    }

    fn show_done(&mut self, text: &str) {
        self.status = Some(Status {
            text: text.into(),
            progress: None,
            kind: StatusKind::Done,
            cancel: false,
        });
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
            let ring = Arc::new(Ring::new(self.player.rate()));
            self.player.live_start(ring.clone(), self.live_speed);
            let notify = self.notify.clone();
            self.live.send(Order::Start(
                self.app_data.clone(),
                ring.clone(),
                Box::new(move |event| notify.send(Event::Live(event))),
            ));
            self.live_ring = Some(ring);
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
            let result = std::fs::read(&path)
                .map_err(|_| crate::sound::decode::UNREADABLE.to_string())
                .and_then(|bytes| decode(bytes, extension.as_deref()));
            notify.send(Event::Decoded { request, result, names });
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
            notify.send(Event::LinkDone { request, result });
        });
    }

    /// The cancel button: the link being fetched is dropped.
    pub fn cancel(&mut self) {
        self.load_request += 1;
        self.fetches.cancel();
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
                            let result = decode(bytes, None);
                            notify.send(Event::Decoded { request, result, names });
                        });
                    }
                    Err(error) if error == link::CANCELLED => {}
                    Err(error) => self.show_error(&error),
                }
            }
            Event::Decoded { request, result, names } => {
                if request != self.load_request {
                    return;
                }
                match result {
                    Ok(song) => self.loaded(Arc::new(song), names),
                    Err(error) => self.show_error(&error),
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
        }
    }

    /// A song is in: it plays at once (the owner's call, 2026-12-14).
    fn loaded(&mut self, song: Arc<Song>, names: Names) {
        self.player.load(song);
        self.song = Some(names);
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

    /// The times as heard: song seconds divided by the speed.
    pub fn time_text(&self) -> String {
        let duration = self.player.duration();
        let position = self.seeking.map_or(self.player.position(), |f| f * duration);
        let speed = self.player.speed();
        format!("{} / {}", clock(position / speed), clock(duration / speed))
    }

    // Sliders -------------------------------------------------------------------------------------

    pub fn speed_fraction(&self) -> f64 {
        (self.speed - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)
    }

    pub fn live_speed_fraction(&self) -> f64 {
        (self.live_speed - SPEED_MIN) / (LIVE_SPEED_MAX - SPEED_MIN)
    }

    /// A slider's value as a share of its range.
    pub fn slider_fraction(&self, id: Id) -> f64 {
        match id {
            Id::Volume => self.volume,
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
                    let _ = std::fs::write(self.app_data.join(VOLUME_FILE), self.volume.to_string());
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
            Id::Volume => 1.0,
            Id::Speed => (1.0 - SPEED_MIN) / (SPEED_MAX - SPEED_MIN),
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
        let title = self.song.as_ref().map_or("", |s| s.title.as_str());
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
        let title = self.song.as_ref().map_or("", |s| s.title.as_str());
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
        let artist = self.song.as_ref().map(|s| s.artist.clone()).unwrap_or_default();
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
            live::Event::Error { text } => self.live_error = Some(text),
            live::Event::Waiting => {
                self.live_error = None;
                self.live_view = LiveView::Waiting;
            }
            live::Event::Song { title, artist, playing } => {
                self.live_error = None;
                self.player.live_paused(!playing);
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

    /// Whether the window needs drawing again soon: a moving bar or a playing song.
    pub fn animating(&self) -> bool {
        self.moving() || (self.tab == Tab::Song && self.player.playing())
    }

    /// Whether something changes every frame: a transition, the busy bar, a dragged seek bar. A
    /// playing song alone changes only its thumb and its time (`transport`).
    pub fn moving(&self) -> bool {
        self.drop_lit.moving()
            || self.bar_fill.moving()
            || self.status.as_ref().is_some_and(|s| s.kind == StatusKind::Busy)
            || self.seeking.is_some()
    }

    /// What a playing song changes on screen: its time, and its thumb's place in `steps` per track.
    pub fn transport(&self, steps: f64) -> (String, i64) {
        (self.time_text(), (self.seek_fraction() * steps).round() as i64)
    }
}

/// A value easing to its target over a CSS transition's time, with CSS's `ease` curve.
pub struct Transition {
    from: f32,
    to: f32,
    started: Instant,
    seconds: f32,
}

impl Transition {
    fn new(value: f32, seconds: f32) -> Transition {
        Transition {
            from: value,
            to: value,
            started: Instant::now(),
            seconds,
        }
    }

    fn set(&mut self, target: f32) {
        if target != self.to {
            self.from = self.value();
            self.to = target;
            self.started = Instant::now();
        }
    }

    pub fn value(&self) -> f32 {
        let t = (self.started.elapsed().as_secs_f32() / self.seconds).min(1.0);
        self.from + (self.to - self.from) * super::view::bezier(t, (0.25, 0.1), (0.25, 1.0))
    }

    fn moving(&self) -> bool {
        self.from != self.to && self.started.elapsed().as_secs_f32() < self.seconds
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
