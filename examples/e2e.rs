//! Drives a running emo through UI Automation, as a screen reader would (docs/testing.md). Starts
//! emo, runs one scenario, closes emo, and exits with 1 when a check failed.
//!
//!   cargo run --example e2e -- [--exe <emo.exe>] formats <file>...
//!   cargo run --example e2e -- [--exe <emo.exe>] play <file>
//!   cargo run --example e2e -- [--exe <emo.exe>] link <url>...
//!   cargo run --example e2e -- [--exe <emo.exe>] render <file> <speed> <reverb> <bass> [<out.mp3|out.wav>]
//!   cargo run --example e2e -- [--exe <emo.exe>] live [<seconds> [<speed>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] retab [<seconds> [<speed>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] hold
//!   cargo run --example e2e -- [--exe <emo.exe>] slider
//!   cargo run --example e2e -- [--exe <emo.exe>] drag
//!   cargo run --example e2e -- [--exe <emo.exe>] skip [<speed> [<folder for recordings>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] seekback [<speed> [<seconds after the pause>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] cpu <file> <seconds>
//!   cargo run --example e2e -- [--exe <emo.exe>] tree
//!   cargo run --example e2e -- [--exe <emo.exe>] pose <file> <seconds> [play]
//!   cargo run --example e2e -- setup <emo-setup.exe>
//!
//! The default exe is the debug build. The song tab's songs play at no volume. `link` also fails if
//! a file is left in `%TEMP%\emo`. `live`, `hold`, `slider` and `drag` need the Spotify app playing a song.

use std::io::BufRead;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{BOOL, BSTR, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as MediaSession,
    GlobalSystemMediaTransportControlsSessionManager as MediaManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as MediaStatus,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{PtInRect, ScreenToClient};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId,
    UIA_EditControlTypeId, UIA_InvokePatternId, UIA_RangeValuePatternId, UIA_SelectionItemPatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, PostMessageW, SendMessageTimeoutW, SendMessageW, SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST,
    SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_CHAR, WM_COMMAND, WM_GETTEXT,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_SETTEXT,
};

use emo::ui::second_monitor;

/// The spotify tab's volume while a scenario plays Spotify.
const LIVE_VOLUME: f64 = 0.1;
const DEFAULT_EXE: &str = "target/debug/emo.exe";
/// How long the test waits for something to show before it fails.
const WAIT: Duration = Duration::from_secs(20);
/// How long a link may take to load.
const LINK_WAIT: Duration = Duration::from_secs(300);
/// The rate emo's own sound is recorded at for `hold`.
const RECORD_RATE: u32 = 48_000;
/// How long `hold` holds emo's window thread.
const HOLD: Duration = Duration::from_secs(4);
/// A recorded sample below this share of the recording's loudest is silence: Spotify's own volume
/// may be low.
const SILENT: f32 = 1e-3;
/// How long `skip` watches after each skip.
const SKIP_WATCH: Duration = Duration::from_secs(10);
/// emo should drop the old song's sound within this of Spotify's report of a skip, and name the new
/// song within this of playing its sound.
const FOLLOW: Duration = Duration::from_millis(150);
/// `skip` moves Spotify this far before its song's end to watch it end on its own, in seconds: long
/// enough for emo to hold a few seconds of lead when slowed.
const SONG_END_FROM: f64 = 20.0;
/// emo should play Spotify's sound from 1 s into the new song within `1 s / speed` and this of the skip.
const SOUND_FOLLOW: f64 = 0.35;
/// How far `seekback` moves Spotify back, in seconds, and how long it watches after.
const SEEK_BACK: f64 = 15.0;
const SEEK_WATCH: Duration = Duration::from_secs(8);
/// Where in the song `slider` listens, in seconds, and for how long.
const SLIDER_SPOT: f64 = 40.0;
const SLIDER_LISTEN: Duration = Duration::from_millis(1500);

type Result<T = ()> = std::result::Result<T, String>;

/// Prints a check and remembers a failure.
struct Checks {
    failed: bool,
}

impl Checks {
    fn check(&mut self, ok: bool, text: &str) {
        println!("  {} {text}", if ok { "ok  " } else { "FAIL" });
        self.failed |= !ok;
    }
}

/// UI Automation, told to leave the keyboard where it is: by default it gives a control the focus
/// before it presses, selects or sets it.
fn automation() -> IUIAutomation {
    unsafe {
        let automation: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
        automation.SetAutoSetFocus(false).unwrap();
        automation.into()
    }
}

struct Emo {
    child: Child,
    automation: IUIAutomation,
    window: IUIAutomationElement,
    hwnd: HWND,
    /// The lines emo printed (Spotify mode's jumps and joins).
    lines: Arc<Mutex<Vec<String>>>,
}

impl Emo {
    /// Starts emo; with `song`, it opens that file at once.
    fn start(exe: &str, song: Option<&Path>) -> Emo {
        let mut child = Command::new(exe)
            .env("EMO_E2E", song.unwrap_or(Path::new("1")))
            .stdout(Stdio::piped())
            .spawn()
            .expect("emo starts");
        let lines = Arc::new(Mutex::new(Vec::new()));
        let out = child.stdout.take().unwrap();
        std::thread::spawn({
            let lines = lines.clone();
            move || {
                for line in std::io::BufReader::new(out).lines().map_while(|l| l.ok()) {
                    lines.lock().unwrap().push(line);
                }
            }
        });
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation = automation();
            let hwnd = wait(|| window_of(child.id(), "emo")).expect("emo opens its window");
            std::thread::sleep(Duration::from_millis(300));
            let window = automation.ElementFromHandle(hwnd).unwrap();
            Emo {
                child,
                automation,
                window,
                hwnd,
                lines,
            }
        }
    }

    fn element(&self, within: &IUIAutomationElement, id: &str) -> Option<IUIAutomationElement> {
        unsafe {
            let condition = self
                .automation
                .CreatePropertyCondition(UIA_AutomationIdPropertyId, &text_variant(id))
                .ok()?;
            within.FindFirst(TreeScope_Descendants, &condition).ok()
        }
    }

    /// The element with an automation id, once it shows.
    fn find(&self, id: &str) -> Result<IUIAutomationElement> {
        wait(|| self.element(&self.window, id)).ok_or(format!("no element '{id}'"))
    }

    fn invoke(&self, id: &str) -> Result {
        unsafe {
            let pattern: IUIAutomationInvokePattern = self
                .find(id)?
                .GetCurrentPatternAs(UIA_InvokePatternId)
                .map_err(|e| format!("{id} can't be pressed: {e}"))?;
            pattern.Invoke().map_err(|e| format!("pressing {id}: {e}"))
        }
    }

    fn select(&self, id: &str) -> Result {
        unsafe {
            let pattern: IUIAutomationSelectionItemPattern = self
                .find(id)?
                .GetCurrentPatternAs(UIA_SelectionItemPatternId)
                .map_err(|e| format!("{id} can't be selected: {e}"))?;
            pattern.Select().map_err(|e| format!("selecting {id}: {e}"))
        }
    }

    fn range(&self, id: &str) -> Result<IUIAutomationRangeValuePattern> {
        unsafe {
            self.find(id)?
                .GetCurrentPatternAs(UIA_RangeValuePatternId)
                .map_err(|e| format!("{id} isn't a slider: {e}"))
        }
    }

    /// Sets a slider, in the old page's units.
    fn set(&self, id: &str, value: f64) -> Result {
        unsafe {
            self.range(id)?
                .SetValue(value)
                .map_err(|e| format!("setting {id}: {e}"))
        }
    }

    /// Puts text in the link box, straight into the control: UI Automation would give it the focus,
    /// and with it the keys of whoever is typing elsewhere on the PC.
    fn set_link(&self, text: &str) -> Result {
        let text = HSTRING::from(text);
        unsafe {
            let edit = self
                .find("link")?
                .CurrentNativeWindowHandle()
                .map_err(|e| e.to_string())?;
            SendMessageW(edit, WM_SETTEXT, None, Some(LPARAM(text.as_ptr() as isize)));
        }
        Ok(())
    }

    /// Sets an element's value: the format.
    fn set_value(&self, id: &str, value: &str) -> Result {
        unsafe {
            let pattern: IUIAutomationValuePattern = self
                .find(id)?
                .GetCurrentPatternAs(UIA_ValuePatternId)
                .map_err(|e| format!("{id} has no value: {e}"))?;
            pattern
                .SetValue(&BSTR::from(value))
                .map_err(|e| format!("setting {id}: {e}"))
        }
    }

    /// A text's words, or "" while it isn't shown.
    fn text(&self, id: &str) -> String {
        self.element(&self.window, id)
            .and_then(|e| unsafe { e.CurrentName() }.ok())
            .map(|n| n.to_string())
            .unwrap_or_default()
    }

    fn shown(&self, id: &str) -> bool {
        self.element(&self.window, id).is_some()
    }

    /// Whether the song tab's song plays: its play button then reads "pause".
    fn playing(&self) -> bool {
        self.element(&self.window, "play")
            .and_then(|e| unsafe { e.CurrentName() }.ok())
            .is_some_and(|n| n == "pause")
    }

    /// Opens a file through the folder button or the drop zone and Windows' open dialog. Returns
    /// the status line's error when the file can't be read.
    fn open(&self, file: &Path) -> Result<Option<String>> {
        let button = if self.shown("drop") { "drop" } else { "open" };
        self.invoke(button)?;
        self.fill_dialog(&["1148"], file)?;
        let stem = file.file_stem().unwrap().to_string_lossy().to_string();
        let found = wait(|| {
            let status = self.text("status");
            if status.starts_with("emo can't read") {
                return Some(Some(status));
            }
            (self.text("title") == stem && status.is_empty()).then_some(None)
        });
        found.ok_or_else(|| format!("{stem} didn't load: {}", self.text("status")))
    }

    /// Types `file` into a file dialog and presses OK. Returns the name the dialog suggested.
    fn fill_dialog(&self, boxes: &[&str], file: &Path) -> Result<String> {
        let dialog = wait(|| window_of(self.child.id(), "#32770")).ok_or("no file dialog")?;
        let suggested = unsafe {
            let element = self.automation.ElementFromHandle(dialog).map_err(|e| e.to_string())?;
            // The file name box: a combo box with an edit inside.
            let combo = wait(|| boxes.iter().find_map(|id| self.element(&element, id))).ok_or("no file name box")?;
            let is_edit = self
                .automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &i32_variant(UIA_EditControlTypeId.0))
                .map_err(|e| e.to_string())?;
            let edit = combo.FindFirst(TreeScope_Descendants, &is_edit).unwrap_or(combo);
            // Typed, a character at a time: the save dialog ignores text set from outside.
            let mut box_ = edit.CurrentNativeWindowHandle().map_err(|e| e.to_string())?;
            if box_.is_invalid() {
                box_ = combo_edit(dialog).ok_or("no edit control in the file name box")?;
            }
            let path = file.to_string_lossy().trim_start_matches(r"\\?\").to_string();
            // Asked of the box itself: GetWindowText can't read another program's edit control.
            let read = || {
                let mut text = [0u16; 1024];
                let length = SendMessageW(
                    box_,
                    WM_GETTEXT,
                    Some(WPARAM(text.len())),
                    Some(LPARAM(text.as_mut_ptr() as isize)),
                )
                .0 as usize;
                String::from_utf16_lossy(&text[..length])
            };
            let suggested = read();
            SendMessageW(box_, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            for unit in path.encode_utf16() {
                SendMessageW(box_, WM_CHAR, Some(WPARAM(unit as usize)), Some(LPARAM(1)));
            }
            // Only the path typed: anything else would save or open somewhere else.
            let typed = read();
            if typed != path {
                let _ = PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0));
                return Err(format!("the file name box says {typed:?}, not the path"));
            }
            // The dialog's OK, as Enter in the file name box sends it.
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(1), LPARAM(0)).map_err(|e| e.to_string())?;
            suggested
        };
        wait(|| window_of(self.child.id(), "#32770").is_none().then_some(())).ok_or("the file dialog stayed open")?;
        Ok(suggested)
    }

    /// In the spotify tab: when Spotify is paused, plays it with emo's play button, as a user would.
    /// Returns whether it did, so the test can pause it again and leave Spotify as it found it.
    fn start_spotify(&self) -> Result<bool> {
        let state = wait(|| Some(self.text("live-state")).filter(|s| !s.is_empty())).ok_or("spotify isn't open")?;
        // Quiet, for whoever is at the PC.
        self.set("live-volume", LIVE_VOLUME)?;
        if state != "paused in spotify" {
            return Ok(false);
        }
        self.invoke("live-play")?;
        wait(|| (self.text("live-state") == "playing from spotify").then_some(())).ok_or("spotify didn't start")?;
        Ok(true)
    }

    /// emo's printed lines since `from`.
    fn lines_from(&self, from: usize) -> Vec<String> {
        self.lines.lock().unwrap().iter().skip(from).cloned().collect()
    }

    fn tree(&self) {
        unsafe {
            let walker = self.automation.RawViewWalker().unwrap();
            show(&walker, &self.window, 0);
        }
    }

    fn close(mut self) {
        let _ = self.select("tab-song");
        let _ = Command::new("taskkill")
            .args(["/pid", &self.child.id().to_string()])
            .output();
        if wait(|| self.child.try_wait().ok().flatten()).is_none() {
            let _ = self.child.kill();
        }
    }
}

