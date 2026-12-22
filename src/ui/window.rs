//! The Win32 window (docs/window.md): its messages, when it draws, the mouse and keyboard, the link
//! box (a Windows edit control), scrolling, tooltips, the title bar's colours and display scaling.
//! The state lives in a thread-local `Shell`; a message that arrives while it's in use (one sent back
//! by a call made while handling another) gets Windows' default handling.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, GetDC, InvalidateRect, ReleaseDC,
    ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor, TextOutW, UpdateWindow, ANTIALIASED_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FW_NORMAL, HBRUSH, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop, CF_UNICODETEXT};
use windows::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowThemeAttribute, EM_SETMARGINS, EM_SETSEL, ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES,
    INITCOMMONCONTROLSEX, NMHDR, NMTTDISPINFOW, TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_NEWTOOLRECTW, TTM_POP,
    TTM_SETMAXTIPWIDTH, TTN_GETDISPINFOW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSELEAVE, WTA_NONCLIENT,
    WTA_OPTIONS, WTNCA_NODRAWCAPTION, WTNCA_NODRAWICON,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::app::{App, Event, SliderKey, Tab};
use super::colors::Colors;
use super::covered::covered;
use super::gpu::{Gpu, Place};
use super::paint::{Painter, Rect, Style};
use super::ticker::{self, Ticker, WM_FRAME};
use super::view::{self, Frame, Id, Now};
use super::{access, dialogs, drop};
use crate::cover::Palette;
use crate::update::Handoff;

/// The window's first size and its smallest.
const WIDTH: f32 = 460.0;
const HEIGHT: f32 = 660.0;
const MIN_WIDTH: f32 = 380.0;
const MIN_HEIGHT: f32 = 520.0;
/// How far one notch of the mouse wheel scrolls.
const WHEEL_STEP: f32 = 100.0;
/// The longest step from one frame to the next, in seconds: after a hitch, things go on from where
/// they were.
const STEP_MAX: f32 = 0.1;
/// The window's colours turn to a new cover's in this many seconds.
const FADE: f32 = 0.6;
/// How often a drawing window checks whether others cover it, and a covered one whether it's still
/// covered: while a sound plays, and else.
const LOOK_EVERY: Duration = Duration::from_millis(400);
const LOOK_AGAIN: Duration = Duration::from_millis(400);
const LOOK_IDLE: Duration = Duration::from_secs(4);
/// How often a window that shows no animations checks a playing song's time.
const STILL_EVERY: Duration = Duration::from_millis(250);
/// The moment of a busy bar's sweep such a window shows, in seconds.
const STILL_TIME: f32 = 0.7;
/// How long a done line stays.
const DONE_FOR: Duration = Duration::from_secs(6);
/// The timers, by their places in `Shell::timers`: the next blink while nothing else moves, the look
/// whether the window is still covered, a still window's check, the end of a done line.
const BLINK_TIMER: usize = 1;
const LOOK_TIMER: usize = 2;
const STILL_TIMER: usize = 3;
const DONE_TIMER: usize = 4;
/// The graphics device was lost this often in this time: Windows' own software one takes over. After
/// twice as many, drawing waits until the time has passed.
const LOSSES: usize = 3;
const LOSSES_IN: Duration = Duration::from_secs(60);
/// Another thread has news: `Event`s wait in the channel, or something was dragged.
pub const WM_NEWS: u32 = WM_APP + 1;
/// The link box asks for its Enter or Tab to be handled.
const WM_LINK_KEY: u32 = WM_APP + 2;
/// With `EMO_E2E` set: blocks the window's thread for `wparam` milliseconds, as a held title-bar
/// button does, so the test can check that the sound plays on (`hold`).
pub const WM_E2E_HOLD: u32 = WM_APP + 9;
/// With `EMO_E2E` set: the pointer Spotify's slider is followed by, at `lparam` on the screen and with
/// its button held if `wparam` isn't 0, so the test (`drag`) takes nobody's mouse.
pub const WM_E2E_POINTER: u32 = WM_APP + 10;
/// Left of the window, wherever the link box would be.
const OUTSIDE: f32 = -10_000.0;
/// The link box's subclass id.
const LINK_SUBCLASS: usize = 1;

/// Sends `Event`s to the window from any thread.
#[derive(Clone)]
pub struct Notifier {
    sender: Sender<Event>,
    hwnd: isize,
}

impl Notifier {
    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_NEWS, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// The window's handles, for the app to change the link box and hand the window over.
#[derive(Clone, Copy)]
pub struct Win {
    pub hwnd: HWND,
    pub edit: HWND,
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
    /// The link box's placeholder, drawn by its subclass.
    static PLACEHOLDER: RefCell<&'static str> = const { RefCell::new("paste a youtube, soundcloud or spotify link") };
    /// Things dropped on the window, waiting to be opened.
    pub static DROPPED: RefCell<Vec<drop::Dropped>> = const { RefCell::new(Vec::new()) };
    /// A paint skipped while the shell was in use.
    static SKIPPED_PAINT: RefCell<bool> = const { RefCell::new(false) };
    /// A drag over the window started or ended.
    static DRAGGING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The drop target: something is dragged over the window, or no longer.
pub fn set_dragging(over: bool) {
    DRAGGING.with(|d| d.set(Some(over)));
}

impl Win {
    pub fn link_text(&self) -> String {
        unsafe {
            let length = GetWindowTextLengthW(self.edit);
            let mut buffer = vec![0u16; length as usize + 1];
            let read = GetWindowTextW(self.edit, &mut buffer);
            String::from_utf16_lossy(&buffer[..read as usize])
        }
    }

    /// The words that show in the link box, and whether they are its placeholder.
    pub fn link_words(&self) -> (String, bool) {
        let text = self.link_text();
        if text.is_empty() {
            (PLACEHOLDER.with(|p| *p.borrow()).to_string(), true)
        } else {
            (text, false)
        }
    }

