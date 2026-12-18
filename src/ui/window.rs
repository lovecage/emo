//! The Win32 window (docs/window.md): its messages, the mouse and keyboard, the link box (a Windows
//! edit control), scrolling, tooltips, the title bar's theme and display scaling. The state lives in
//! a thread-local `Shell`; a message that arrives while it's in use (one sent back by a call made
//! while handling another) gets Windows' default handling.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, GetDC, InvalidateRect, ReleaseDC,
    ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor, TextOutW, UpdateWindow, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FW_NORMAL, HBRUSH, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop, CF_UNICODETEXT};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, EM_SETMARGINS, EM_SETSEL, ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX,
    NMHDR, NMTTDISPINFOW, TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_NEWTOOLRECTW, TTM_POP, TTM_SETMAXTIPWIDTH,
    TTN_GETDISPINFOW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSELEAVE,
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
use super::paint::{Painter, Rect, Style};
use super::view::{self, slider_fraction, Colors, Frame, Id, Look};
use super::{access, dialogs, drop};
use crate::update::Handoff;

/// The window's first size and its smallest, as the old window had them.
const WIDTH: f32 = 460.0;
const HEIGHT: f32 = 620.0;
const MIN_WIDTH: f32 = 380.0;
const MIN_HEIGHT: f32 = 520.0;
/// How far one notch of the mouse wheel scrolls.
const WHEEL_STEP: f32 = 100.0;
/// Redraws while something moves, and the spotify tab's "behind" line.
const ANIMATION_TIMER: usize = 1;
const ANIMATION_MS: u32 = 16;
const LIVE_TIMER: usize = 2;
/// Another thread has news: `Event`s wait in the channel, or something was dragged.
pub const WM_NEWS: u32 = WM_APP + 1;
/// The link box asks for its Enter or Tab to be handled.
const WM_LINK_KEY: u32 = WM_APP + 2;
/// With `EMO_E2E` set: blocks the window's thread for `wparam` milliseconds, as a held title-bar
/// button does, so the test can check that the sound plays on (`hold`).
pub const WM_E2E_HOLD: u32 = WM_APP + 9;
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

pub struct Shell {
    pub app: App,
    pub win: Win,
    painter: Painter,
    colors: Colors,
    pub frame: Frame,
    news: Receiver<Event>,
    pub dpi: u32,
    pub scroll: f32,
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
    /// A playing song's time and thumb place when last drawn.
    last_transport: Option<(String, i64)>,
}

