//! Installing and uninstalling emo (docs/release.md, *Installing*). `emo_<version>_x64-setup.exe`
//! carries emo.exe and puts it where Tauri's installer did, with the same entry in Windows'
//! installed apps, so copies installed before update over it. `emo.exe --uninstall` is the
//! uninstaller.
//!
//! The window is drawn in emo's look; its buttons and checkbox are Windows' own controls that emo
//! paints, so Tab, Enter, Esc and screen readers work as in any installer.

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use windows::core::{w, Interface, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegDeleteTreeW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, CDDS_PREPAINT, CDIS_DISABLED, CDIS_FOCUS, CDIS_HOT, CDIS_SELECTED, CDRF_SKIPDEFAULT,
    DRAWITEMSTRUCT, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, NMCUSTOMDRAW, NM_CUSTOMDRAW,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellLink, KNOWN_FOLDER_FLAG,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::paint::{Align, Paint, Painter, Rect, Style, Text};
use crate::ui::{guy, Colors};

/// emo's entry in Windows' installed apps.
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\emo";
/// `emo.exe --uninstall` runs the uninstaller.
pub const UNINSTALL_FLAG: &str = "--uninstall";
/// The folder in `%LOCALAPPDATA%` emo installs into: where Tauri's installer put it.
const INSTALL_FOLDER: &str = "emo";
const EXE: &str = "emo.exe";
/// Tauri's uninstaller, which `emo.exe --uninstall` replaces.
const OLD_UNINSTALLER: &str = "uninstall.exe";
const SHORTCUT: &str = "emo.lnk";
/// How long a running emo gets to close, giving Spotify back, before it's ended.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// How many times, a second apart, the uninstaller's clean-up tries to delete the folder after
/// emo exits: a Spotify-mode guard may still be finishing.
const DELETE_TRIES: u32 = 20;

/// The window's size and spacing.
const WIDTH: f32 = 400.0;
const PAD: f32 = 24.0;
const GAP: f32 = 16.0;
/// The picture at the top: him and his rings, the size they're drawn at and where their middle is.
const PICTURE: f32 = 214.0;
const PICTURE_UNIT: f32 = 0.6;
const PICTURE_MIDDLE: f32 = 112.0;
const BUTTON_H: f32 = 44.0;
const BUTTON_GAP: f32 = 8.0;
/// The main button's share of the row when there are two.
const PRIMARY_SHARE: f32 = 0.62;
const BOX: f32 = 16.0;
const BOX_RADIUS: f32 = 4.0;
const BOX_GAP: f32 = 10.0;
const RADIUS: f32 = 12.0;
const FOCUS_GAP: f32 = 2.0;

/// How the words are laid out.
const MESSAGE: Text = Text {
    align: Align::Center,
    wrap: true,
    ..Text::new(Style::Body)
};

const ID_PRIMARY: i32 = 1;
const ID_SECONDARY: i32 = 2;
const ID_CHECK: i32 = 3;
const ID_MESSAGE: i32 = 4;
/// The work thread is done.
const WM_DONE: u32 = WM_APP + 1;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Ask,
    Working,
    Done,
    Failed,
}

struct Setup {
    mode: Mode,
    step: Step,
    message: String,
    hwnd: HWND,
    primary: HWND,
    secondary: HWND,
    check: HWND,
    /// The words: a Windows text control emo paints, so a screen reader reads it.
    text: HWND,
    page: Painter,
    controls: Painter,
    colors: Colors,
    dpi: u32,
    /// emo.exe, carried by the setup program.
    exe: &'static [u8],
}

thread_local! {
    static SETUP: RefCell<Option<Setup>> = const { RefCell::new(None) };
}

/// The work thread's answer.
static RESULT: Mutex<Option<Result<(), String>>> = Mutex::new(None);

/// The setup program: installs `exe`.
pub fn install(exe: &'static [u8]) {
    run(Mode::Install, exe);
}

/// `emo.exe --uninstall`.
pub fn uninstall() {
    run(Mode::Uninstall, &[]);
}

/// With `EMO_SETUP_TEST` naming a folder, the setup program and the uninstaller work in it, under
/// a test entry in installed apps, so the end-to-end test leaves the real install alone.
fn test_root() -> Option<PathBuf> {
    std::env::var_os("EMO_SETUP_TEST").map(PathBuf::from)
}