/// Polls `f` until it gives something or `WAIT` has passed.
fn wait<T>(f: impl FnMut() -> Option<T>) -> Option<T> {
    wait_for(WAIT, f)
}

fn wait_for<T>(limit: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Some(found) = f() {
            return Some(found);
        }
        if started.elapsed() > limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn i32_variant(value: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: windows::Win32::System::Variant::VT_I4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: value },
            }),
        },
    }
}

fn text_variant(text: &str) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BSTR,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    bstrVal: ManuallyDrop::new(BSTR::from(text)),
                },
            }),
        },
    }
}

unsafe fn show(walker: &IUIAutomationTreeWalker, element: &IUIAutomationElement, depth: usize) {
    unsafe {
        let name = element.CurrentName().unwrap_or_default();
        let id = element.CurrentAutomationId().unwrap_or_default();
        let kind = element.CurrentControlType().map(|t| t.0).unwrap_or(0);
        println!("{}{kind} '{name}' id={id}", "  ".repeat(depth));
        let mut child = walker.GetFirstChildElement(element).ok();
        while let Some(c) = child {
            show(walker, &c, depth + 1);
            child = walker.GetNextSiblingElement(&c).ok();
        }
    }
}

/// The dialog's file name box as a Windows edit control: the edit inside its combo box.
fn combo_edit(dialog: HWND) -> Option<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(lparam.0 as *mut Option<HWND>);
            let class = |h: HWND| {
                let mut name = [0u16; 32];
                let length = GetClassNameW(h, &mut name);
                String::from_utf16_lossy(&name[..length as usize])
            };
            let parent = windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd).unwrap_or_default();
            if class(hwnd) == "Edit" && class(parent) == "ComboBox" && IsWindowVisible(hwnd).as_bool() {
                *found = Some(hwnd);
                return false.into();
            }
            true.into()
        }
    }
    let mut found = None;
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::EnumChildWindows(
            Some(dialog),
            Some(each),
            LPARAM(&mut found as *mut _ as isize),
        );
    }
    found
}

/// A visible top-level window of process `pid` with window class `class`.
fn window_of(pid: u32, class: &str) -> Option<HWND> {
    struct Search<'a> {
        pid: u32,
        class: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam.0 as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let mut name = [0u16; 32];
            let length = GetClassNameW(hwnd, &mut name);
            if pid == search.pid
                && IsWindowVisible(hwnd).as_bool()
                && String::from_utf16_lossy(&name[..length as usize]) == search.class
            {
                search.found = Some(hwnd);
                return false.into();
            }
            true.into()
        }
    }
    let mut search = Search {
        pid,
        class,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

fn absolute(file: &str) -> Result<PathBuf> {
    std::fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))
}

fn files_in(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| {
            let path = e.path();
            if path.is_dir() {
                files_in(&path)
            } else {
                1
            }
        })
        .sum()
}

// Scenarios ---------------------------------------------------------------------------------------

fn formats(emo: &mut Emo, files: &[String]) -> Result {
    for file in files {
        let path = absolute(file)?;
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        match emo.open(&path)? {
            Some(error) => println!("{name:<24} error: {error}"),
            None => {
                println!("{name:<24} ok {}", emo.text("time"));
            }
        }
    }
    Ok(())
}

fn play(emo: &mut Emo, checks: &mut Checks) -> Result {
    emo.find("play")?;
    std::thread::sleep(Duration::from_millis(1350));
    let time = emo.text("time");
    checks.check(
        emo.playing() && time.starts_with("0:01"),
        &format!("plays as soon as it opens: {time}"),
    );
    emo.set("speed", 0.5)?;
    // 1.35 s at 1x plus 2.4 s at 0.5x is 2.55 s of song, heard as 5.1 s: what emo takes to be found
    // doesn't flip the rounded display.
    std::thread::sleep(Duration::from_millis(2400));
    let time = emo.text("time");
    checks.check(
        time.starts_with("0:05"),
        &format!("at 0.5x, 1.35 s + 2.4 s shows as 0:05: {time}"),
    );
    emo.set("seek", 0.5)?;
    std::thread::sleep(Duration::from_millis(200));
    println!("  after seeking to half: {}", emo.text("time"));
    emo.invoke("play")?;
    let paused = emo.text("time");
    std::thread::sleep(Duration::from_millis(800));
    let later = emo.text("time");
    checks.check(
        !emo.playing() && later == paused,
        &format!("pause holds: {paused} -> {later}"),
    );
    Ok(())
}