impl Shell {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// The client area in DIPs.
    fn view(&self) -> (f32, f32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.win.hwnd, &mut rect);
        }
        (rect.right as f32 / self.scale(), rect.bottom as f32 / self.scale())
    }

    fn relayout(&mut self) {
        let (w, h) = self.view();
        self.frame = view::build(&self.app, &self.painter, &self.colors, w);
        self.scroll = self.scroll.clamp(0.0, (self.frame.height - h).max(0.0));
        self.place_link();
    }

    /// Puts the edit control inside the link box's border and padding.
    fn place_link(&self) {
        let Some(link) = self.frame.get(Id::Link) else { return };
        let line = Style::Body.line();
        let r = link.rect.offset(-self.scroll);
        let inner = Rect::new(r.x + 13.0, r.y + (r.h - line) / 2.0, r.w - 26.0, line);
        let s = self.scale();
        unsafe {
            let _ = MoveWindow(
                self.win.edit,
                (inner.x * s).round() as i32,
                (inner.y * s).round() as i32,
                (inner.w * s).round() as i32,
                (inner.h * s).round() as i32,
                true,
            );
        }
    }

    pub fn redraw(&mut self) {
        self.relayout();
        unsafe {
            let _ = InvalidateRect(Some(self.win.hwnd), None, false);
        }
    }

    fn paint(&mut self) {
        self.app.link_focused = unsafe { GetFocus() } == self.win.edit;
        self.app.update_transitions();
        self.relayout();
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.win.hwnd, &mut rect);
        }
        let size = (rect.right as u32, rect.bottom as u32);
        let (w, h) = self.view();
        if self.painter.begin(self.win.hwnd, size, self.dpi as f32) {
            let focus = if self.app.focus_visible { self.app.focus } else { None };
            let time = self.app.started.elapsed().as_secs_f32();
            view::paint(&self.frame, &self.painter, &self.colors, focus, time, self.scroll, w, h);
            self.painter.end();
        }
        self.keep_animating();
    }

    fn keep_animating(&self) {
        unsafe {
            if self.app.animating() {
                SetTimer(Some(self.win.hwnd), ANIMATION_TIMER, ANIMATION_MS, None);
            } else {
                let _ = KillTimer(Some(self.win.hwnd), ANIMATION_TIMER);
            }
            if self.app.tab == Tab::Spotify {
                SetTimer(
                    Some(self.win.hwnd),
                    LIVE_TIMER,
                    (super::app::LIVE_TICK * 1000.0) as u32,
                    None,
                );
            } else {
                let _ = KillTimer(Some(self.win.hwnd), LIVE_TIMER);
            }
        }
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
                } else if let Some(r) = self.rect(id) {
                    self.dragging = Some(id);
                    unsafe { SetCapture(self.win.hwnd) };
                    self.app.set_slider(id, slider_fraction(r, x), false);
                }
            }
        }
        self.redraw();
    }

    fn mouse_move(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        if let Some(id) = self.dragging {
            if let Some(r) = self.rect(id) {
                self.app.set_slider(id, slider_fraction(r, x), false);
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
        if hit != self.app.hover {
            self.app.hover = hit;
            self.update_tip(x, y);
            self.app.update_transitions();
            self.redraw();
        }
    }

    fn mouse_up(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        if let Some(id) = self.dragging.take() {
            if let Some(r) = self.rect(id) {
                self.app.set_slider(id, slider_fraction(r, x), true);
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
        self.colors = colors();
        self.painter.set_glow(self.colors.glow);
        unsafe {
            let _ = DeleteObject(self.edit_brush.into());
            self.edit_brush = CreateSolidBrush(colorref(self.colors.panel));
        }
        dark_title_bar(self.win.hwnd);
        self.redraw();
    }
}

/// An element's tooltip, as the page's `title` attributes gave them.
pub fn tip(element: &view::Element) -> Option<String> {
    match (element.id, &element.look) {
        (Some(Id::Open), _) => Some("open a file".into()),
        (Some(Id::Volume), _) => Some("volume (double-click to reset)".into()),
        (Some(Id::Speed | Id::Reverb | Id::Bass | Id::LiveSpeed | Id::LiveReverb | Id::LiveBass), _) => {
            Some("double-click to reset".into())
        }
        (None, Look::Label { text, layout, .. }) if layout.style == Style::Title => Some(text.clone()),
        _ => None,
    }
}

/// The window's colours: a Windows contrast theme's when one is on, else emo's.
pub fn colors() -> Colors {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let on = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some(&mut contrast as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && contrast.dwFlags.contains(HCF_HIGHCONTRASTON);
    if !on {
        return Colors::EMO;
    }
    let system = |index: SYS_COLOR_INDEX| {
        let c = unsafe { windows::Win32::Graphics::Gdi::GetSysColor(index) };
        [
            (c & 0xFF) as f32 / 255.0,
            ((c >> 8) & 0xFF) as f32 / 255.0,
            ((c >> 16) & 0xFF) as f32 / 255.0,
            1.0,
        ]
    };
    use windows::Win32::Graphics::Gdi::{
        COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT,
        SYS_COLOR_INDEX,
    };
    let (background, text, accent) = (system(COLOR_WINDOW), system(COLOR_WINDOWTEXT), system(COLOR_HIGHLIGHT));
    Colors {
        background,
        panel: background,
        line: text,
        text,
        muted: system(COLOR_GRAYTEXT),
        error: system(COLOR_HOTLIGHT),
        on_glow: system(COLOR_HIGHLIGHTTEXT),
        focus: accent,
        placeholder: system(COLOR_GRAYTEXT),
        drop_hover: background,
        halo: [0.0; 4],
        dot: accent,
        dot_halo: [0.0; 4],
        glow: (accent, accent),
    }
}

fn colorref(c: super::paint::Color) -> COLORREF {
    let byte = |v: f32| (v * 255.0).round() as u32;
    COLORREF(byte(c[0]) | byte(c[1]) << 8 | byte(c[2]) << 16)
}

/// Dark title bar when Windows' apps use the dark theme, as the old window had.
pub fn dark_title_bar(hwnd: HWND) {
    let mut light = 1u32;
    let mut size = size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut light as *mut _ as *mut _),
            Some(&mut size),
        )
    };
    let dark = BOOL::from(read.is_ok() && light == 0);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            size_of::<BOOL>() as u32,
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
            CLEARTYPE_QUALITY,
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
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("emo"),
            w!("emo"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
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
        let colors = colors();
        let Ok(mut painter) = Painter::new(colors.glow) else {
            return;
        };
        painter.prepare();
        let app = App::new(app_data, notifier, win);
        app.start_update();
        let frame = view::build(&app, &painter, &colors, WIDTH);
        SHELL.with(|s| {
            *s.borrow_mut() = Some(Shell {
                app,
                win,
                painter,
                colors,
                frame,
                news,
                dpi,
                scroll: 0.0,
                dragging: None,
                tracking_leave: false,
                edit_font,
                edit_brush: CreateSolidBrush(colorref(colors.panel)),
                tooltip,
                tip_for: None,
                pending: None,
                restore_focus: None,
                last_transport: None,
            })
        });
        let dropper: windows::Win32::System::Ole::IDropTarget = drop::Target::new(hwnd).into();
        let _ = RegisterDragDrop(hwnd, &dropper);
        dark_title_bar(hwnd);
        with_shell(|shell| shell.relayout());
        match &handoff {
            Some(handoff) => {
                let show = if handoff.maximized { SW_SHOWMAXIMIZED } else { SW_SHOW };
                let _ = ShowWindow(hwnd, show);
                let _ = UpdateWindow(hwnd);
                close_replaced(HWND(handoff.window as _));
            }
            None => {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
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
            unsafe { BeginPaint(hwnd, &mut ps) };
            shell.paint();
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        WM_SIZE => shell.redraw(),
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
        WM_TIMER => {
            if wparam.0 == LIVE_TIMER {
                shell.app.tick_live();
                shell.redraw();
            } else if shell.app.moving() {
                shell.redraw();
            } else {
                // A playing song: drawn again once its thumb has moved a quarter of a pixel or its
                // time has changed.
                let steps = shell.frame.get(Id::Seek).map_or(0.0, |e| e.rect.w as f64) * shell.scale() as f64 * 4.0;
                let now = shell.app.transport(steps);
                if shell.last_transport.as_ref() != Some(&now) {
                    shell.last_transport = Some(now);
                    shell.redraw();
                } else {
                    shell.keep_animating();
                }
            }
        }
        WM_NEWS => shell.news(),
        WM_MOUSEMOVE => shell.mouse_move(lparam),
        WM_MOUSELEAVE => {
            shell.tracking_leave = false;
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
    let muted = with_shell(|s| s.colors.placeholder).unwrap_or(Colors::EMO.placeholder);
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
