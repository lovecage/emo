//! Drives a running emo through UI Automation, as a screen reader would (docs/testing.md). Starts
//! emo, runs one scenario, closes emo, and exits with 1 when a check failed.
//!
//!   cargo run --example e2e -- [--exe <emo.exe>] formats <file>...
//!   cargo run --example e2e -- [--exe <emo.exe>] play <file>
//!   cargo run --example e2e -- [--exe <emo.exe>] link <url>...
//!   cargo run --example e2e -- [--exe <emo.exe>] render <file> <speed> <reverb> [<out.mp3|out.wav>]
//!   cargo run --example e2e -- [--exe <emo.exe>] live [<seconds> [<speed>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] retab [<seconds> [<speed>]]
//!   cargo run --example e2e -- [--exe <emo.exe>] hold
//!   cargo run --example e2e -- [--exe <emo.exe>] cpu <file> <seconds>
//!   cargo run --example e2e -- [--exe <emo.exe>] tree
//!   cargo run --example e2e -- [--exe <emo.exe>] pose <file> <seconds>
//!   cargo run --example e2e -- setup <emo-setup.exe>
//!
//! The default exe is the debug build. A loaded song is heard until the test turns the song tab's
//! volume down, and the volume is put back as it was at the end. `link` also fails if a file is left
//! in `%TEMP%\emo`. `live` and `hold` need the Spotify app playing a song.

use std::io::BufRead;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{BOOL, BSTR, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationRangeValuePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_InvokePatternId,
    UIA_RangeValuePatternId, UIA_SelectionItemPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
    SendMessageW, SMTO_ABORTIFHUNG, WM_CHAR, WM_COMMAND, WM_GETTEXT, WM_NULL,
};

const DEFAULT_EXE: &str = "target/debug/emo.exe";
/// How long the test waits for something to show before it fails.
const WAIT: Duration = Duration::from_secs(20);
/// How long a link may take to load.
const LINK_WAIT: Duration = Duration::from_secs(300);
/// The rate emo's own sound is recorded at for `hold`.
const RECORD_RATE: u32 = 48_000;
/// How long `hold` holds emo's window thread.
const HOLD: Duration = Duration::from_secs(4);
/// A recorded sample below this is silence.
const SILENT: f32 = 1e-4;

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

struct Emo {
    child: Child,
    automation: IUIAutomation,
    window: IUIAutomationElement,
    hwnd: HWND,
    /// The lines emo printed (Spotify mode's jumps and joins).
    lines: Arc<Mutex<Vec<String>>>,
    /// The song tab's volume before the test, to put back.
    volume: Option<f64>,
}

impl Emo {
    fn start(exe: &str) -> Emo {
        let mut child = Command::new(exe)
            .env("EMO_E2E", "1")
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
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let hwnd = wait(|| window_of(child.id(), "emo")).expect("emo opens its window");
            std::thread::sleep(Duration::from_millis(300));
            let window = automation.ElementFromHandle(hwnd).unwrap();
            Emo {
                child,
                automation,
                window,
                hwnd,
                lines,
                volume: None,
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

    /// Sets an element's value: the link box's text, or the format.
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

    /// Turns the song tab's volume down, once a song is in, remembering it.
    fn quiet(&mut self) -> Result {
        if self.volume.is_none() {
            self.volume = Some(unsafe { self.range("volume")?.CurrentValue() }.map_err(|e| e.to_string())?);
            self.set("volume", 0.0)?;
        }
        Ok(())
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

    /// Types `file` into the open or save dialog's file name box and confirms it.
    fn fill_dialog(&self, boxes: &[&str], file: &Path) -> Result {
        let dialog = wait(|| window_of(self.child.id(), "#32770")).ok_or("no file dialog")?;
        unsafe {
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
            SendMessageW(box_, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            for unit in path.encode_utf16() {
                SendMessageW(box_, WM_CHAR, Some(WPARAM(unit as usize)), Some(LPARAM(1)));
            }
            // Only the path typed: anything else would save or open somewhere else.
            // Asked of the box itself: GetWindowText can't read another program's edit control.
            let mut text = [0u16; 1024];
            let length = SendMessageW(
                box_,
                WM_GETTEXT,
                Some(WPARAM(text.len())),
                Some(LPARAM(text.as_mut_ptr() as isize)),
            )
            .0 as usize;
            let typed = String::from_utf16_lossy(&text[..length]);
            if typed != path {
                let _ = PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0));
                return Err(format!("the file name box says {typed:?}, not the path"));
            }
            // The dialog's OK, as Enter in the file name box sends it.
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(1), LPARAM(0)).map_err(|e| e.to_string())?;
        }
        wait(|| window_of(self.child.id(), "#32770").is_none().then_some(()))
            .ok_or_else(|| "the file dialog stayed open".into())
    }

    /// In the spotify tab: when Spotify is paused, plays it with emo's play button, as a user would.
    /// Returns whether it did, so the test can pause it again and leave Spotify as it found it.
    fn start_spotify(&self) -> Result<bool> {
        let state = wait(|| Some(self.text("live-state")).filter(|s| !s.is_empty())).ok_or("spotify isn't open")?;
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
        if let Some(volume) = self.volume {
            let _ = self.set("volume", volume);
        }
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
                emo.quiet()?;
                println!("{name:<24} ok {}", emo.text("time"));
            }
        }
    }
    Ok(())
}