fn link(emo: &mut Emo, urls: &[String], checks: &mut Checks) -> Result {
    let temp = std::env::temp_dir().join("emo");
    for url in urls {
        println!("{url}");
        emo.set_link(url)?;
        emo.invoke("load")?;
        let started = Instant::now();
        let mut last = String::new();
        let mut error = false;
        loop {
            let status = emo.text("status");
            let title = emo.text("title");
            let line = if !status.is_empty() {
                status.clone()
            } else if !title.is_empty() {
                format!("loaded \"{title}\" / {} {}", emo.text("subtitle"), emo.text("time"))
            } else {
                String::new()
            };
            if line != last {
                println!("  {:.1}s {line}", started.elapsed().as_secs_f64());
                last = line;
            }
            if status.starts_with("couldn't") || status.starts_with("emo can't") || status.starts_with("paste a link") {
                error = true;
                break;
            }
            if !title.is_empty() && status.is_empty() {
                break;
            }
            if started.elapsed() > LINK_WAIT {
                return Err("timed out".into());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if !error {
            std::thread::sleep(Duration::from_millis(1200));
            let time = emo.text("time");
            checks.check(
                emo.playing() && time.starts_with("0:01"),
                &format!("plays as soon as it loads: {time}"),
            );
            emo.invoke("play")?;
        }
        let left = files_in(&temp);
        checks.check(left == 0, &format!("no files left in %TEMP%\\emo ({left})"));
    }
    Ok(())
}

fn render(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let [file, speed, reverb, bass, rest @ ..] = args else {
        return Err("render <file> <speed> <reverb> <bass> [<out>]".into());
    };
    let out = match rest.first() {
        Some(out) => std::path::absolute(out).map_err(|e| e.to_string())?,
        None => std::env::temp_dir().join(format!("emo-render-{}.mp3", std::process::id())),
    };
    let format = if out.extension().is_some_and(|e| e == "wav") {
        "wav"
    } else {
        "mp3"
    };
    let _ = std::fs::remove_file(&out);
    emo.invoke("play")?;
    emo.set("speed", speed.parse().map_err(|_| "speed")?)?;
    emo.set("reverb", reverb.parse().map_err(|_| "reverb")?)?;
    emo.set("bass", bass.parse().map_err(|_| "bass")?)?;
    emo.set_value("format", format)?;
    emo.invoke("export")?;
    let suggested = emo.fill_dialog(&["FileNameControlHost"], &out)?;
    checks.check(suggested.starts_with("emo_"), &format!("suggests {suggested:?}"));
    let started = Instant::now();
    let mut rendered = None;
    let status = wait_for(Duration::from_secs(120), || {
        let status = emo.text("status");
        if status == "saving…" && rendered.is_none() {
            rendered = Some(started.elapsed());
        }
        (status.starts_with("saved") || status.starts_with("couldn't")).then_some(status)
    })
    .ok_or("the export didn't finish")?;
    let saved = started.elapsed();
    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!(
        "  {} at {speed}x, reverb {reverb}, bass {bass}: rendered in {:.2} s, saved in {:.2} s, {size} bytes: {status}",
        Path::new(file).file_name().unwrap().to_string_lossy(),
        rendered.unwrap_or(saved).as_secs_f64(),
        (saved - rendered.unwrap_or(saved)).as_secs_f64(),
    );
    checks.check(
        status.starts_with("saved") && size > 0,
        &format!("saved {}", out.display()),
    );
    if rest.is_empty() {
        let _ = std::fs::remove_file(&out);
    }
    Ok(())
}

/// Opens the spotify tab at `speed`, the bass boost at half, for `seconds`, then goes back to the
/// song tab. Prints each jump and join with what emo saw as it comes, what the tab shows when that
/// changes, and how far behind it is every 10 s. Slowed down, emo should pause and rewind Spotify to
/// stay within its lead, and join over the fades on the sound. Needs a Spotify app with a song; a
/// paused one is played with emo's button and paused again at the end. Prints no song names.
fn live(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(8);
    let speed: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let printed = emo.lines.lock().unwrap().len();
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    emo.set("live-speed", speed)?;
    emo.set("live-bass", 0.5)?;
    let (mut songs, mut paused, mut most) = (0, 0, 0.0f64);
    let (mut last_title, mut last_state, mut shown) = (String::new(), String::new(), String::new());
    let mut seen_lines = printed;
    let started = Instant::now();
    let mut behind = String::new();
    for tick in 1..=seconds * 10 {
        std::thread::sleep(Duration::from_millis(100));
        let title = emo.text("live-title");
        let state = emo.text("live-state");
        // Each song change, and each time the tab turns to "paused in spotify".
        if title != last_title && !last_title.is_empty() && !title.is_empty() {
            songs += 1;
        }
        if state == "paused in spotify" && last_state != state {
            paused += 1;
        }
        last_title = title.clone();
        last_state = state.clone();
        for line in emo.lines_from(seen_lines) {
            println!("  {:.1}s {line}", started.elapsed().as_secs_f64());
            seen_lines += 1;
        }
        if tick % 10 != 0 {
            continue;
        }
        let second = tick / 10;
        behind = emo.text("live-behind");
        most = most.max(behind.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0.0));
        let error = emo.text("live-error");
        let line = format!(
            "waiting: {}, now: {}, titled: {}, state: {state}, songs: {songs}, paused: {paused}, error: {error}",
            emo.shown("live-waiting"),
            emo.shown("live-play"),
            !title.is_empty(),
        );
        if line != shown || second % 10 == 0 {
            println!("  {second}s {line} {behind}");
        }
        shown = line;
        if !error.is_empty() {
            break;
        }
    }
    let lines: Vec<String> = emo.lines_from(printed);
    let count = |pattern: &str| lines.iter().filter(|l| l.contains(pattern)).count();
    let jumps = count("\"kind\":\"jump\"");
    checks.check(
        behind.ends_with(" s behind spotify") && behind.contains('.'),
        &format!("shows how far behind spotify: {behind}"),
    );
    // Nobody touches Spotify during the test, so emo should never see the user jump or pause.
    checks.check(jumps == 0, &format!("no jumps seen: {jumps}"));
    checks.check(paused == 0, &format!("never showed \"paused in spotify\": {paused}"));
    if speed < 1.0 {
        // Over silence a join by timing can't be heard; anywhere else it must match on the sound.
        let joins = |how: &str| count(&format!("\"how\":\"{how}\""));
        let (matched, silent, timed, plain) = (joins("matched"), joins("silent"), joins("timed"), joins("plain"));
        checks.check(
            matched + silent > 0 && timed + plain == 0,
            &format!("every join matched on the sound or fell in silence: matched {matched}, silent {silent}, timed {timed}, plain {plain}"),
        );
        checks.check(
            most < 8.0,
            &format!("stays within its lead: at most {most:.1} s behind"),
        );
    }
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    emo.select("tab-song")?;
    std::thread::sleep(Duration::from_millis(1500));
    Ok(())
}

/// The spotify tab at `speed` for `seconds`, the song tab for a moment, then the spotify tab again
/// for `seconds`: how far emo is behind Spotify must stay between 0 and `LIVE_LEAD_MAX` and a bit,
/// both times. 0.3.0 showed a negative lead and played garbled timing after this (reported
/// 2026-12-17). Needs a Spotify app with a song.
fn retab(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    const MOST: f64 = 8.0;
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(30);
    let speed: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.9);
    let mut started_spotify = false;
    for visit in 1..=2 {
        emo.select("tab-spotify")?;
        started_spotify |= emo.start_spotify()?;
        emo.set("live-speed", speed)?;
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        for second in 1..=seconds {
            std::thread::sleep(Duration::from_secs(1));
            let behind = emo.text("live-behind");
            let Some(value) = behind.split(' ').next().and_then(|n| n.parse::<f64>().ok()) else {
                continue;
            };
            low = low.min(value);
            high = high.max(value);
            if second % 10 == 0 {
                println!("  visit {visit}, {second}s: {behind}");
            }
        }
        checks.check(
            low >= 0.0 && high < MOST,
            &format!("visit {visit}: behind spotify stayed between {low:.1} and {high:.1} s"),
        );
        if visit == 1 {
            emo.select("tab-song")?;
            std::thread::sleep(Duration::from_secs(3));
        }
    }
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    emo.select("tab-song")?;
    std::thread::sleep(Duration::from_millis(1500));
    Ok(())
}

/// Spotify playing on another device, a phone say: the spotify tab at its slowest for `seconds`, then
/// left. emo must show it waits, and never pause or move Spotify. It presses nothing in Spotify, so
/// one that isn't playing elsewhere is refused.
fn away(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(40);
    let session = spotify_session()?;
    if !session_playing(&session) {
        return Err("spotify isn't playing".into());
    }
    emo.select("tab-spotify")?;
    emo.set("live-speed", 0.5)?;
    if wait(|| emo.shown("live-waiting").then_some(())).is_none() {
        return Err("emo plays spotify: it isn't on another device".into());
    }
    let title = session_title(&session);
    let spot = |session: &MediaSession| {
        session_report(session).map_or(0.0, |(position, reported)| {
            position + (now_utc() - reported) as f64 / 1e7
        })
    };
    let (first, started) = (spot(&session), Instant::now());
    let (mut paused, mut hidden, mut off) = (0, 0, 0.0f64);
    let mut watch = |seconds: u64| {
        for _ in 0..seconds * 10 {
            std::thread::sleep(Duration::from_millis(100));
            paused += !session_playing(&session) as u32;
            if session_title(&session) == title {
                off = off.max((spot(&session) - first - started.elapsed().as_secs_f64()).abs());
            }
        }
    };
    for _ in 0..seconds {
        watch(1);
        hidden += !emo.shown("live-waiting") as u32;
    }
    emo.select("tab-song")?;
    watch(3);
    checks.check(paused == 0, &format!("spotify never paused: {paused} of the readings"));
    checks.check(off < 1.0, &format!("spotify never moved: at most {off:.2} s off"));
    checks.check(hidden == 0, &format!("emo waited throughout: {hidden} s it didn't"));
    Ok(())
}

/// Spotify's media session, the one a keyboard's media keys reach.
fn spotify_session() -> Result<MediaSession> {
    let manager = MediaManager::RequestAsync()
        .and_then(|op| op.join())
        .map_err(|e| e.to_string())?;
    let sessions = manager.GetSessions().map_err(|e| e.to_string())?;
    (0..sessions.Size().map_err(|e| e.to_string())?)
        .filter_map(|i| sessions.GetAt(i).ok())
        .find(|s| {
            s.SourceAppUserModelId()
                .is_ok_and(|id| id.to_string().to_ascii_lowercase().contains("spotify"))
        })
        .ok_or_else(|| "spotify has no media session: is it open?".into())
}