pub fn install_dir() -> PathBuf {
    test_root().unwrap_or_else(crate::local_app_data).join(INSTALL_FOLDER)
}

fn uninstall_key() -> String {
    match test_root() {
        Some(_) => format!("{UNINSTALL_KEY}-test"),
        None => UNINSTALL_KEY.to_string(),
    }
}

/// The Start menu's programs folder or the desktop.
fn shortcut_folder(id: &windows::core::GUID, test_name: &str) -> Result<PathBuf, String> {
    match test_root() {
        Some(root) => {
            let folder = root.join(test_name);
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            Ok(folder)
        }
        None => known_folder(id),
    }
}

fn data_dir() -> PathBuf {
    match test_root() {
        Some(root) => root.join("app.emo"),
        None => crate::app_data(),
    }
}

fn run(mode: Mode, exe: &'static [u8]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        });
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("emo setup"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let dpi = GetDpiForSystem();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let (w, h) = outer(WIDTH, 260.0, dpi, style);
        let title = match mode {
            Mode::Install => w!("install emo"),
            Mode::Uninstall => w!("uninstall emo"),
        };
        let (x, y) = crate::ui::spot().unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("emo setup"),
            title,
            style,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        let button = |id: i32, style: i32| {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style as u32),
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(id as _)),
                Some(instance.into()),
                None,
            )
            .unwrap_or_default()
        };
        let primary = button(ID_PRIMARY, BS_DEFPUSHBUTTON);
        let secondary = button(ID_SECONDARY, BS_PUSHBUTTON);
        let check = button(ID_CHECK, BS_AUTOCHECKBOX);
        let text = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(windows::Win32::System::SystemServices::SS_OWNERDRAW.0),
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(ID_MESSAGE as _)),
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        let colors = Colors::first();
        let (Ok(page), Ok(controls)) = (Painter::new(), Painter::new()) else {
            return;
        };
        let mut setup = Setup {
            mode,
            step: Step::Ask,
            message: String::new(),
            hwnd,
            primary,
            secondary,
            check,
            text,
            page,
            controls,
            colors,
            dpi: GetDpiForWindow(hwnd),
            exe,
        };
        setup.show(Step::Ask, String::new());
        SETUP.with(|s| *s.borrow_mut() = Some(setup));
        crate::ui::title_bar(hwnd, &colors);
        let show = if crate::ui::under_test() {
            SW_SHOWNOACTIVATE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, show);
        focus(primary);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if IsDialogMessageW(hwnd, &message).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn outer(w: f32, h: f32, dpi: u32, style: WINDOW_STYLE) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (w * s) as i32,
        bottom: (h * s) as i32,
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE::default(), dpi);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// Whether a control is set to show, whether or not its window is on screen yet.
fn shown(hwnd: HWND) -> bool {
    (unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_VISIBLE.0) != 0
}

fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

fn text_of(hwnd: HWND) -> String {
    unsafe {
        let mut buffer = [0u16; 128];
        let length = GetWindowTextW(hwnd, &mut buffer);
        String::from_utf16_lossy(&buffer[..length as usize])
    }
}

impl Setup {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// The words, the checkbox and the buttons each step shows.
    fn show(&mut self, step: Step, message: String) {
        self.step = step;
        self.message = message;
        let install = self.mode == Mode::Install;
        let (primary, secondary, check) = match (step, install) {
            (Step::Ask, true) => ("install", "cancel", "add a shortcut to the desktop"),
            (Step::Ask, false) => (
                "uninstall",
                "cancel",
                "also delete emo's data: its helpers and settings",
            ),
            (Step::Done, true) => ("open emo", "close", ""),
            (Step::Working, _) | (Step::Done, false) | (Step::Failed, _) => ("", "close", ""),
        };
        if self.message.is_empty() {
            self.message = match (step, install) {
                (Step::Ask, true) => "emo installs for this windows user, in your local app data folder. windows' installed apps list it, and it updates itself when a new version is out.".into(),
                (Step::Ask, false) => "uninstall emo from this pc? songs you exported stay where you saved them.".into(),
                (Step::Working, true) => "installing…".into(),
                (Step::Working, false) => "uninstalling…".into(),
                (Step::Done, true) => "emo is installed. it's in the start menu.".into(),
                (Step::Done, false) => "emo is uninstalled.".into(),
                (Step::Failed, _) => String::new(),
            };
        }
        set_text(self.text, &self.message);
        set_text(self.primary, primary);
        set_text(self.secondary, secondary);
        set_text(self.check, check);
        unsafe {
            if step == Step::Ask && install && text_of(self.check) == check {
                // The desktop shortcut starts ticked, as Tauri's installer had it.
                SendMessageW(self.check, BM_SETCHECK, Some(WPARAM(1)), None);
            }
            let _ = ShowWindow(self.primary, if primary.is_empty() { SW_HIDE } else { SW_SHOW });
            let _ = ShowWindow(self.check, if check.is_empty() { SW_HIDE } else { SW_SHOW });
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(self.secondary, step != Step::Working);
            let _ = ShowWindow(self.secondary, if step == Step::Working { SW_HIDE } else { SW_SHOW });
        }
        self.layout();
    }