    pub fn set_link_text(&self, text: &str) {
        let wide = wide(text);
        unsafe {
            let _ = SetWindowTextW(self.edit, PCWSTR(wide.as_ptr()));
        }
    }

    pub fn set_placeholder(&self, text: &'static str) {
        PLACEHOLDER.with(|p| *p.borrow_mut() = text);
        access::name_link(self.edit, text);
        unsafe {
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
    }

    pub fn show_link(&self, show: bool) {
        unsafe {
            let _ = ShowWindow(self.edit, if show { SW_SHOW } else { SW_HIDE });
        }
    }

    /// Where the window sits, for the new emo to take its place (`update::Handoff`).
    pub fn placement(&self) -> Handoff {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GetWindowPlacement(self.hwnd, &mut placement);
        }
        let r = placement.rcNormalPosition;
        Handoff {
            window: self.hwnd.0 as isize,
            rect: [r.left, r.top, r.right, r.bottom],
            maximized: placement.showCmd == SW_SHOWMAXIMIZED.0 as u32,
        }
    }
}

/// Work that needs the shell let go first: Windows' dialogs run a message loop of their own.
enum Pending {
    OpenFile,
    Export,
}

/// The window's colours on their way from one cover's to the next.
struct Fade {
    from: Palette,
    to: Palette,
    /// How far, 0 to 1.
    part: f32,
}

impl Fade {
    fn now(&self) -> Palette {
        let t = self.part;
        self.from.towards(self.to, t * t * (3.0 - 2.0 * t))
    }

    /// Moves towards `to` for `dt` seconds. Returns whether the colours changed.
    fn step(&mut self, to: Palette, dt: f32) -> bool {
        if to != self.to {
            *self = Fade {
                from: self.now(),
                to,
                part: 0.0,
            };
        }
        let moved = self.part < 1.0;
        self.part = (self.part + dt / FADE).min(1.0);
        moved
    }
}

pub struct Shell {
    pub app: App,
    pub win: Win,
    painter: Painter,
    gpu: Option<Gpu>,
    /// The device can't be relied on: Windows' software one draws.
    software: bool,
    losses: Vec<Instant>,
    colors: Colors,
    fade: Fade,
    pub frame: Frame,
    /// The controls have to be drawn again.
    dirty: bool,
    ticker: Ticker,
    /// When the last frame was, while the ticker is on.
    ticking: Option<Instant>,
    /// Windows' setting for no animations is on.
    no_animations: bool,
    /// The session is locked or on another screen; the display is off.
    away: bool,
    display_off: bool,
    /// The graphics driver has given back what it kept ready, as nobody sees the window.
    resting: bool,
    /// Other windows cover this one, as of `looked`.
    covered: bool,
    looked: Instant,
    /// The timers that are set, and to what.
    timers: [Option<Duration>; 5],
    news: Receiver<Event>,
    pub dpi: u32,
    pub scroll: f32,
    /// Where the link box's edit control is, in pixels.
    link_at: RECT,
    /// The slider being dragged.
    dragging: Option<Id>,
    tracking_leave: bool,
    edit_font: HFONT,
    edit_brush: HBRUSH,
    tooltip: HWND,
    tip_for: Option<usize>,
    pending: Option<Pending>,
    /// The focus to give back when the window is activated again.
    restore_focus: Option<HWND>,
    /// What a playing song showed when last drawn.
    last_transport: Option<(String, i64, bool)>,
    /// When the "behind" line was last brought up to date.
    ticked_live: Instant,
}

impl Shell {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// The client area in pixels.
    fn pixels(&self) -> (u32, u32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.win.hwnd, &mut rect);
        }
        (rect.right as u32, rect.bottom as u32)
    }

    /// The client area in DIPs.
    fn view(&self) -> (f32, f32) {
        let (w, h) = self.pixels();
        (w as f32 / self.scale(), h as f32 / self.scale())
    }

    /// Lays the controls out afresh; they're drawn with the next frame.
    fn relayout(&mut self) {
        self.app.link_focused = unsafe { GetFocus() } == self.win.edit;
        let (w, h) = self.view();
        self.frame = view::build(&self.app, &self.painter, &self.colors, w, h);
        self.scroll = self.scroll.clamp(0.0, (self.frame.height - h).max(0.0));
        self.dirty = true;
        self.place_link();
    }

    /// Puts the edit control inside the link box.
    fn place_link(&mut self) {
        let Some(link) = self.frame.get(Id::Link) else { return };
        let inner = view::link_text(link.rect.offset(-self.scroll));
        let s = self.scale();
        // It can't slide or fade with its page, so it waits outside the window until the page stands.
        let inner = if self.app.link_moves() {
            Rect::new(OUTSIDE, inner.y, inner.w, inner.h)
        } else {
            inner
        };
        let at = RECT {
            left: (inner.x * s).round() as i32,
            top: (inner.y * s).round() as i32,
            right: (inner.right() * s).round() as i32,
            bottom: (inner.bottom() * s).round() as i32,
        };
        if at != self.link_at {
            self.link_at = at;
            unsafe {
                let _ = MoveWindow(
                    self.win.edit,
                    at.left,
                    at.top,
                    at.right - at.left,
                    at.bottom - at.top,
                    true,
                );
            }
        }
    }

    /// Something changed: draws the window, and goes on for as long as anything moves.
    pub fn redraw(&mut self) {
        self.app.stage.wake();
        if self.still() {
            self.app.stand_still();
            self.move_colors(f32::INFINITY);
        }
        self.relayout();
        unsafe {
            let _ = InvalidateRect(Some(self.win.hwnd), None, false);
        }
        self.keep_going();
    }

    // Drawing -------------------------------------------------------------------------------------