fn session_title(session: &MediaSession) -> String {
    session
        .TryGetMediaPropertiesAsync()
        .and_then(|op| op.join())
        .and_then(|p| p.Title())
        .map(|t| t.to_string())
        .unwrap_or_default()
}

fn session_playing(session: &MediaSession) -> bool {
    session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .is_ok_and(|status| status == MediaStatus::Playing)
}

/// Spotify's last position report: (position in seconds, when it was made in `DateTime` units).
fn session_report(session: &MediaSession) -> Option<(f64, i64)> {
    let timeline = session.GetTimelineProperties().ok()?;
    Some((
        timeline.Position().ok()?.Duration as f64 / 1e7,
        timeline.LastUpdatedTime().ok()?.UniversalTime,
    ))
}

/// Now, in `DateTime` units: 100 ns since 1601, UTC.
fn now_utc() -> i64 {
    let time = unsafe { GetSystemTimePreciseAsFileTime() };
    ((time.dwHighDateTime as i64) << 32) | time.dwLowDateTime as i64
}

/// Now, on the clock capture packets are stamped with: the performance counter in 100 ns units.
fn clock() -> u64 {
    let (mut count, mut frequency) = (0i64, 1i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (count as u128 * 10_000_000 / frequency.max(1) as u128) as u64
}

/// One process tree's sound, recorded in mono, with each packet's recording time.
struct Recording {
    capture: emo::live::capture::Capture,
    sound: Vec<f32>,
    /// Each packet's first sample and its recording time (`clock` units).
    stamps: Vec<(usize, u64)>,
}

impl Recording {
    fn start(pid: u32) -> Result<Recording> {
        Ok(Recording {
            capture: emo::live::capture::Capture::start(pid, RECORD_RATE)?,
            sound: Vec::new(),
            stamps: Vec::new(),
        })
    }

    /// Takes in what has been recorded since the last call.
    fn pump(&mut self) {
        let mut chunk = Vec::new();
        let Ok(packets) = self.capture.read(&mut chunk) else {
            return;
        };
        let mut at = self.sound.len();
        for (frames, recorded) in packets {
            self.stamps.push((at, recorded));
            at += frames;
        }
        self.sound.extend(chunk.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5));
    }

    /// The sample recorded at `time`.
    fn index(&self, time: u64) -> Option<usize> {
        let &(at, recorded) = self.stamps.iter().rev().find(|(_, r)| *r <= time)?;
        Some(at + ((time - recorded) * RECORD_RATE as u64 / 10_000_000) as usize)
    }

    /// When sample `index` was recorded.
    fn time(&self, index: usize) -> Option<u64> {
        let &(at, recorded) = self.stamps.iter().rev().find(|(a, _)| *a <= index)?;
        Some(recorded + (index - at) as u64 * 10_000_000 / RECORD_RATE as u64)
    }

    /// The level in dB of each `step` seconds from `from` for `seconds`, as one line.
    fn levels(&self, from: u64, seconds: f64, step: f64) -> String {
        let n = (step * RECORD_RATE as f64) as usize;
        let mut line = Vec::new();
        for k in 0..(seconds / step) as usize {
            let at = from + (k as f64 * step * 1e7) as u64;
            let Some(i) = self.index(at).filter(|i| i + n <= self.sound.len()) else {
                break;
            };
            let power = self.sound[i..i + n].iter().map(|s| s * s).sum::<f32>() / n as f32;
            line.push(format!("{:.0}", 10.0 * power.max(1e-20).log10()));
        }
        line.join(" ")
    }
}