    /// Places the controls under the text, and sizes the window to fit.
    fn layout(&mut self) {
        let s = self.scale();
        let inner = WIDTH - 2.0 * PAD;
        let message_h = self.page.measure(&self.message, MESSAGE, inner).1;
        let place = |hwnd: HWND, r: Rect| unsafe {
            let _ = MoveWindow(
                hwnd,
                (r.x * s) as i32,
                (r.y * s) as i32,
                (r.w * s) as i32,
                (r.h * s) as i32,
                true,
            );
        };
        let top = PICTURE + Style::Logo.line() + GAP / 2.0;
        place(self.text, Rect::new(PAD, top, inner, message_h));
        unsafe {
            let _ = InvalidateRect(Some(self.text), None, false);
        }
        let mut y = top + message_h + GAP;
        if shown(self.check) {
            let (label, h) = (text_of(self.check), Style::Body.line() + 4.0);
            let w = BOX + BOX_GAP + self.page.measure(&label, Text::new(Style::Body), f32::MAX).0 + 4.0;
            place(self.check, Rect::new((WIDTH - w) / 2.0, y, w, h));
            y += h + GAP;
        }
        let (primary, secondary) = (shown(self.primary), shown(self.secondary));
        let first = if primary && secondary {
            (inner - BUTTON_GAP) * PRIMARY_SHARE
        } else {
            inner
        };
        if primary {
            place(self.primary, Rect::new(PAD + inner - first, y, first, BUTTON_H));
        }
        if secondary {
            let w = if primary { inner - BUTTON_GAP - first } else { inner };
            place(self.secondary, Rect::new(PAD, y, w, BUTTON_H));
        }
        y += if primary || secondary { BUTTON_H + PAD } else { GAP };
        let style = WINDOW_STYLE(unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) } as u32);
        let (w, h) = outer(WIDTH, y, self.dpi, style);
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn paint(&mut self) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rect);
        }
        if !self
            .page
            .begin(self.hwnd, (rect.right as u32, rect.bottom as u32), self.dpi as f32)
        {
            return;
        }
        let c = self.colors;
        self.page.clear(c.background);
        guy::still(&self.page, (WIDTH / 2.0, PICTURE_MIDDLE), PICTURE_UNIT, &c);
        let logo_w = self.page.measure("emo", Text::new(Style::Logo), f32::MAX).0;
        self.page.text(
            "emo",
            Rect::new((WIDTH - logo_w) / 2.0, PICTURE, logo_w, Style::Logo.line()),
            Text::new(Style::Logo),
            c.glow(),
        );
        self.page.end();
    }

    /// Paints the words, which Windows asks for through `WM_DRAWITEM`.
    fn paint_message(&mut self, draw: &DRAWITEMSTRUCT) {
        let c = self.colors;
        let s = self.scale();
        let rect = draw.rcItem;
        let w = (rect.right - rect.left) as f32 / s;
        if !self.controls.begin_dc(draw.hDC, rect, self.dpi as f32) {
            return;
        }
        let color = if self.step == Step::Failed { c.error } else { c.text };
        self.controls.clear(c.background);
        self.controls.text(
            &self.message,
            Rect::new(0.0, 0.0, w, 400.0),
            MESSAGE,
            Paint::Solid(color),
        );
        self.controls.end();
    }

    /// Paints one of the controls, which Windows asks for through `NM_CUSTOMDRAW`.
    fn paint_control(&mut self, draw: &NMCUSTOMDRAW) {
        let c = self.colors;
        let s = self.scale();
        let rect = draw.rc;
        let r = Rect::new(
            0.0,
            0.0,
            (rect.right - rect.left) as f32 / s,
            (rect.bottom - rect.top) as f32 / s,
        );
        let state = draw.uItemState;
        let focused = state.contains(CDIS_FOCUS);
        let hwnd = draw.hdr.hwndFrom;
        let label = text_of(hwnd);
        if !self.controls.begin_dc(draw.hdc, rect, self.dpi as f32) {
            return;
        }
        let p = &self.controls;
        p.clear(c.background);
        let line = Style::Body.line();
        if hwnd == self.check {
            let ticked = unsafe { SendMessageW(hwnd, BM_GETCHECK, None, None) }.0 == 1;
            let box_ = Rect::new(1.0, (r.h - BOX) / 2.0, BOX, BOX);
            if ticked {
                p.fill(box_, BOX_RADIUS, c.raised(0.0));
                let (x, y) = (box_.x, box_.y);
                p.line((x + 4.0, y + 8.5), (x + 7.0, y + 11.5), c.on_glow, 1.8);
                p.line((x + 7.0, y + 11.5), (x + 12.5, y + 5.0), c.on_glow, 1.8);
            } else {
                p.fill(box_, BOX_RADIUS, Paint::Solid(c.panel));
                let edge = if state.contains(CDIS_HOT) { c.one } else { c.muted };
                p.border(box_, BOX_RADIUS, edge);
            }
            let text_r = Rect::new(BOX + BOX_GAP, (r.h - line) / 2.0, r.w - BOX - BOX_GAP, line);
            p.text(&label, text_r, Text::new(Style::Body), Paint::Solid(c.text));
            if focused {
                p.border(box_.inset(-FOCUS_GAP), BOX_RADIUS + FOCUS_GAP, c.one);
            }
        } else {
            let main = hwnd == self.primary;
            let pressed = state.contains(CDIS_SELECTED);
            let opacity = if state.contains(CDIS_DISABLED) {
                0.5
            } else if pressed {
                0.85
            } else {
                1.0
            };
            let body = r.inset(FOCUS_GAP + 1.0);
            if main {
                p.fill_faded(body, RADIUS, c.raised(state.contains(CDIS_HOT) as u8 as f32), opacity);
            } else {
                let ground = if state.contains(CDIS_HOT) {
                    c.button_lit
                } else {
                    c.panel
                };
                p.fill_faded(body, RADIUS, Paint::Solid(ground), opacity);
                if let Some(edge) = c.edge {
                    p.border(body, RADIUS, edge);
                }
            }
            let text = Text {
                align: Align::Center,
                ..Text::new(Style::BodyBold)
            };
            let color = if main { c.on_glow } else { c.text };
            p.text_faded(
                &label,
                Rect::new(0.0, (r.h - line) / 2.0, r.w, line),
                text,
                Paint::Solid(color),
                opacity,
            );
            if focused {
                p.border(r.inset(0.5), RADIUS + FOCUS_GAP, c.one);
            }
        }
        self.controls.end();
    }

    fn command(&mut self, id: i32) {
        match (id, self.step) {
            (ID_CHECK, _) => unsafe {
                let _ = InvalidateRect(Some(self.check), None, false);
            },
            (ID_PRIMARY, Step::Ask) => self.start(),
            (ID_PRIMARY, Step::Done) if self.mode == Mode::Install => {
                let _ = Command::new(install_dir().join(EXE)).spawn();
                self.close();
            }
            (ID_SECONDARY, Step::Ask | Step::Done | Step::Failed) => self.close(),
            _ => {}
        }
    }

    /// Closes the window after the message being handled.
    fn close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// Runs the install or uninstall on a thread; the window waits for `WM_DONE`.
    fn start(&mut self) {
        let ticked = unsafe { SendMessageW(self.check, BM_GETCHECK, None, None) }.0 == 1;
        let (mode, exe, hwnd) = (self.mode, self.exe, self.hwnd.0 as isize);
        self.show(Step::Working, String::new());
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let result = match mode {
                Mode::Install => install_files(exe, ticked),
                Mode::Uninstall => remove_files(ticked),
            };
            *RESULT.lock().unwrap() = Some(result);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as _)), WM_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn done(&mut self) {
        match RESULT.lock().unwrap().take() {
            Some(Ok(())) => self.show(Step::Done, String::new()),
            Some(Err(error)) => {
                let what = if self.mode == Mode::Install {
                    "install"
                } else {
                    "uninstall"
                };
                self.show(Step::Failed, format!("couldn't {what} emo: {error}"));
            }
            None => {}
        }
        if self.step == Step::Done && self.mode == Mode::Uninstall {
            // The folder, this exe included, goes once this window has closed.
            delete_later(&install_dir());
        }
        focus(if self.step == Step::Done && self.mode == Mode::Install {
            self.primary
        } else {
            self.secondary
        });
    }
}