    /// Whether the window shows a still picture: Windows' animations are off, a contrast theme is
    /// on, or the processor would have to draw it all.
    fn still(&self) -> bool {
        self.no_animations || self.colors.edge.is_some() || self.gpu.as_ref().is_some_and(|gpu| gpu.software)
    }

    /// Whether anyone can see the window.
    fn seen(&self) -> bool {
        let hwnd = self.win.hwnd;
        let open = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
        open && !self.away && !self.display_off && !self.covered
    }

    /// Checks whether other windows cover this one.
    fn look(&mut self) {
        self.covered = !self.still() && covered(self.win.hwnd);
        self.looked = Instant::now();
    }

    /// Turns the ticker and the timers on or off, as what moves and who can see it ask for. With
    /// nothing to draw, none of them runs and the thread sleeps.
    fn keep_going(&mut self) {
        let (seen, still) = (self.seen(), self.still());
        let moving = self.app.moving() || self.fade.part < 1.0;
        let go = seen && moving && !still;
        if go != self.ticking.is_some() {
            self.ticking = go.then(Instant::now);
            self.ticker.turn(go);
        }
        // No frames will move the pages: the open one is just there.
        if !go && self.app.changing() {
            self.app.change(f32::INFINITY);
            self.relayout();
        }
        if seen {
            self.resting = false;
        } else if let Some(gpu) = self.gpu.as_mut().filter(|_| !self.resting) {
            gpu.rest();
            self.resting = true;
        }
        let playing = self.app.sounding();
        let blink = Duration::from_secs_f32(self.app.stage.blink_in.max(0.1));
        self.timer(BLINK_TIMER, (seen && !still && !moving).then_some(blink));
        let covered = self.covered && !self.away && !self.display_off && !unsafe { IsIconic(self.win.hwnd) }.as_bool();
        self.timer(
            LOOK_TIMER,
            covered.then_some(if playing { LOOK_AGAIN } else { LOOK_IDLE }),
        );
        self.timer(STILL_TIMER, (seen && still && playing).then_some(STILL_EVERY));
        self.timer(DONE_TIMER, (seen && self.app.done()).then_some(DONE_FOR));
    }

    /// Sets a timer, or ends it. One already set the same way goes on.
    fn timer(&mut self, id: usize, every: Option<Duration>) {
        if self.timers[id] == every {
            return;
        }
        self.timers[id] = every;
        unsafe {
            match every {
                Some(every) => {
                    SetTimer(Some(self.win.hwnd), id, every.as_millis() as u32, None);
                }
                None => {
                    let _ = KillTimer(Some(self.win.hwnd), id);
                }
            }
        }
    }

    fn timer_rang(&mut self, id: usize) {
        match id {
            BLINK_TIMER => {
                self.timer(BLINK_TIMER, None);
                self.look();
                if self.seen() {
                    self.app.stage.blink_now();
                }
                self.keep_going();
            }
            LOOK_TIMER => {
                self.look();
                if !self.covered {
                    self.redraw();
                }
            }
            STILL_TIMER => {
                if self.transport_moved() {
                    self.redraw();
                }
            }
            DONE_TIMER => {
                self.app.clear_done();
                self.redraw();
            }
            _ => {}
        }
    }

    /// One tick: moves everything on, and draws it.
    fn tick(&mut self) {
        // A tick from just before the ticker was turned off.
        let Some(last) = self.ticking else { return };
        if self.looked.elapsed() >= LOOK_EVERY {
            self.look();
            if self.covered {
                return self.keep_going();
            }
        }
        let now = Instant::now();
        let dt = (now - last).as_secs_f32().min(STEP_MAX);
        self.ticking = Some(now);
        self.app.move_stage(dt);
        let controls = [self.app.step(dt), self.move_colors(dt), self.transport_moved()];
        if controls.contains(&true) {
            self.relayout();
        }
        self.draw();
        self.keep_going();
    }

    /// Whether a playing song's time, its place on the waveform or the "behind" line has changed.
    fn transport_moved(&mut self) -> bool {
        if self.app.tab == Tab::Spotify && self.ticked_live.elapsed().as_secs_f64() >= super::app::LIVE_TICK {
            self.ticked_live = Instant::now();
            self.app.tick_live();
            return true;
        }
        let steps = self.frame.get(Id::Seek).map_or(0.0, |e| e.rect.w * self.scale());
        let now = Some(self.app.transport(steps as f64));
        let moved = now != self.last_transport;
        self.last_transport = now;
        moved
    }

    /// Brings the controls up to date for a screen reader while no frames do it.
    pub fn refresh(&mut self) {
        if self.ticking.is_none() && self.transport_moved() {
            self.relayout();
        }
    }

    /// Turns the window's colours towards the cover's. Returns whether they changed.
    fn move_colors(&mut self, dt: f32) -> bool {
        let moved = self.fade.step(self.app.palette(), dt) && self.colors.edge.is_none();
        if moved {
            self.set_colors(Colors::of(self.fade.now()));
        }
        moved
    }

    fn set_colors(&mut self, colors: Colors) {
        let old = std::mem::replace(&mut self.colors, colors);
        if colorref(old.panel) != colorref(colors.panel) || colorref(old.text) != colorref(colors.text) {
            unsafe {
                let _ = DeleteObject(self.edit_brush.into());
                self.edit_brush = CreateSolidBrush(colorref(colors.panel));
                let _ = InvalidateRect(Some(self.win.edit), None, true);
            }
        }
        if colorref(old.background) != colorref(colors.background) {
            title_bar(self.win.hwnd, &colors);
        }
    }