fn play(emo: &mut Emo, file: &str, checks: &mut Checks) -> Result {
    emo.open(&absolute(file)?)?;
    emo.quiet()?;
    std::thread::sleep(Duration::from_millis(1500));
    let time = emo.text("time");
    checks.check(
        emo.playing() && time.starts_with("0:01"),
        &format!("plays as soon as it opens: {time}"),
    );
    emo.set("speed", 0.5)?;
    // 1.5 s at 1x plus 2.4 s at 0.5x is 2.7 s of song, heard as 5.4 s: mid-second, so a small
    // startup delay doesn't flip the rounded display.
    std::thread::sleep(Duration::from_millis(2400));
    let time = emo.text("time");
    checks.check(
        time.starts_with("0:05"),
        &format!("at 0.5x, 1.5 s + 2.4 s shows as 0:05: {time}"),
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
        emo.set_value("link", url)?;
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
            emo.quiet()?;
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
    let [file, speed, reverb, rest @ ..] = args else {
        return Err("render <file> <speed> <reverb> [<out>]".into());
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
    emo.open(&absolute(file)?)?;
    emo.quiet()?;
    emo.invoke("play")?;
    emo.set("speed", speed.parse().map_err(|_| "speed")?)?;
    emo.set("reverb", reverb.parse().map_err(|_| "reverb")?)?;
    emo.set_value("format", format)?;
    emo.invoke("export")?;
    emo.fill_dialog(&["FileNameControlHost"], &out)?;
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
        "  {} at {speed}x, reverb {reverb}: rendered in {:.2} s, saved in {:.2} s, {size} bytes: {status}",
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

/// Opens the spotify tab at `speed` for `seconds`, then goes back to the song tab. Prints each jump
/// and join with what emo saw as it comes, what the tab shows when that changes, and how far behind
/// it is every 10 s. Slowed down, emo should pause and rewind Spotify to stay within its lead, and
/// join over the fades on the sound. Needs a Spotify app with a song; a paused one is played with
/// emo's button and paused again at the end. Prints no song names.
fn live(emo: &mut Emo, args: &[String], checks: &mut Checks) -> Result {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(8);
    let speed: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let printed = emo.lines.lock().unwrap().len();
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    emo.set("live-speed", speed)?;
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

/// Holds emo's window thread while the spotify tab plays at 1×, as a held title-bar button holds it,
/// and checks that emo's sound keeps playing: emo blocks its window thread on the test's message
/// (`WM_E2E_HOLD`, with `EMO_E2E` set). Needs a Spotify app with a song; a paused one is played and
/// paused again at the end.
fn hold(emo: &mut Emo, checks: &mut Checks) -> Result {
    use emo::live::capture::Capture;
    emo.select("tab-spotify")?;
    let started_spotify = emo.start_spotify()?;
    let capture = Capture::start(emo.child.id(), RECORD_RATE)?;
    // Records `seconds` of emo's own sound; returns the share of it that isn't silence.
    let record = |seconds: f64| -> f64 {
        let mut sound = Vec::new();
        let started = Instant::now();
        while started.elapsed().as_secs_f64() < seconds {
            capture.wait(20);
            let _ = capture.read(&mut sound);
        }
        let frames = sound.len() / 2;
        let heard = sound
            .chunks_exact(2)
            .filter(|f| f[0].abs() > SILENT || f[1].abs() > SILENT)
            .count();
        heard as f64 / (seconds * RECORD_RATE as f64).max(frames as f64).max(1.0)
    };
    wait(|| (record(0.5) > 0.5).then_some(())).ok_or("no sound came in: is Spotify playing?")?;
    let before = record(2.0);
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

/// Plays `file` slowed with reverb, quietly, for `seconds`, and prints the share of one core emo used.
fn cpu(emo: &mut Emo, args: &[String]) -> Result {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{FILETIME, HANDLE};
    use windows::Win32::System::Threading::GetProcessTimes;
    let seconds: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    emo.open(&absolute(&args[0])?)?;
    emo.quiet()?;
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
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap()
    };
    // Runs the setup window of `exe args`: optionally ticks the checkbox, presses `button`, waits for
    // the words `done`, and closes it.
    let drive = |exe: &Path, args: &[&str], tick: bool, button: &str, done: &str| -> Result {
        let mut child = Command::new(exe)
            .args(args)
            .env("EMO_SETUP_TEST", &root)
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
    let running = Command::new(&installed).spawn().map_err(|e| e.to_string())?;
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
        eprintln!("scenarios: formats, play, link, render, live, hold, tree, pose, setup");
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
        let mut emo = Emo::start(&exe);
        let result = match scenario.as_str() {
            "formats" => formats(&mut emo, rest),
            "play" => play(&mut emo, rest.first().map_or("", String::as_str), &mut checks),
            "link" => link(&mut emo, rest, &mut checks),
            "render" => render(&mut emo, rest, &mut checks),
            "live" => live(&mut emo, rest, &mut checks),
            "hold" => hold(&mut emo, &mut checks),
            "retab" => retab(&mut emo, rest, &mut checks),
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
                emo.open(&absolute(&rest[0])?)?;
                emo.quiet()?;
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
            // A song in, slowed with reverb and paused, held still for a screenshot.
            "pose" => (|| -> Result {
                emo.open(&absolute(&rest[0])?)?;
                emo.set("speed", 0.8)?;
                emo.set("reverb", 0.35)?;
                emo.invoke("play")?;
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