/// Gives a control the keyboard, unless the end-to-end test runs the window while someone uses the PC.
fn focus(control: HWND) {
    if !crate::ui::under_test() {
        let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(control)) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = SETUP.with(|s| {
        let mut s = s.try_borrow_mut().ok()?;
        let setup = s.as_mut()?;
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe { BeginPaint(hwnd, &mut ps) };
                setup.paint();
                unsafe {
                    let _ = EndPaint(hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_NOTIFY => {
                let draw = unsafe { &*(lparam.0 as *const NMCUSTOMDRAW) };
                if draw.hdr.code == NM_CUSTOMDRAW && draw.dwDrawStage == CDDS_PREPAINT {
                    setup.paint_control(draw);
                    return Some(LRESULT(CDRF_SKIPDEFAULT as isize));
                }
                None
            }
            WM_DRAWITEM => {
                let draw = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
                if draw.hwndItem == setup.text {
                    setup.paint_message(draw);
                }
                Some(LRESULT(1))
            }
            WM_COMMAND => {
                setup.command((wparam.0 & 0xFFFF) as i32);
                Some(LRESULT(0))
            }
            WM_DONE => {
                setup.done();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                setup.dpi = (wparam.0 & 0xFFFF) as u32;
                setup.layout();
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                // Not while the work runs: it would be left half done.
                if setup.step != Step::Working {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    handled.unwrap_or_else(|| unsafe {
        // While the state is in use, the window's end still ends the message loop.
        if message == WM_DESTROY {
            PostQuitMessage(0);
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    })
}

// The work --------------------------------------------------------------------------------------

fn install_files(exe: &[u8], desktop: bool) -> Result<(), String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    close_running(&dir);
    let target = dir.join(EXE);
    // Written beside the target first. A running emo can be renamed, not replaced: the old file
    // moves aside, and emo's next start deletes it (update.rs, `sweep`).
    let new = crate::update::beside(&target, "new");
    std::fs::write(&new, exe).map_err(|e| format!("couldn't write emo.exe: {e}"))?;
    if target.exists() {
        let old = crate::update::beside(&target, "old");
        if let Err(e) = std::fs::rename(&target, &old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!("couldn't replace emo.exe: {e}"));
        }
    }
    std::fs::rename(&new, &target).map_err(|e| format!("couldn't place emo.exe: {e}"))?;
    let _ = std::fs::remove_file(dir.join(OLD_UNINSTALLER));
    shortcut(
        &shortcut_folder(&FOLDERID_Programs, "Programs")?.join(SHORTCUT),
        &target,
    )?;
    if desktop {
        shortcut(&shortcut_folder(&FOLDERID_Desktop, "Desktop")?.join(SHORTCUT), &target)?;
    }
    register(&dir, &target, exe.len());
    Ok(())
}

fn remove_files(delete_data: bool) -> Result<(), String> {
    let dir = install_dir();
    close_running(&dir);
    for (folder, test_name) in [(&FOLDERID_Programs, "Programs"), (&FOLDERID_Desktop, "Desktop")] {
        if let Ok(path) = shortcut_folder(folder, test_name) {
            let link = path.join(SHORTCUT);
            if points_into(&link, &dir) {
                let _ = std::fs::remove_file(link);
            }
        }
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(uninstall_key()));
    }
    if delete_data {
        let data = data_dir();
        if data.exists() {
            std::fs::remove_dir_all(&data).map_err(|e| format!("couldn't delete {}: {e}", data.display()))?;
        }
    }
    Ok(())
}

/// Asks every emo running from `dir` to close (it gives Spotify back as it does), and ends one that
/// hasn't after `CLOSE_WAIT`. Not this process: the uninstaller is emo.exe too.
fn close_running(dir: &Path) {
    for (hwnd, pid) in emo_windows() {
        if pid == std::process::id() || !process_path(pid).is_some_and(|p| p.starts_with(dir)) {
            continue;
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) {
                if WaitForSingleObject(process, CLOSE_WAIT.as_millis() as u32) != WAIT_OBJECT_0 {
                    let _ = TerminateProcess(process, 1);
                }
                let _ = CloseHandle(process);
            }
        }
    }
}

/// emo's main windows: (window, process id).
fn emo_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(lparam.0 as *mut Vec<(HWND, u32)>);
            let mut class = [0u16; 8];
            let length = GetClassNameW(hwnd, &mut class);
            if String::from_utf16_lossy(&class[..length as usize]) == "emo" {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                found.push((hwnd, pid));
            }
            true.into()
        }
    }
    let mut found = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    found
}