    /// Draws the window as it is now.
    fn draw(&mut self) {
        let size = self.pixels();
        if size.0 == 0 || size.1 == 0 || unsafe { IsIconic(self.win.hwnd) }.as_bool() {
            return;
        }
        self.losses.retain(|lost| lost.elapsed() < LOSSES_IN);
        if self.losses.len() >= 2 * LOSSES {
            return;
        }
        if self.gpu.is_none() {
            self.gpu = Gpu::new(self.win.hwnd, &self.painter, self.software).ok();
            self.dirty = true;
        }
        if self.draw_on(size).is_none() {
            // The device is gone (a new driver, a chip that hung): made again, and drawn once more.
            self.gpu = None;
            self.painter.forget();
            self.losses.push(Instant::now());
            self.software |= self.losses.len() >= LOSSES;
            unsafe {
                let _ = InvalidateRect(Some(self.win.hwnd), None, false);
            }
        }
    }

    /// Draws on the device; `None` when it's lost, or there is none.
    fn draw_on(&mut self, size: (u32, u32)) -> Option<()> {
        let view = self.view();
        let still = self.still();
        let gpu = self.gpu.as_mut()?;
        let (frame, colors, app, scroll) = (&self.frame, &self.colors, &self.app, self.scroll);
        let time = if still {
            STILL_TIME
        } else {
            app.started.elapsed().as_secs_f32()
        };
        let fitted = gpu.fit(&mut self.painter, size, self.dpi as f32).ok()?;
        let turn = view::turn(app, frame, view.0, scroll);
        gpu.show_page(app.shown(), turn.as_ref()).ok()?;
        if fitted || self.dirty {
            let now = Now {
                app,
                focus: app.focus.filter(|_| app.focus_visible),
                time,
                scroll,
                view,
            };
            gpu.controls(&mut self.painter, |painter| {
                view::paint(frame, painter, colors, &now);
            })
            .then_some(())?;
            self.dirty = false;
        }
        let place = Place {
            area: frame.stage.area.offset(-scroll),
            centre: (frame.stage.centre.0, frame.stage.centre.1 - scroll),
            ..frame.stage
        };
        let palette = Palette {
            background: colors.background,
            one: colors.one,
            two: colors.two,
        };
        // A contrast theme gets its plain ground.
        let rings = colors.edge.is_none().then_some((&app.stage, place));
        gpu.frame(&mut self.painter, rings, palette, turn, |painter| {
            view::paint_middle(frame, painter, colors, app.stage.pose, time, scroll);
        })
        .then_some(())
    }