/// Writes mono sound at `RECORD_RATE` as a 32-bit float WAV file.
fn write_wav(path: &Path, sound: &[f32]) -> Result {
    let data = (sound.len() * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    for (value, size) in [
        (16, 4),
        (3, 2),
        (1, 2),
        (RECORD_RATE, 4),
        (RECORD_RATE * 4, 4),
        (4, 2),
        (32, 2),
    ] {
        bytes.extend_from_slice(&u32::to_le_bytes(value)[..size]);
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for sample in sound {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where `reference`, Spotify's sound, plays in `heard`, emo's, at `speed`, from sample `from` on:
/// the sample and the normalized correlation there. emo plays Spotify's sample `n·speed` as its
/// sample `n`, so the reference is stretched the same way; both are averaged in fours to search fast.
fn find_in(heard: &[f32], from: usize, reference: &[f32], speed: f64) -> Option<(usize, f64)> {
    const STEP: usize = 4;
    let stretched: Vec<f32> = (0..(reference.len() as f64 / speed) as usize - 1)
        .map(|n| {
            let x = n as f64 * speed;
            let (i, f) = (x as usize, (x - x.floor()) as f32);
            reference[i] * (1.0 - f) + reference[(i + 1).min(reference.len() - 1)] * f
        })
        .collect();
    let shrink = |s: &[f32]| -> Vec<f64> {
        s.chunks_exact(STEP)
            .map(|c| c.iter().map(|&v| v as f64).sum::<f64>() / STEP as f64)
            .collect()
    };
    let wanted = shrink(&stretched);
    let pool = shrink(heard.get(from..)?);
    let n = wanted.len();
    if n == 0 || pool.len() < n {
        return None;
    }
    let wanted_energy = wanted.iter().map(|v| v * v).sum::<f64>().sqrt();
    let mut prefix = vec![0.0; pool.len() + 1];
    for (i, v) in pool.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v * v;
    }
    let mut best = (0, f64::MIN);
    for lag in 0..=pool.len() - n {
        let dot: f64 = wanted.iter().zip(&pool[lag..lag + n]).map(|(a, b)| a * b).sum();
        let energy = (prefix[lag + n] - prefix[lag]).sqrt() * wanted_energy;
        let score = if energy > 0.0 { dot / energy } else { 0.0 };
        if score > best.1 {
            best = (lag, score);
        }
    }
    Some((from + best.0 * STEP, best.1))
}

/// How Spotify moves to another song in `time_change`.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// Next, pressed through Spotify's media session as a media key does.
    Next,
    /// The song ends on its own within the watch.
    End,
}

/// Times how emo follows Spotify to another song: when Spotify reports the new song and its position
/// (by polling and by its events), when emo's tab shows the new title, whether emo reports a jump,
/// and where Spotify's sound from around the change plays in emo's own sound.
fn time_change(
    emo: &Emo,
    session: &MediaSession,
    spotify: &mut Recording,
    heard: &mut Recording,
    speed: f64,
    change: Change,
    save: Option<PathBuf>,
    checks: &mut Checks,
) -> Result {
    let fired = Arc::new(Mutex::new(Vec::<(&str, Instant)>::new()));
    let note = |name: &'static str| {
        let fired = fired.clone();
        move || fired.lock().unwrap().push((name, Instant::now()))
    };
    let tokens = {
        let (media, timeline, playback) = (note("media"), note("timeline"), note("playback"));
        (
            session
                .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| Ok(media())))
                .map_err(|e| e.to_string())?,
            session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| Ok(timeline())))
                .map_err(|e| e.to_string())?,
            session
                .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| Ok(playback())))
                .map_err(|e| e.to_string())?,
        )
    };
    let old_title = session_title(session);
    let old_emo_title = emo.text("live-title");
    let old_report = session_report(session);
    let behind = emo.text("live-behind");
    let was_playing = session_playing(session);
    let printed = emo.lines.lock().unwrap().len();
    spotify.pump();
    heard.pump();

    let (started, at_clock, at_utc) = (Instant::now(), clock(), now_utc());
    if change == Change::Next {
        session
            .TrySkipNextAsync()
            .and_then(|op| op.join())
            .map_err(|e| e.to_string())?;
    }
    let pressed = started.elapsed();
    let since = |t: Instant| format!("+{:.2} s", (t - started).as_secs_f64());
    let (mut title_at, mut report, mut emo_title_at, mut jump_at) = (None, None, None, None);
    let mut playing_after = Vec::new();
    let (mut behinds, mut next_behind) = (Vec::new(), Duration::ZERO);
    while started.elapsed() < SKIP_WATCH {
        if started.elapsed() >= next_behind {
            behinds.push(emo.text("live-behind").split(' ').next().unwrap_or("").to_string());
            next_behind += Duration::from_millis(250);
        }
        spotify.pump();
        heard.pump();
        let now = Instant::now();
        if title_at.is_none() && session_title(session) != old_title {
            title_at = Some(now);
        }
        if report.is_none() {
            // The new song's first report, at its start.
            if let Some(new) = session_report(session).filter(|r| Some(*r) != old_report && r.0 < 1.0) {
                report = Some((now, new));
            }
        }
        if emo_title_at.is_none() && emo.text("live-title") != old_emo_title {
            emo_title_at = Some(now);
        }
        if jump_at.is_none() && emo.lines_from(printed).iter().any(|l| l.contains("\"kind\":\"jump\"")) {
            jump_at = Some(now);
        }
        let playing = session_playing(session);
        if playing_after.last().map(|(p, _)| *p) != Some(playing) {
            playing_after.push((playing, now));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = session.RemoveMediaPropertiesChanged(tokens.0);
    let _ = session.RemoveTimelinePropertiesChanged(tokens.1);
    let _ = session.RemovePlaybackInfoChanged(tokens.2);

    let shown = |t: Option<Instant>| t.map_or("never".to_string(), since);
    println!(
        "  {} while spotify {} and emo {behind}; times from {} ({:.2} s)",
        if change == Change::Next {
            "skipped"
        } else {
            "a song ended"
        },
        if was_playing { "played" } else { "was paused" },
        if change == Change::Next {
            "the skip"
        } else {
            "the watch's start"
        },
        pressed.as_secs_f64()
    );
    let mut events: Vec<String> = Vec::new();
    for (name, at) in fired.lock().unwrap().iter() {
        events.push(format!("{name} {}", since(*at)));
    }
    println!("    spotify's events: {}", events.join(", "));
    println!(
        "    spotify, polled: title {}, playing {}",
        shown(title_at),
        playing_after
            .iter()
            .map(|(p, t)| format!("{p} {}", since(*t)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    // The new song began, by Spotify's report, `position` before the report was made.
    let began = report.map(|(seen, (position, reported))| {
        let utc = reported - (position * 1e7) as i64;
        println!(
            "    spotify's position report seen {}: {position:.2} s, made {:+.2} s, so the song began {:+.2} s",
            since(seen),
            (reported - at_utc) as f64 / 1e7,
            (utc - at_utc) as f64 / 1e7,
        );
        (at_clock as i64 + (utc - at_utc)) as u64
    });
    println!("    emo: title {}, jump {}", shown(emo_title_at), shown(jump_at));
    println!("    emo behind spotify, each 0.25 s: {}", behinds.join(" "));
    if let Some(path) = save {
        let span = |r: &Recording| {
            let from = r.index(at_clock - 10_000_000).unwrap_or(0);
            r.sound[from.min(r.sound.len())..].to_vec()
        };
        write_wav(&path.with_extension("spotify.wav"), &span(spotify))?;
        write_wav(&path.with_extension("emo.wav"), &span(heard))?;
        println!(
            "    saved from -1 s: {}",
            path.with_extension("{spotify,emo}.wav").display()
        );
    }
    for line in emo.lines_from(printed) {
        println!("    emo printed: {line}");
    }
    println!(
        "    spotify's sound, dB each 20 ms from -0.2 s: {}",
        spotify.levels(at_clock - 2_000_000, 1.2, 0.02)
    );
    println!(
        "    emo's sound, dB each 100 ms from -0.5 s: {}",
        heard.levels(at_clock - 5_000_000, SKIP_WATCH.as_secs_f64(), 0.1)
    );
    // Where pieces of Spotify's sound from around the change play in emo's.
    let start = began.unwrap_or(at_clock);
    let from = heard.index(at_clock).unwrap_or(0);
    let mut found = Vec::new();
    let mut heard_at = Vec::new();
    for offset in [-2.0, -0.6, 0.3, 1.0, 2.0, 4.0] {
        let piece_at = (start as i64 + (offset * 1e7) as i64) as u64;
        let Some(i) = spotify.index(piece_at) else { continue };
        let Some(piece) = spotify.sound.get(i..i + RECORD_RATE as usize / 4) else {
            continue;
        };
        let level = 10.0
            * (piece.iter().map(|s| s * s).sum::<f32>() / piece.len() as f32)
                .max(1e-20)
                .log10();
        match find_in(&heard.sound, from, piece, speed) {
            Some((j, score)) => {
                let when = heard.time(j).map_or(f64::NAN, |t| (t as f64 - at_clock as f64) / 1e7);
                found.push(format!("{offset:+.1} s ({level:.0} dB) at {when:+.2} s ({score:.2})"));
                if score >= 0.9 {
                    heard_at.push((offset, when));
                }
            }
            None => found.push(format!("{offset:+.1} s: not enough sound")),
        }
    }
    println!(
        "    spotify's sound from the new song's start, heard in emo: {}",
        found.join(", ")
    );
    // Where emo began playing the new song: by the first piece of it found, at `speed`.
    let began_heard = heard_at
        .iter()
        .find(|(offset, _)| *offset > 0.0)
        .map(|(offset, when)| when - offset / speed);
    let title_shown = emo_title_at.map(|t| (t - started).as_secs_f64());
    println!(
        "    emo began playing the new song at {}",
        began_heard.map_or("?".to_string(), |b| format!("{b:+.2} s"))
    );
    let title_check = format!(
        "emo's title changes within {} s of the new song's sound in emo",
        FOLLOW.as_secs_f64()
    );
    if title_at.is_none() {
        // A queue of one song: Spotify starts the same song again.
        println!("  n/a  {title_check}: spotify stayed on the same song");
    } else {
        checks.check(
            matches!((title_shown, began_heard), (Some(t), Some(b)) if (t - b).abs() <= FOLLOW.as_secs_f64()),
            &title_check,
        );
    }
    let first = |name: &str| fired.lock().unwrap().iter().find(|(n, _)| *n == name).map(|(_, t)| *t);
    let follows = |done: Option<Instant>, said: Option<Instant>| matches!((done, said), (Some(done), Some(said)) if done.saturating_duration_since(said) <= FOLLOW);
    match change {
        Change::Next => {
            checks.check(
                follows(jump_at, first("timeline").or(report.map(|(seen, _)| seen))),
                &format!(
                    "emo drops the old song's sound within {} s of spotify's report",
                    FOLLOW.as_secs_f64()
                ),
            );
            let due = 1.0 / speed + SOUND_FOLLOW;
            checks.check(
                heard_at.iter().any(|&(offset, when)| offset == 1.0 && when <= due),
                &format!("emo plays the new song's sound from 1 s in by {due:.2} s after the skip"),
            );
        }
        Change::End => {
            checks.check(jump_at.is_none(), "no jump at a song's own end");
        }
    }
    Ok(())
}

/// Records both sounds while waiting for `ready`, up to `limit`. Returns whether it came.
fn record_until(spotify: &mut Recording, heard: &mut Recording, limit: Duration, ready: &dyn Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        spotify.pump();
        heard.pump();
        if ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Skips to Spotify's next song while the spotify tab plays at `speed`, and times how emo follows
/// (`time_change`). Slowed down, it skips once while Spotify plays and once while emo holds it paused
/// for its lead. Then it watches a song end on its own, and goes back to the song Spotify was on, at
/// its spot. Needs a Spotify app with
/// a song; a paused one is played with emo's button and paused again at the end. Prints no song names.
fn skip(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let speed: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let save = |n: usize| args.get(1).map(|folder| Path::new(folder).join(format!("skip-{n}")));
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    emo.set("live-speed", speed)?;
    let session = spotify_session()?;
    let first_title = session_title(&session);
    let first_spot =
        session_report(&session).map(|(position, reported)| position + (now_utc() - reported) as f64 / 1e7);
    let pid = emo::live::spotify_pid().ok_or("spotify makes no sound")?;
    let mut spotify = Recording::start(pid)?;
    let mut heard = Recording::start(emo.child.id())?;
    let lead = |emo: &Emo| {
        emo.text("live-behind")
            .split(' ')
            .next()
            .and_then(|n| n.parse::<f64>().ok())
    };
    // While Spotify plays, slowed with some lead held.
    let ready = record_until(&mut spotify, &mut heard, Duration::from_secs(30), &|| {
        session_playing(&session) && lead(emo).is_some_and(|l| speed >= 1.0 || l >= 2.0)
    });
    if !ready {
        return Err("spotify didn't play with a lead".into());
    }
    if speed >= 1.0 {
        record_until(&mut spotify, &mut heard, Duration::from_secs(3), &|| false);
    }
    time_change(
        emo,
        &session,
        &mut spotify,
        &mut heard,
        speed,
        Change::Next,
        save(1),
        checks,
    )?;
    if speed < 1.0 {
        // While emo holds Spotify paused for its lead: Spotify paused, the tab still playing.
        let ready = record_until(&mut spotify, &mut heard, Duration::from_secs(60), &|| {
            !session_playing(&session) && emo.text("live-state") == "playing from spotify"
        });
        if ready {
            record_until(&mut spotify, &mut heard, Duration::from_millis(500), &|| false);
            time_change(
                emo,
                &session,
                &mut spotify,
                &mut heard,
                speed,
                Change::Next,
                save(2),
                checks,
            )?;
        } else {
            println!("  emo never paused spotify for its lead");
        }
    }
    // A song ending on its own: Spotify is moved to `SONG_END_FROM` before its end, and the watch
    // starts a few seconds before the end.
    let end = session
        .GetTimelineProperties()
        .and_then(|t| t.EndTime())
        .map_or(0.0, |d| d.Duration as f64 / 1e7);
    if end > SONG_END_FROM + 5.0 {
        session
            .TryChangePlaybackPositionAsync(((end - SONG_END_FROM) * 1e7) as i64)
            .and_then(|op| op.join())
            .map_err(|e| e.to_string())?;
        record_until(
            &mut spotify,
            &mut heard,
            Duration::from_secs_f64(SONG_END_FROM - 3.0),
            &|| false,
        );
        time_change(
            emo,
            &session,
            &mut spotify,
            &mut heard,
            speed,
            Change::End,
            save(3),
            checks,
        )?;
    } else {
        println!("  spotify's song is too short to watch its end");
    }
    // Back to the song Spotify was on: "previous" restarts a song, and goes back from its start.
    for _ in 0..12 {
        if session_title(&session) == first_title {
            break;
        }
        let _ = session.TrySkipPreviousAsync().and_then(|op| op.join());
        let before = Instant::now();
        while before.elapsed() < Duration::from_millis(1500) && session_title(&session) != first_title {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if session_title(&session) == first_title {
        if let Some(spot) = first_spot {
            let _ = session
                .TryChangePlaybackPositionAsync((spot * 1e7) as i64)
                .and_then(|op| op.join());
        }
        println!("  spotify is back on its song");
    } else {
        println!("  spotify didn't go back to its song");
    }
    std::thread::sleep(Duration::from_secs(1));
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    emo.select("tab-song")?;
    std::thread::sleep(Duration::from_millis(1500));
    Ok(())
}

/// Moves Spotify `SEEK_BACK` back while emo holds it paused for its lead at `speed`, `after` seconds
/// after Spotify reports the pause (1.2 by default, past emo's rewind), as a seek in
/// Spotify's window does, and checks that emo drops what it holds, Spotify plays again, and emo plays
/// on. Needs a Spotify app with a song at least `SEEK_BACK` in; a paused one is played with emo's
/// button and paused again at the end.
fn seekback(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let speed: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(0.8);
    let after: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.2);
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    emo.set("live-speed", speed)?;
    let session = spotify_session()?;
    let pid = emo::live::spotify_pid().ok_or("spotify makes no sound")?;
    let mut spotify = Recording::start(pid)?;
    let mut heard = Recording::start(emo.child.id())?;
    // emo's own pause: Spotify paused, the tab still playing. Then emo's rewind, within a second.
    let paused = record_until(&mut spotify, &mut heard, Duration::from_secs(60), &|| {
        !session_playing(&session) && emo.text("live-state") == "playing from spotify"
    });
    if !paused {
        return Err("emo never paused spotify for its lead".into());
    }
    record_until(&mut spotify, &mut heard, Duration::from_secs_f64(after), &|| false);
    let (position, _) = session_report(&session).ok_or("spotify reports no position")?;
    if position < SEEK_BACK + 2.0 {
        return Err(format!("spotify is only {position:.1} s into its song"));
    }
    let printed = emo.lines.lock().unwrap().len();
    let started = Instant::now();
    session
        .TryChangePlaybackPositionAsync(((position - SEEK_BACK) * 1e7) as i64)
        .and_then(|op| op.join())
        .map_err(|e| e.to_string())?;
    let (mut jump_at, mut playing_at) = (None, None);
    while started.elapsed() < SEEK_WATCH {
        spotify.pump();
        heard.pump();
        if jump_at.is_none() && emo.lines_from(printed).iter().any(|l| l.contains("\"kind\":\"jump\"")) {
            jump_at = Some(started.elapsed());
        }
        if playing_at.is_none() && session_playing(&session) {
            playing_at = Some(started.elapsed());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let shown = |t: Option<Duration>| t.map_or("never".to_string(), |t| format!("+{:.2} s", t.as_secs_f64()));
    println!(
        "  moved spotify from {position:.1} s back {SEEK_BACK} s during emo's pause: jump {}, spotify playing {}",
        shown(jump_at),
        shown(playing_at)
    );
    for line in emo.lines_from(printed) {
        println!("    emo printed: {line}");
    }
    // emo's sound over the watch's last seconds.
    let last = clock() - 3 * 10_000_000;
    let from = heard.index(last).unwrap_or(heard.sound.len());
    let tail = &heard.sound[from.min(heard.sound.len())..];
    let silent = silent_below(&heard.sound);
    let share = tail.iter().filter(|s| s.abs() > silent).count() as f64 / tail.len().max(1) as f64;
    println!(
        "    emo's sound, dB each 250 ms: {}",
        heard.levels(
            clock() - SEEK_WATCH.as_nanos() as u64 / 100,
            SEEK_WATCH.as_secs_f64(),
            0.25
        )
    );
    checks.check(jump_at.is_some(), "emo drops what it held");
    checks.check(
        playing_at.is_some_and(|t| t < Duration::from_secs(2)),
        "spotify plays again within 2 s",
    );
    checks.check(
        share > 0.5,
        &format!("emo plays on at the end ({share:.2} of it not silence)"),
    );
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    Ok(())
}

/// The level under which a sample of `sound` is silence.
fn silent_below(sound: &[f32]) -> f32 {
    SILENT * sound.iter().fold(0.0, |peak: f32, s| peak.max(s.abs()))
}

/// Holds emo's window thread while the spotify tab plays at 1×, as a held title-bar button holds it,
/// and checks that emo's sound keeps playing: emo blocks its window thread on the test's message
/// (`WM_E2E_HOLD`, with `EMO_E2E` set). Needs a Spotify app with a song; a paused one is played and
/// paused again at the end.
fn hold(emo: &mut Emo, checks: &mut Checks) -> Result {
    use emo::live::capture::Capture;
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    let capture = Capture::start(emo.child.id(), RECORD_RATE)?;
    // Records `seconds` of emo's own sound; returns the share of it that isn't silence, and how loud
    // it is.
    let listen = |seconds: f64| -> (f64, f64) {
        let mut sound = Vec::new();
        let started = Instant::now();
        while started.elapsed().as_secs_f64() < seconds {
            capture.wait(20);
            let _ = capture.read(&mut sound);
        }
        let frames = sound.len() / 2;
        let silent = silent_below(&sound);
        let heard = sound
            .chunks_exact(2)
            .filter(|f| f[0].abs() > silent || f[1].abs() > silent)
            .count();
        let power: f64 = sound.iter().map(|v| (*v as f64).powi(2)).sum();
        (
            heard as f64 / (seconds * RECORD_RATE as f64).max(frames as f64).max(1.0),
            (power / sound.len().max(1) as f64).sqrt(),
        )
    };
    let record = |seconds: f64| listen(seconds).0;
    wait(|| (record(0.5) > 0.5).then_some(())).ok_or("no sound came in: is Spotify playing?")?;
    let before = record(2.0);
    // The volume is squared, so half of it is a quarter as loud.
    let loud = listen(1.5).1;
    emo.set("live-volume", LIVE_VOLUME / 2.0)?;
    record(0.2);
    let quiet = listen(1.5).1;
    emo.set("live-volume", LIVE_VOLUME)?;
    println!("  half the volume is {:.2} as loud at once", quiet / loud);
    checks.check(
        (0.12..0.5).contains(&(quiet / loud)),
        "the volume slider is heard at once",
    );
    // `WM_E2E_HOLD` (WM_APP + 9): emo's window thread sleeps through the recording.
    unsafe {
        let _ = PostMessageW(Some(emo.hwnd), 0x8000 + 9, WPARAM(HOLD.as_millis() as usize), LPARAM(0));
    }
    std::thread::sleep(Duration::from_millis(500));
    let answered = unsafe {
        let mut result = 0usize;
        SendMessageTimeoutW(
            emo.hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut result),
        )
        .0 != 0
    };
    checks.check(!answered, "emo's window thread is held");
    let held = record(2.0);
    println!("  share of emo's sound that isn't silence: {before:.2} before the hold, {held:.2} while held");
    checks.check(
        held > before * 0.9,
        "sound keeps playing while the window thread is held",
    );
    // Answers again once the hold is over.
    wait_for(HOLD, || (!emo.text("live-state").is_empty()).then_some(()));
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    Ok(())
}

/// Moves Spotify's own volume slider while the spotify tab plays at 1× and checks that emo plays the
/// same few seconds of the song just as loud each time. Needs a Spotify app with a song and its window
/// open, which shows in front meanwhile, without the keyboard: a minimised one may take minutes to follow.
/// Puts the slider back, to the nearest tenth, and the song and the window where they were.
fn slider(emo: &mut Emo, checks: &mut Checks) -> Result {
    use emo::live::slider::Slider;
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    let session = spotify_session()?;
    let (spot, _) = session_report(&session).ok_or("spotify reports no position")?;
    let mut slider = Slider::new(None).map_err(|e| e.to_string())?;
    let was = wait(|| slider.read()).ok_or("spotify shows no volume slider: is its window hidden?")?;
    let (window, _) = slider.bar().ok_or("spotify's volume slider went away")?;
    let _front = InFront::new(window)?;
    std::thread::sleep(Duration::from_millis(700));
    let mut move_to = |place: f64| -> Result {
        slider.set(place);
        wait(|| slider.read().filter(|read| (read - place).abs() < 0.06))
            .map(|_| ())
            .ok_or(format!("the slider isn't at {place}"))
    };
    let result = same_loudness(emo, checks, &session, &[0.4, 0.9, 0.2, 0.6], &mut move_to);
    let back = move_to((was * 10.0).round() / 10.0);
    seek(&session, spot)?;
    result?;
    back?;
    pause_again(emo, started_spotify)
}

/// `slider` with a pointer (`Pointer`), at places between the tenths Spotify gives, which emo works out
/// from the pointer; then one drag, printing how loud emo is during it.
fn drag(emo: &mut Emo, checks: &mut Checks) -> Result {
    use emo::live::slider::Slider;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    let session = spotify_session()?;
    let (spot, _) = session_report(&session).ok_or("spotify reports no position")?;
    let mut slider = Slider::new(None).map_err(|e| e.to_string())?;
    let was = wait(|| slider.read()).ok_or("spotify shows no volume slider: is its window hidden?")?;
    let (window, _) = slider.bar().ok_or("spotify's volume slider went away")?;
    let _front = InFront::new(window)?;
    std::thread::sleep(Duration::from_millis(700));
    slider.read();
    let (_, bar) = slider.bar().ok_or("spotify's volume slider went away")?;
    let width = (bar.right - bar.left) as f64;
    let y = (bar.top + bar.bottom) / 2;
    let x = |place: f64| bar.left + (place * width).round() as i32;
    let mut pointer = Pointer {
        emo: emo.hwnd,
        spotify: window,
        held: false,
    };
    let mut click = |place: f64| -> Result {
        pointer.to(x(place), y)?;
        std::thread::sleep(Duration::from_millis(80));
        pointer.press(true, x(place), y)?;
        std::thread::sleep(Duration::from_millis(80));
        pointer.press(false, x(place), y)?;
        std::thread::sleep(Duration::from_millis(60));
        pointer.to(x(0.5), y - 200)
    };
    let mut result = same_loudness(emo, checks, &session, &[0.355, 0.85, 0.16, 0.645], &mut click);
    if result.is_ok() {
        result = (|| {
            let mut heard = Recording::start(emo.child.id())?;
            let mut listen = |during: &mut dyn FnMut(f64) -> Result| -> Result<Vec<f32>> {
                seek(&session, SLIDER_SPOT)?;
                std::thread::sleep(Duration::from_millis(600));
                heard.pump();
                let from = heard.sound.len();
                let started = Instant::now();
                while started.elapsed() < Duration::from_millis(2600) {
                    during(started.elapsed().as_secs_f64())?;
                    heard.pump();
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(heard.sound[from..].to_vec())
            };
            let still = listen(&mut |_| Ok(()))?;
            let mut held = false;
            let dragged = listen(&mut |at| {
                // From 0.645 to 0.2 within half a second.
                let share = ((at - 1.0) / 0.5).clamp(0.0, 1.0);
                if at < 1.0 || (share == 1.0 && !held) {
                    return Ok(());
                }
                let x = x(0.645 + (0.2 - 0.645) * share);
                pointer.to(x, y)?;
                if held == (share < 1.0) {
                    return Ok(());
                }
                held = share < 1.0;
                pointer.press(held, x, y)
            })?;
            let rate = RECORD_RATE as usize;
            let step = rate / 50;
            // Where a stretch from before the drag plays in the other recording.
            let piece = &still[rate / 2..rate * 7 / 10];
            let lag = (0..rate * 9 / 10 - piece.len())
                .map(|lag| {
                    let there = &dragged[lag..lag + piece.len()];
                    let (mut both, mut power) = (0.0f64, 1e-30f64);
                    for i in (0..piece.len()).step_by(5) {
                        both += piece[i] as f64 * there[i] as f64;
                        power += (there[i] as f64).powi(2);
                    }
                    (lag, both / power.sqrt())
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(0, |(lag, _)| lag);
            let shift = lag as i64 - (rate / 2) as i64;
            let power = |sound: &[f32]| sound.iter().map(|s| (*s as f64).powi(2)).sum::<f64>().max(1e-30);
            let off: Vec<f64> = (0..)
                .map(|n| rate * 9 / 10 + n * step)
                .take_while(|at| at + step < still.len() && (*at as i64 + shift) as usize + step < dragged.len())
                .map(|at| {
                    let there = (at as i64 + shift) as usize;
                    10.0 * (power(&dragged[there..there + step]) / power(&still[at..at + step])).log10()
                })
                .collect();
            let shown: Vec<String> = off.iter().map(|db| format!("{db:+.0}")).collect();
            println!("  emo during a drag, dB off each 20 ms: {}", shown.join(" "));
            let after = &off[off.len().saturating_sub(10)..];
            checks.check(
                after.iter().all(|db| db.abs() < 1.0),
                "emo is as loud after the drag as before",
            );
            let bumped = off.iter().filter(|db| db.abs() > 3.0).count() as f64 * 0.02;
            checks.check(
                bumped < 0.4,
                &format!("more than 3 dB off for {bumped:.2} s of a 0.5 s drag"),
            );
            Ok(())
        })();
    }
    slider.set((was * 10.0).round() / 10.0);
    std::thread::sleep(Duration::from_millis(600));
    println!("  spotify's slider was at {was:.3}; it reads {:?} now", slider.read());
    seek(&session, spot)?;
    result?;
    pause_again(emo, started_spotify)
}

/// Checks that emo plays `SLIDER_LISTEN` of the song from `SLIDER_SPOT` as loud with Spotify's slider at
/// each of `places`, and once more with the tab closed and opened again: emo's own volume changes to fit
/// then.
fn same_loudness(
    emo: &Emo,
    checks: &mut Checks,
    session: &MediaSession,
    places: &[f64],
    move_to: &mut dyn FnMut(f64) -> Result,
) -> Result {
    let pid = emo::live::spotify_pid().ok_or("spotify makes no sound")?;
    let mut spotify = Recording::start(pid)?;
    let mut heard = Recording::start(emo.child.id())?;
    let mut levels = Vec::new();
    let mut listen = |what: String| -> Result {
        seek(session, SLIDER_SPOT)?;
        std::thread::sleep(Duration::from_millis(1200));
        let from = clock();
        record_until(&mut spotify, &mut heard, SLIDER_LISTEN, &|| false);
        let loudness = |recording: &Recording| {
            let sound = &recording.sound[recording.index(from).unwrap_or(0)..];
            let power: f64 = sound.iter().map(|s| (*s as f64).powi(2)).sum();
            10.0 * (power / sound.len().max(1) as f64).max(1e-20).log10()
        };
        let (spotifys, emos) = (loudness(&spotify), loudness(&heard));
        println!("  {what}: spotify {spotifys:.1} dB, emo {emos:.1} dB");
        levels.push((spotifys, emos));
        Ok(())
    };
    for place in places {
        move_to(*place)?;
        listen(format!("slider at {place:.3}"))?;
    }
    emo.select("tab-song")?;
    std::thread::sleep(Duration::from_millis(500));
    emo.select("tab-spotify")?;
    wait(|| (emo.text("live-state") == "playing from spotify").then_some(())).ok_or("emo doesn't play on")?;
    listen("the tab reopened".to_string())?;
    let spread = |of: fn(&(f64, f64)) -> f64| {
        let (low, high) = levels
            .iter()
            .map(of)
            .fold((f64::MAX, f64::MIN), |(low, high), l| (low.min(l), high.max(l)));
        high - low
    };
    checks.check(spread(|l| l.0) > 20.0, "spotify's own sound follows its slider");
    let emos = spread(|l| l.1);
    checks.check(
        emos < 1.0,
        &format!("emo stays as loud ({emos:.2} dB between its loudest and quietest)"),
    );
    Ok(())
}

fn seek(session: &MediaSession, position: f64) -> Result {
    session
        .TryChangePlaybackPositionAsync((position * 1e7) as i64)
        .and_then(|op| op.join())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Pauses Spotify again when the test had played it.
fn pause_again(emo: &Emo, started_spotify: bool) -> Result {
    if started_spotify {
        emo.invoke("live-play")?;
        wait(|| (emo.text("live-state") == "paused in spotify").then_some(())).ok_or("spotify didn't pause")?;
    }
    Ok(())
}

/// A pointer of the test's own, given to emo and to Spotify's window, so nobody's mouse is taken.
struct Pointer {
    emo: HWND,
    spotify: HWND,
    held: bool,
}

impl Pointer {
    fn to(&self, x: i32, y: i32) -> Result {
        self.send(WM_MOUSEMOVE, x, y)
    }

    fn press(&mut self, down: bool, x: i32, y: i32) -> Result {
        self.held = down;
        self.send(if down { WM_LBUTTONDOWN } else { WM_LBUTTONUP }, x, y)
    }

    fn send(&self, message: u32, x: i32, y: i32) -> Result {
        let place = |x: i32, y: i32| LPARAM(((y << 16) | (x & 0xffff)) as isize);
        let held = WPARAM(self.held as usize);
        let mut within = POINT { x, y };
        unsafe {
            // `WM_E2E_POINTER` (WM_APP + 10).
            PostMessageW(Some(self.emo), 0x8000 + 10, held, place(x, y))
                .and_then(|_| ScreenToClient(self.spotify, &mut within).ok())
                // 1 is `MK_LBUTTON`.
                .and_then(|_| PostMessageW(Some(self.spotify), message, held, place(within.x, within.y)))
                .map_err(|e| e.to_string())
        }
    }
}

/// Keeps a window in front, on the second monitor if there is one, until dropped, then puts it back
/// where it was, behind the window in use before. It never gets the keyboard, so a minimised one is
/// refused: Spotify takes the keyboard when it's brought back.
struct InFront {
    window: HWND,
    /// Where it was, if it had to move.
    moved: Option<RECT>,
    in_use: HWND,
}

impl InFront {
    fn new(window: HWND) -> Result<InFront> {
        let mut front = unsafe {
            if IsIconic(window).as_bool() {
                return Err("spotify's window is minimised: open it first".into());
            }
            InFront {
                window,
                moved: None,
                in_use: GetForegroundWindow(),
            }
        };
        let mut at = RECT::default();
        unsafe { GetWindowRect(window, &mut at) }.map_err(|e| e.to_string())?;
        if let Some(area) = second_monitor().filter(|area| !unsafe { PtInRect(area, middle(&at)) }.as_bool()) {
            front.moved = Some(at);
            put(window, area.left, area.top);
        }
        front.place(HWND_TOPMOST);
        Ok(front)
    }

    fn place(&self, after: HWND) {
        let _ = unsafe {
            SetWindowPos(
                self.window,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }
}

impl Drop for InFront {
    fn drop(&mut self) {
        self.place(HWND_NOTOPMOST);
        if let Some(at) = self.moved {
            put(self.window, at.left, at.top);
        }
        if self.in_use != self.window {
            self.place(self.in_use);
        }
    }
}

fn middle(at: &RECT) -> POINT {
    POINT {
        x: (at.left + at.right) / 2,
        y: (at.top + at.bottom) / 2,
    }
}

/// Moves a window without giving it the keyboard.
fn put(window: HWND, x: i32, y: i32) {
    let _ = unsafe { SetWindowPos(window, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Plays `file` slowed with reverb, quietly, for `seconds`, and prints the share of one core emo used.
fn cpu(emo: &mut Emo, args: &[String]) -> Result {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{FILETIME, HANDLE};
    use windows::Win32::System::Threading::GetProcessTimes;
    let seconds: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    emo.find("play")?;
    emo.set("speed", 0.8)?;
    emo.set("reverb", 0.35)?;
    let busy = || -> f64 {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe {
            let _ = GetProcessTimes(
                HANDLE(emo.child.as_raw_handle()),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            );
        }
        let time = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        time(kernel) + time(user)
    };
    std::thread::sleep(Duration::from_secs(1));
    let (start, wall) = (busy(), Instant::now());
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let used = busy() - start;
    let share = used / wall.elapsed().as_secs_f64() * 100.0;
    println!("  playing at 0.8x with 35% reverb, the window drawing: {share:.1}% of one core");
    Ok(())
}

/// The setup program and the uninstaller, in a test folder (`EMO_SETUP_TEST`): install, install
/// again over a running emo, uninstall with the data.
fn setup(setup_exe: &Path, checks: &mut Checks) -> Result {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    use windows::Win32::UI::Accessibility::{IUIAutomationTogglePattern, UIA_NamePropertyId, UIA_TogglePatternId};
    let root = std::env::temp_dir().join(format!("emo-setup-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let installed = root.join("emo").join("emo.exe");
    let key = HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\emo-test");
    let registry = |name: &str| -> Option<String> {
        let mut buffer = [0u16; 512];
        let mut size = (buffer.len() * 2) as u32;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
        }
        let length = buffer.iter().position(|&c| c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..length]))
    };
    let automation: IUIAutomation = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        automation()
    };
    // Runs the setup window of `exe args`: optionally ticks the checkbox, presses `button`, waits for
    // the words `done`, and closes it.
    let drive = |exe: &Path, args: &[&str], tick: bool, button: &str, done: &str| -> Result {
        let mut child = Command::new(exe)
            .args(args)
            .env("EMO_SETUP_TEST", &root)
            .env("EMO_E2E", "1")
            .spawn()
            .map_err(|e| e.to_string())?;
        let hwnd = wait(|| window_of(child.id(), "emo setup")).ok_or("no setup window")?;
        unsafe {
            let window = automation.ElementFromHandle(hwnd).map_err(|e| e.to_string())?;
            let by = |property, value: &str| -> Option<IUIAutomationElement> {
                let condition = automation
                    .CreatePropertyCondition(property, &text_variant(value))
                    .ok()?;
                window.FindFirst(TreeScope_Descendants, &condition).ok()
            };
            if tick {
                let check = wait(|| by(UIA_AutomationIdPropertyId, "3")).ok_or("no checkbox")?;
                let toggle: IUIAutomationTogglePattern = check
                    .GetCurrentPatternAs(UIA_TogglePatternId)
                    .map_err(|e| e.to_string())?;
                toggle.Toggle().map_err(|e| e.to_string())?;
            }
            let press: IUIAutomationInvokePattern = wait(|| by(UIA_NamePropertyId, button))
                .ok_or(format!("no {button} button"))?
                .GetCurrentPatternAs(UIA_InvokePatternId)
                .map_err(|e| e.to_string())?;
            press.Invoke().map_err(|e| e.to_string())?;
            wait(|| by(UIA_NamePropertyId, done)).ok_or(format!("didn't say \"{done}\""))?;
            let close: IUIAutomationInvokePattern = by(UIA_NamePropertyId, "close")
                .ok_or("no close button")?
                .GetCurrentPatternAs(UIA_InvokePatternId)
                .map_err(|e| e.to_string())?;
            close.Invoke().map_err(|e| e.to_string())?;
        }
        wait(|| child.try_wait().ok().flatten()).ok_or("the setup window didn't close")?;
        Ok(())
    };

    drive(
        setup_exe,
        &[],
        false,
        "install",
        "emo is installed. it's in the start menu.",
    )?;
    checks.check(installed.exists(), "emo.exe is in place");
    checks.check(
        root.join("Programs").join("emo.lnk").exists(),
        "the start menu shortcut",
    );
    checks.check(root.join("Desktop").join("emo.lnk").exists(), "the desktop shortcut");
    let uninstall = registry("UninstallString").unwrap_or_default();
    checks.check(
        uninstall == format!("\"{}\" --uninstall", installed.display()),
        &format!("the uninstall entry: {uninstall}"),
    );
    checks.check(
        registry("DisplayVersion").as_deref() == Some(env!("CARGO_PKG_VERSION")),
        "the version",
    );

    // Again, with the installed emo open: it closes and its exe is replaced.
    let running = Command::new(&installed)
        .env("EMO_E2E", "1")
        .spawn()
        .map_err(|e| e.to_string())?;
    wait(|| window_of(running.id(), "emo")).ok_or("the installed emo didn't open")?;
    drive(
        setup_exe,
        &[],
        false,
        "install",
        "emo is installed. it's in the start menu.",
    )?;
    checks.check(window_of(running.id(), "emo").is_none(), "the running emo was closed");
    checks.check(installed.exists(), "emo.exe is in place again");

    let data = root.join("app.emo");
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    std::fs::write(data.join("volume"), "0.5").map_err(|e| e.to_string())?;
    drive(&installed, &["--uninstall"], true, "uninstall", "emo is uninstalled.")?;
    let gone = wait(|| (!root.join("emo").exists()).then_some(())).is_some();
    checks.check(gone, "the install folder is gone");
    checks.check(
        !root.join("Programs").join("emo.lnk").exists(),
        "the start menu shortcut is gone",
    );
    checks.check(
        !root.join("Desktop").join("emo.lnk").exists(),
        "the desktop shortcut is gone",
    );
    checks.check(registry("UninstallString").is_none(), "the uninstall entry is gone");
    checks.check(!data.exists(), "emo's data is gone");
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut exe = DEFAULT_EXE.to_string();
    if args.first().map(String::as_str) == Some("--exe") {
        exe = args[1].clone();
        args.drain(..2);
    }
    let Some(scenario) = args.first().cloned() else {
        eprintln!(
            "scenarios: formats, play, link, render, live, retab, away, hold, slider, drag, skip, seekback, cpu, tree, pose, setup"
        );
        std::process::exit(2);
    };
    let rest = &args[1..];
    let mut checks = Checks { failed: false };
    let result = if scenario == "setup" {
        setup(
            Path::new(rest.first().map_or("target/debug/emo-setup.exe", String::as_str)),
            &mut checks,
        )
    } else {
        // The song comes in without the open dialog, which could take the keyboard from whoever is at
        // the PC. `formats` tests the dialog.
        let song = rest
            .first()
            .filter(|_| ["play", "render", "cpu", "pose", "save-dialog"].contains(&scenario.as_str()))
            .and_then(|file| absolute(file).ok());
        let mut emo = Emo::start(&exe, song.as_deref());
        let result = match scenario.as_str() {
            "formats" => formats(&mut emo, rest),
            "play" => play(&mut emo, &mut checks),
            "link" => link(&mut emo, rest, &mut checks),
            "render" => render(&mut emo, rest, &mut checks),
            "live" => live(&mut emo, rest, &mut checks),
            "hold" => hold(&mut emo, &mut checks),
            "slider" => slider(&mut emo, &mut checks),
            "drag" => drag(&mut emo, &mut checks),
            "retab" => retab(&mut emo, rest, &mut checks),
            "away" => away(&mut emo, rest, &mut checks),
            "skip" => skip(&mut emo, rest, &mut checks),
            "seekback" => seekback(&mut emo, rest, &mut checks),
            "cpu" => cpu(&mut emo, rest),
            // The spotify tab, held still for a screenshot.
            "pose-spotify" => (|| -> Result {
                emo.select("tab-spotify")?;
                wait(|| (!emo.text("live-state").is_empty() || emo.shown("live-waiting")).then_some(()))
                    .ok_or("the spotify tab shows nothing")?;
                std::thread::sleep(Duration::from_millis(800));
                println!("posed {}", emo.hwnd.0 as isize);
                std::thread::sleep(Duration::from_secs_f64(
                    rest.first().and_then(|s| s.parse().ok()).unwrap_or(5.0),
                ));
                Ok(())
            })(),
            // The save dialog's elements, then cancelled.
            "save-dialog" => (|| -> Result {
                emo.invoke("play")?;
                emo.invoke("export")?;
                let dialog = wait(|| window_of(emo.child.id(), "#32770")).ok_or("no save dialog")?;
                unsafe {
                    let element = emo.automation.ElementFromHandle(dialog).map_err(|e| e.to_string())?;
                    let walker = emo.automation.ControlViewWalker().map_err(|e| e.to_string())?;
                    show(&walker, &element, 0);
                    let _ = PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0));
                }
                Ok(())
            })(),
            "tree" => {
                emo.tree();
                Ok(())
            }
            // A song in, slowed with reverb, for a screenshot: paused, or playing with `play`.
            "pose" => (|| -> Result {
                emo.find("play")?;
                emo.set("speed", 0.8)?;
                emo.set("reverb", 0.35)?;
                if rest.get(2).is_none() {
                    emo.invoke("play")?;
                }
                println!("posed {}", emo.hwnd.0 as isize);
                std::thread::sleep(Duration::from_secs_f64(rest[1].parse().unwrap_or(10.0)));
                Ok(())
            })(),
            other => Err(format!("no scenario '{other}'")),
        };
        emo.close();
        result
    };
    if let Err(error) = result {
        eprintln!("failed: {error}");
        std::process::exit(1);
    }
    std::process::exit(if checks.failed { 1 } else { 0 });
}