fn process_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        read.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
    }
}

fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, String> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).map_err(|e| e.to_string())?;
        let text = path.to_string().unwrap_or_default();
        CoTaskMemFree(Some(path.0 as *const _));
        Ok(PathBuf::from(text))
    }
}

/// Makes a shortcut at `link` to `target`.
fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
    let failed = |e: windows::core::Error| format!("couldn't make the shortcut {}: {e}", link.display());
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
        shell.SetPath(&HSTRING::from(target.as_os_str())).map_err(failed)?;
        if let Some(dir) = target.parent() {
            shell
                .SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))
                .map_err(failed)?;
        }
        shell.SetDescription(w!("emo")).map_err(failed)?;
        shell
            .SetIconLocation(&HSTRING::from(target.as_os_str()), 0)
            .map_err(failed)?;
        let file: IPersistFile = shell.cast().map_err(failed)?;
        file.Save(&HSTRING::from(link.as_os_str()), true).map_err(failed)
    }
}

/// Whether the shortcut at `link` opens something in `dir`.
fn points_into(link: &Path, dir: &Path) -> bool {
    unsafe {
        let Ok(shell) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return false;
        };
        let Ok(file) = shell.cast::<IPersistFile>() else {
            return false;
        };
        if file
            .Load(&HSTRING::from(link.as_os_str()), windows::Win32::System::Com::STGM_READ)
            .is_err()
        {
            return false;
        }
        let mut buffer = [0u16; 1024];
        if shell.GetPath(&mut buffer, std::ptr::null_mut(), 0).is_err() {
            return false;
        }
        let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Path::new(&String::from_utf16_lossy(&buffer[..length])).starts_with(dir)
    }
}