    /// A point in the client area, in DIPs, scrolled.
    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.scale();
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.scale();
        (x, y + self.scroll)
    }

    fn rect(&self, id: Id) -> Option<Rect> {
        self.frame.get(id).map(|e| e.rect)
    }

    /// The value of slider `id` under a pointer at `x`.
    fn fraction_at(&self, id: Id, x: f32) -> Option<f64> {
        self.frame.get(id).map(|e| e.fraction_at(x))
    }

    // The mouse -----------------------------------------------------------------------------------

    fn mouse_down(&mut self, lparam: LPARAM, double: bool) {
        let (x, y) = self.point(lparam);
        let hit = self.frame.hit(x, y);
        self.app.focus_visible = false;
        // A click anywhere but the format list closes it, and does nothing else, as a list did.
        if self.app.format_open && !matches!(hit, Some(Id::Format | Id::FormatMp3 | Id::FormatWav)) {
            self.app.format_open = false;
            self.app.pressed = None;
            self.redraw();
            return;
        }
        unsafe {
            let _ = SetFocus(Some(self.win.hwnd));
        }
        self.app.pressed = hit;
        if let Some(id) = hit {
            if id.focusable() {
                self.app.focus = Some(id);
            }
            if id.is_slider() {
                if double {
                    self.app.reset_slider(id);
                } else if let Some(fraction) = self.fraction_at(id, x) {
                    self.dragging = Some(id);
                    unsafe { SetCapture(self.win.hwnd) };
                    self.app.set_slider(id, fraction, false);
                }
            }
        }
        self.redraw();
    }

    fn mouse_move(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        if let Some(id) = self.dragging {
            if let Some(fraction) = self.fraction_at(id, x) {
                self.app.set_slider(id, fraction, false);
            }
            self.redraw();
            return;
        }
        if !self.tracking_leave {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.win.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut track);
            }
            self.tracking_leave = true;
        }
        let hit = self.frame.hit(x, y);
        if self.app.format_open {
            match hit {
                Some(Id::FormatMp3) => self.app.menu_choice = 0,
                Some(Id::FormatWav) => self.app.menu_choice = 1,
                _ => {}
            }
        }
        let over = hit
            .filter(|id| *id == Id::Seek)
            .and_then(|id| self.fraction_at(id, x))
            .map(|fraction| fraction as f32);
        if (hit, over) != (self.app.hover, self.app.seek_over) {
            (self.app.hover, self.app.seek_over) = (hit, over);
            self.update_tip(x, y);
            self.redraw();
        }
    }

    fn mouse_up(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        if let Some(id) = self.dragging.take() {
            if let Some(fraction) = self.fraction_at(id, x) {
                self.app.set_slider(id, fraction, true);
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            self.redraw();
            return;
        }
        let hit = self.frame.hit(x, y);
        let pressed = self.app.pressed.take();
        if hit.is_some() && hit == pressed {
            self.activate(hit.unwrap());
        }
        self.redraw();
    }

    /// A click, Enter or Space on an element.
    pub fn activate(&mut self, id: Id) {
        match id {
            Id::TabSong => self.app.show_tab(Tab::Song),
            Id::TabSpotify => self.app.show_tab(Tab::Spotify),
            Id::Load => self.app.submit_link(),
            Id::Open | Id::Drop => self.pending = Some(Pending::OpenFile),
            Id::Cancel => self.app.cancel(),
            Id::Dismiss => self.app.dismiss(),
            Id::Play => self.app.toggle_play(),
            Id::Format => {
                self.app.format_open = !self.app.format_open;
                self.app.menu_choice = (self.app.format == crate::export::Format::Wav) as usize;
            }
            Id::FormatMp3 => self.app.choose_format(crate::export::Format::Mp3),
            Id::FormatWav => self.app.choose_format(crate::export::Format::Wav),
            Id::Export => self.pending = Some(Pending::Export),
            Id::LivePlay => self.app.press_live(),
            _ => {}
        }
    }

    // The keyboard --------------------------------------------------------------------------------

    /// Returns whether the key was used.
    fn key(&mut self, key: u16) -> bool {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let control = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if (control && key == b'V' as u16) || (shift && key == VK_INSERT.0) {
            if let Some(text) = clipboard_text(self.win.hwnd) {
                self.app.paste(&text);
            }
            return true;
        }
        if key == VK_TAB.0 {
            self.move_focus(!shift);
            return true;
        }
        if self.app.format_open {
            match key {
                k if k == VK_UP.0 || k == VK_DOWN.0 => self.app.menu_choice = 1 - self.app.menu_choice,
                k if k == VK_RETURN.0 || k == VK_SPACE.0 => {
                    let format = [crate::export::Format::Mp3, crate::export::Format::Wav][self.app.menu_choice];
                    self.app.choose_format(format);
                }
                k if k == VK_ESCAPE.0 => self.app.format_open = false,
                _ => return false,
            }
            return true;
        }
        // Space plays and pauses, wherever the focus is (but in the link box).
        if key == VK_SPACE.0 {
            match self.app.tab {
                Tab::Song if self.app.song.is_some() => self.app.toggle_play(),
                Tab::Spotify => self.app.press_live(),
                _ => {}
            }
            return true;
        }
        let Some(focus) = self.app.focus else { return false };
        if focus.is_slider() {
            let step = match key {
                k if k == VK_RIGHT.0 || k == VK_UP.0 => SliderKey::Up,
                k if k == VK_LEFT.0 || k == VK_DOWN.0 => SliderKey::Down,
                k if k == VK_PRIOR.0 => SliderKey::PageUp,
                k if k == VK_NEXT.0 => SliderKey::PageDown,
                k if k == VK_HOME.0 => SliderKey::Home,
                k if k == VK_END.0 => SliderKey::End,
                _ => return false,
            };
            self.app.focus_visible = true;
            self.app.step_slider(focus, step);
            return true;
        }
        if focus == Id::Format && (key == VK_UP.0 || key == VK_DOWN.0) {
            let next = if self.app.format == crate::export::Format::Mp3 {
                crate::export::Format::Wav
            } else {
                crate::export::Format::Mp3
            };
            self.app.choose_format(next);
            return true;
        }
        if key == VK_RETURN.0 {
            self.activate(focus);
            return true;
        }
        false
    }

    /// Tab and Shift+Tab: the next element that takes focus, the link box among them.
    fn move_focus(&mut self, forward: bool) {
        let order: Vec<Id> = self
            .frame
            .elements
            .iter()
            .filter_map(|e| e.id)
            .filter(|id| id.focusable())
            .collect();
        if order.is_empty() {
            return;
        }
        let current = if unsafe { GetFocus() } == self.win.edit {
            Some(Id::Link)
        } else {
            self.app.focus
        };
        let at = current.and_then(|c| order.iter().position(|id| *id == c));
        let next = match (at, forward) {
            (Some(i), true) => order[(i + 1) % order.len()],
            (Some(i), false) => order[(i + order.len() - 1) % order.len()],
            (None, true) => order[0],
            (None, false) => order[order.len() - 1],
        };
        self.app.focus = Some(next);
        self.app.focus_visible = true;
        unsafe {
            let _ = SetFocus(Some(if next == Id::Link { self.win.edit } else { self.win.hwnd }));
        }
        self.scroll_into_view(next);
        self.redraw();
    }

    fn scroll_into_view(&mut self, id: Id) {
        let Some(r) = self.rect(id) else { return };
        let (_, h) = self.view();
        if r.y < self.scroll {
            self.scroll = r.y - 8.0;
        } else if r.bottom() > self.scroll + h {
            self.scroll = r.bottom() - h + 8.0;
        }
    }

    // Tooltips ------------------------------------------------------------------------------------

    /// Points the tooltip at the element under the pointer.
    fn update_tip(&mut self, x: f32, y: f32) {
        let index = self
            .frame
            .elements
            .iter()
            .rposition(|e| e.rect.contains(x, y) && tip(e).is_some());
        if index == self.tip_for {
            return;
        }
        self.tip_for = index;
        let s = self.scale();
        let rect = index.map_or(RECT::default(), |i| {
            let r = self.frame.elements[i].rect.offset(-self.scroll);
            RECT {
                left: (r.x * s) as i32,
                top: (r.y * s) as i32,
                right: (r.right() * s) as i32,
                bottom: (r.bottom() * s) as i32,
            }
        });
        let info = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            hwnd: self.win.hwnd,
            uId: 1,
            rect,
            ..Default::default()
        };
        unsafe {
            SendMessageW(self.tooltip, TTM_POP, None, None);
            SendMessageW(
                self.tooltip,
                TTM_NEWTOOLRECTW,
                None,
                Some(LPARAM(&info as *const _ as isize)),
            );
        }
    }

    // Other threads -------------------------------------------------------------------------------

    fn news(&mut self) {
        if let Some(over) = DRAGGING.with(|d| d.take()) {
            self.app.dragging_over = over;
        }
        while let Ok(event) = self.news.try_recv() {
            self.app.handle(event);
        }
        let dropped: Vec<drop::Dropped> = DROPPED.with(|d| d.borrow_mut().drain(..).collect());
        for item in dropped {
            match item {
                drop::Dropped::File(path) => self.app.open_file(path),
                drop::Dropped::Text(text) => self.app.load_link(text.lines().next().unwrap_or("")),
            }
        }
        self.redraw();
    }

    // Display scaling and themes ------------------------------------------------------------------

    fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi;
        unsafe {
            let _ = DeleteObject(self.edit_font.into());
            self.edit_font = edit_font(dpi);
            SendMessageW(
                self.win.edit,
                WM_SETFONT,
                Some(WPARAM(self.edit_font.0 as usize)),
                Some(LPARAM(1)),
            );
            // A new font resets the margins.
            SendMessageW(
                self.win.edit,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(0)),
            );
        }
        self.redraw();
    }

    fn set_theme(&mut self) {
        self.set_colors(Colors::contrast().unwrap_or(Colors::of(self.fade.now())));
        self.no_animations = no_animations();
        self.covered = false;
        self.redraw();
    }
}

/// An element's tooltip.
pub fn tip(element: &view::Element) -> Option<String> {
    match element.id {
        Some(Id::Open) => Some("open a file".into()),
        Some(Id::Volume | Id::LiveVolume) => Some("volume (double-click to reset)".into()),
        Some(Id::Speed | Id::Reverb | Id::Bass | Id::LiveSpeed | Id::LiveReverb | Id::LiveBass) => {
            Some("double-click to reset".into())
        }
        // A title may be cut short.
        _ if matches!(element.key, "title" | "live-title") => Some(element.name.clone()),
        _ => None,
    }
}

/// Whether Windows is set to show no animations (Settings, Accessibility, Visual effects).
fn no_animations() -> bool {
    let mut shown = BOOL::from(true);
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut shown as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !shown.as_bool()
}

fn colorref(c: super::paint::Color) -> COLORREF {
    let byte = |v: f32| (v * 255.0).round() as u32;
    COLORREF(byte(c[0]) | byte(c[1]) << 8 | byte(c[2]) << 16)
}

/// The title bar in the window's own ground colour (Windows 11), its buttons light on it. A contrast
/// theme keeps its own.
pub fn title_bar(hwnd: HWND, colors: &Colors) {
    let own = colors.edge.is_none();
    let dark = BOOL::from(own);
    let ground = if own {
        colorref(colors.background)
    } else {
        COLORREF(DWMWA_COLOR_DEFAULT)
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &ground as *const _ as *const _,
            size_of::<COLORREF>() as u32,
        );
    }
}

/// Leaves the title bar's name and icon out: the window has its own logo. The taskbar keeps both.
fn hide_caption(hwnd: HWND) {
    let options = WTA_OPTIONS {
        dwFlags: WTNCA_NODRAWCAPTION | WTNCA_NODRAWICON,
        dwMask: WTNCA_NODRAWCAPTION | WTNCA_NODRAWICON,
    };
    unsafe {
        let _ = SetWindowThemeAttribute(
            hwnd,
            WTA_NONCLIENT,
            &options as *const _ as *const _,
            size_of::<WTA_OPTIONS>() as u32,
        );
    }
}

fn edit_font(dpi: u32) -> HFONT {
    let height = -(Style::Body.size() * dpi as f32 / 96.0).round() as i32;
    let make = |face: PCWSTR| unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            face,
        )
    };
    let font = make(w!("Segoe UI Variable Text"));
    if font.is_invalid() {
        make(w!("Segoe UI"))
    } else {
        font
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The clipboard's text, if it holds any.
fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).ok()?;
        OpenClipboard(Some(hwnd)).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT.0 as u32).ok().and_then(|handle| {
            let global = windows::Win32::Foundation::HGLOBAL(handle.0);
            let data = GlobalLock(global) as *const u16;
            if data.is_null() {
                return None;
            }
            let mut length = 0;
            while *data.add(length) != 0 {
                length += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(data, length));
            let _ = GlobalUnlock(global);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

/// Opens the window and runs it until it closes. With `handoff`, it opens where the replaced emo's
/// window was, and closes that one once it has drawn.
pub fn run(app_data: PathBuf, handoff: Option<Handoff>) {
    unsafe {
        let _ = OleInitialize(None);
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_WIN95_CLASSES,
        };
        let _ = InitCommonControlsEx(&controls);
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("emo"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let dpi = GetDpiForSystem();
        let outer = outer_size(WIDTH, HEIGHT, dpi);
        let (x, y) = super::log::spot().unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("emo"),
            w!("emo"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            outer.0,
            outer.1,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        if let Some(handoff) = &handoff {
            let [left, top, right, bottom] = handoff.rect;
            let placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                showCmd: SW_HIDE.0 as u32,
                rcNormalPosition: RECT {
                    left,
                    top,
                    right,
                    bottom,
                },
                ..Default::default()
            };
            let _ = SetWindowPlacement(hwnd, &placement);
        }
        let dpi = GetDpiForWindow(hwnd);
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            0,
            0,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SetWindowSubclass(edit, Some(link_proc), LINK_SUBCLASS, 0);
        access::name_link(edit, PLACEHOLDER.with(|p| *p.borrow()));
        let edit_font = edit_font(dpi);
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(edit_font.0 as usize)), Some(LPARAM(1)));
        // No margins of its own: the link box's padding places the text, as the page's did.
        SendMessageW(
            edit,
            EM_SETMARGINS,
            Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
            Some(LPARAM(0)),
        );

        let tooltip = CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            None,
            WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        let info = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd,
            uId: 1,
            lpszText: windows::core::PWSTR(-1isize as *mut u16),
            ..Default::default()
        };
        SendMessageW(tooltip, TTM_ADDTOOLW, None, Some(LPARAM(&info as *const _ as isize)));
        SendMessageW(tooltip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(400)));

        let (sender, news) = channel();
        let notifier = Notifier {
            sender,
            hwnd: hwnd.0 as isize,
        };
        let win = Win { hwnd, edit };
        let colors = Colors::first();
        let Ok(painter) = Painter::new() else {
            return;
        };
        let app = App::new(app_data, notifier, win);
        app.start_update();
        let frame = view::build(&app, &painter, &colors, WIDTH, HEIGHT);
        SHELL.with(|s| {
            *s.borrow_mut() = Some(Shell {
                app,
                win,
                painter,
                gpu: None,
                software: false,
                losses: Vec::new(),
                colors,
                fade: Fade {
                    from: Palette::EMO,
                    to: Palette::EMO,
                    part: 1.0,
                },
                frame,
                dirty: true,
                ticker: Ticker::new(hwnd),
                ticking: None,
                no_animations: no_animations(),
                away: false,
                display_off: false,
                resting: false,
                covered: false,
                looked: Instant::now(),
                timers: [None; 5],
                news,
                dpi,
                scroll: 0.0,
                link_at: RECT::default(),
                dragging: None,
                tracking_leave: false,
                edit_font,
                edit_brush: CreateSolidBrush(colorref(colors.panel)),
                tooltip,
                tip_for: None,
                pending: None,
                restore_focus: None,
                last_transport: None,
                ticked_live: Instant::now(),
            })
        });
        let dropper: windows::Win32::System::Ole::IDropTarget = drop::Target::new(hwnd).into();
        let _ = RegisterDragDrop(hwnd, &dropper);
        title_bar(hwnd, &colors);
        hide_caption(hwnd);
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let _ = RegisterPowerSettingNotification(hwnd.into(), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        with_shell(|shell| shell.relayout());
        match &handoff {
            Some(handoff) => {
                let show = if handoff.maximized { SW_SHOWMAXIMIZED } else { SW_SHOW };
                let _ = ShowWindow(hwnd, show);
                let _ = UpdateWindow(hwnd);
                close_replaced(HWND(handoff.window as _));
            }
            None => {
                let show = if super::log::on() { SW_SHOWNOACTIVATE } else { SW_SHOW };
                let _ = ShowWindow(hwnd, show);
            }
        }
        if let Some(song) = super::log::song() {
            with_shell(|shell| shell.app.open_file(song));
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
            after_message();
        }
        let _ = RevokeDragDrop(hwnd);
        // The app's own closing: Spotify given back, fetches stopped.
        if let Some(mut shell) = SHELL.with(|s| s.borrow_mut().take()) {
            shell.app.close();
        }
        OleUninitialize();
    }
}