/// Writes emo's entry in Windows' installed apps, as Tauri's installer wrote it, with this
/// uninstaller.
fn register(dir: &Path, exe: &Path, size: usize) {
    let quoted = |p: &Path| format!("\"{}\"", p.display());
    let strings = [
        ("DisplayName", "emo".to_string()),
        ("DisplayIcon", quoted(exe)),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
        ("Publisher", "emo".to_string()),
        ("InstallLocation", quoted(dir)),
        ("UninstallString", format!("{} {UNINSTALL_FLAG}", quoted(exe))),
        ("MainBinaryName", EXE.to_string()),
    ];
    let key = HSTRING::from(uninstall_key());
    unsafe {
        for (name, value) in strings {
            let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                &HSTRING::from(name),
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            );
        }
        for (name, value) in [
            ("NoModify", 1u32),
            ("NoRepair", 1),
            ("EstimatedSize", (size / 1024) as u32),
        ] {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                &HSTRING::from(name),
                REG_DWORD.0,
                Some(&value as *const u32 as *const _),
                4,
            );
        }
    }
}

/// Deletes `dir` once this process has exited, with Windows' own command prompt, hidden: a running
/// exe can't delete itself.
fn delete_later(dir: &Path) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir = dir.display();
    let script = format!(
        "for /l %i in (1,1,{DELETE_TRIES}) do @(rd /s /q \"{dir}\" 2>nul & if exist \"{dir}\" (ping -n 2 127.0.0.1 >nul) else (exit))"
    );
    let _ = Command::new(crate::tools::system32("cmd.exe"))
        .raw_arg("/d /c")
        .raw_arg(script)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