/// Closes the replaced emo's window, once this one has drawn. The handle came from that emo; it's
/// checked to still be an emo window of another process first.
fn close_replaced(old: HWND) {
    unsafe {
        let mut class = [0u16; 8];
        let length = GetClassNameW(old, &mut class) as usize;
        let mut pid = 0;
        GetWindowThreadProcessId(old, Some(&mut pid));
        if String::from_utf16_lossy(&class[..length]) == "emo" && pid != 0 && pid != std::process::id() {
            let _ = PostMessageW(Some(old), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs `f` on the shell, if it's free.
pub fn with_shell<R>(f: impl FnOnce(&mut Shell) -> R) -> Option<R> {
    SHELL.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

/// After each message: work that needed the shell let go, and a paint skipped meanwhile.
fn after_message() {
    let Some((pending, win, format)) = with_shell(|s| (s.pending.take(), s.win, s.app.format)) else {
        return;
    };
    match pending {
        Some(Pending::OpenFile) => {
            if let Some(path) = dialogs::open_file(win.hwnd) {
                with_shell(|s| {
                    s.app.open_file(path);
                    s.redraw();
                });
            }
        }
        Some(Pending::Export) => {
            let name = with_shell(|s| s.app.export_file_name()).flatten();
            if let Some(name) = name {
                if let Some(path) = dialogs::save_file(win.hwnd, &name, format) {
                    with_shell(|s| {
                        s.app.export_to(path);
                        s.redraw();
                    });
                }
            }
        }
        None => {}
    }
    if SKIPPED_PAINT.with(|p| std::mem::take(&mut *p.borrow_mut())) {
        unsafe {
            let _ = InvalidateRect(Some(win.hwnd), None, false);
        }
    }
}

/// The window's size with its frame, for a client area of `w` by `h` DIPs.
fn outer_size(w: f32, h: f32, dpi: u32) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (w * s).round() as i32,
        bottom: (h * s).round() as i32,
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE::default(), dpi);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = with_shell(|shell| handle(shell, message, wparam, lparam));
    match handled {
        Some(Some(result)) => result,
        Some(None) => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        None => {
            // The shell is in use: Windows' default, and a paint done again afterwards.
            if message == WM_PAINT {
                SKIPPED_PAINT.with(|p| *p.borrow_mut() = true);
            }
            if message == WM_FRAME {
                ticker::handled();
            }
            if message == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}

/// One message; `None` leaves it to Windows' default.
fn handle(shell: &mut Shell, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let hwnd = shell.win.hwnd;
    match message {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            shell.draw();
            shell.keep_going();
        }
        WM_FRAME => {
            shell.tick();
            ticker::handled();
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        // Minimized: everything stops.
        WM_SIZE if wparam.0 as u32 == SIZE_MINIMIZED => shell.keep_going(),
        WM_SIZE | WM_DISPLAYCHANGE => shell.redraw(),
        WM_WTSSESSION_CHANGE => {
            shell.away = matches!(
                wparam.0 as u32,
                WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT
            );
            shell.redraw();
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_POWERSETTINGCHANGE {
                let change = unsafe { &*(lparam.0 as *const POWERBROADCAST_SETTING) };
                if change.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                    shell.display_off = change.Data[0] == 0;
                    shell.redraw();
                }
            }
            return Some(LRESULT(1));
        }
        WM_DPICHANGED => {
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            shell.set_dpi((wparam.0 & 0xFFFF) as u32);
        }
        WM_GETMINMAXINFO => {
            let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let (w, h) = outer_size(MIN_WIDTH, MIN_HEIGHT, shell.dpi);
            info.ptMinTrackSize = POINT { x: w, y: h };
        }
        WM_TIMER => shell.timer_rang(wparam.0),
        WM_NEWS => shell.news(),
        WM_MOUSEMOVE => shell.mouse_move(lparam),
        WM_MOUSELEAVE => {
            shell.tracking_leave = false;
            shell.app.seek_over = None;
            if shell.app.hover.take().is_some() {
                shell.redraw();
            }
        }
        WM_LBUTTONDOWN => shell.mouse_down(lparam, false),
        WM_LBUTTONDBLCLK => shell.mouse_down(lparam, true),
        WM_LBUTTONUP => shell.mouse_up(lparam),
        WM_CAPTURECHANGED => {
            // The drag ended some other way (Alt+Tab, a dialog): the slider stays where it was.
            if let Some(id) = shell.dragging.take() {
                let fraction = shell.app.slider_fraction(id);
                shell.app.set_slider(id, fraction, true);
                shell.redraw();
            }
        }
        WM_MOUSEWHEEL => {
            let notches = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32;
            shell.scroll -= notches * WHEEL_STEP;
            shell.redraw();
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let mut point = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut point);
                    let _ = ScreenToClient(hwnd, &mut point);
                }
                let s = shell.scale();
                let hit = shell.frame.hit(point.x as f32 / s, point.y as f32 / s + shell.scroll);
                let cursor = if hit.is_some() { IDC_HAND } else { IDC_ARROW };
                unsafe { SetCursor(LoadCursorW(None, cursor).ok()) };
                return Some(LRESULT(1));
            }
            return None;
        }
        WM_KEYDOWN => {
            if shell.key(wparam.0 as u16) {
                shell.redraw();
                return Some(LRESULT(0));
            }
            return None;
        }
        WM_LINK_KEY => {
            if wparam.0 == VK_RETURN.0 as usize {
                shell.app.submit_link();
            } else {
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                shell.app.focus = Some(Id::Link);
                shell.move_focus(!shift);
            }
            shell.redraw();
        }
        WM_COMMAND => {
            // The link box gained or lost focus: its border changes.
            shell.redraw();
            return None;
        }
        WM_CTLCOLOREDIT => {
            let dc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as _);
            unsafe {
                SetTextColor(dc, colorref(shell.colors.text));
                SetBkColor(dc, colorref(shell.colors.panel));
            }
            return Some(LRESULT(shell.edit_brush.0 as isize));
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // Only emo's own focus comes back: the window's, or the link box's.
                let focus = unsafe { GetFocus() };
                shell.restore_focus = (focus == shell.win.edit).then_some(focus);
            } else if let Some(focus) = shell.restore_focus.take() {
                unsafe {
                    let _ = SetFocus(Some(focus));
                }
                return Some(LRESULT(0));
            }
            return None;
        }
        WM_NOTIFY => {
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            if header.code == TTN_GETDISPINFOW {
                let info = unsafe { &mut *(lparam.0 as *mut NMTTDISPINFOW) };
                let text = shell
                    .tip_for
                    .and_then(|i| shell.frame.elements.get(i))
                    .and_then(tip)
                    .unwrap_or_default();
                // Kept in the shell until the next request: the tooltip reads it after this returns.
                TIP.with(|t| *t.borrow_mut() = wide(&text));
                TIP.with(|t| info.lpszText = windows::core::PWSTR(t.borrow_mut().as_mut_ptr()));
                return Some(LRESULT(0));
            }
            return None;
        }
        WM_GETOBJECT => return access::get_object(shell, wparam, lparam),
        WM_E2E_HOLD if super::log::on() => std::thread::sleep(std::time::Duration::from_millis(wparam.0 as u64)),
        WM_E2E_POINTER if super::log::on() => {
            let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
            crate::live::slider::test_pointer(POINT { x, y }, wparam.0 != 0);
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => shell.set_theme(),
        WM_QUERYENDSESSION => return Some(LRESULT(1)),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                // Windows is ending the session: Spotify is given back and the helpers end now.
                shell.app.close();
                crate::temp::Job::kill_all();
                crate::temp::remove_own();
            }
        }
        WM_CLOSE => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return None,
    }
    Some(LRESULT(0))
}

thread_local! {
    static TIP: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

/// The link box's subclass: its placeholder, and Enter and Tab handed to the window.
unsafe extern "system" fn link_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match message {
            WM_KEYDOWN if wparam.0 == VK_RETURN.0 as usize || wparam.0 == VK_TAB.0 as usize => {
                let parent = GetParent(hwnd).unwrap_or_default();
                let _ = PostMessageW(Some(parent), WM_LINK_KEY, wparam, LPARAM(0));
                return LRESULT(0);
            }
            // Enter and Tab make no beep.
            WM_CHAR if wparam.0 == '\r' as usize || wparam.0 == '\t' as usize => return LRESULT(0),
            WM_KEYDOWN if wparam.0 == b'A' as usize && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                return LRESULT(0);
            }
            WM_PAINT => {
                let result = DefSubclassProc(hwnd, message, wparam, lparam);
                if GetWindowTextLengthW(hwnd) == 0 {
                    placeholder(hwnd);
                }
                return result;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

/// Draws the placeholder in the empty link box, in the muted colour.
fn placeholder(hwnd: HWND) {
    let text = PLACEHOLDER.with(|p| *p.borrow());
    let muted = with_shell(|s| s.colors.placeholder).unwrap_or(Colors::first().placeholder);
    unsafe {
        let dc = GetDC(Some(hwnd));
        let font = HFONT(SendMessageW(hwnd, WM_GETFONT, None, None).0 as _);
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(muted));
        let wide: Vec<u16> = text.encode_utf16().collect();
        let _ = TextOutW(dc, 0, 0, &wide);
        SelectObject(dc, old);
        ReleaseDC(Some(hwnd), dc);
    }
}
