//! Drives a running emo through UI Automation, as a screen reader would (docs/testing.md).
//!
//!   cargo run --example e2e -- [--exe <emo.exe>] tree
//!   cargo run --example e2e -- [--exe <emo.exe>] pose <file> <seconds>

use std::mem::ManuallyDrop;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows::core::{BOOL, BSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationRangeValuePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_InvokePatternId, UIA_RangeValuePatternId, UIA_SelectionItemPatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_COMMAND,
};

const DEFAULT_EXE: &str = "target/debug/emo.exe";
/// How long the test waits for something to show before it fails.
const WAIT: Duration = Duration::from_secs(20);

type Result<T = ()> = std::result::Result<T, String>;

struct Emo {
    child: Child,
    automation: IUIAutomation,
    window: IUIAutomationElement,
    hwnd: HWND,
}

impl Emo {
    fn start(exe: &str) -> Emo {
        let child = Command::new(exe).env("EMO_E2E", "1").spawn().expect("emo starts");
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
            }
        }
    }

    /// The element with an automation id, once it shows.
    fn find(&self, id: &str) -> Result<IUIAutomationElement> {
        self.find_in(&self.window, id)
    }

    fn find_in(&self, within: &IUIAutomationElement, id: &str) -> Result<IUIAutomationElement> {
        let condition = unsafe {
            self.automation
                .CreatePropertyCondition(UIA_AutomationIdPropertyId, &text_variant(id))
                .unwrap()
        };
        wait(|| unsafe { within.FindFirst(TreeScope_Descendants, &condition).ok() }).ok_or(format!("no element '{id}'"))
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

    /// A text's words, or "" while it isn't shown.
    fn text(&self, id: &str) -> String {
        let condition = unsafe {
            self.automation
                .CreatePropertyCondition(UIA_AutomationIdPropertyId, &text_variant(id))
                .unwrap()
        };
        unsafe {
            self.window
                .FindFirst(TreeScope_Descendants, &condition)
                .and_then(|e| e.CurrentName())
                .map(|n| n.to_string())
                .unwrap_or_default()
        }
    }

    /// Opens a file through the folder button or the drop zone and Windows' open dialog.
    fn open(&self, file: &Path) -> Result {
        let button = if self.text("title").is_empty() { "drop" } else { "open" };
        self.invoke(button)?;
        let dialog = wait(|| window_of(self.child.id(), "#32770")).ok_or("no open dialog")?;
        unsafe {
            let element = self.automation.ElementFromHandle(dialog).map_err(|e| e.to_string())?;
            // The file name box: an edit inside the combo box with the same id.
            let combo = self.find_in(&element, "1148")?;
            let edit = self.find_in(&combo, "1148").unwrap_or(combo);
            let name: IUIAutomationValuePattern = edit
                .GetCurrentPatternAs(UIA_ValuePatternId)
                .map_err(|e| e.to_string())?;
            let path = file.canonicalize().map_err(|e| e.to_string())?;
            let path = path.to_string_lossy().trim_start_matches(r"\\?\").to_string();
            name.SetValue(&BSTR::from(path)).map_err(|e| e.to_string())?;
            // The dialog's OK, as Enter in the file name box sends it.
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(1), LPARAM(0)).map_err(|e| e.to_string())?;
        }
        wait(|| window_of(self.child.id(), "#32770").is_none().then_some(())).ok_or("the open dialog stayed open")?;
        let stem = file.file_stem().unwrap().to_string_lossy().to_string();
        wait(|| (self.text("title") == stem).then_some(()))
            .ok_or_else(|| format!("{stem} didn't load: {}", self.text("status")))
    }

    fn tree(&self) {
        unsafe {
            let walker = self.automation.RawViewWalker().unwrap();
            show(&walker, &self.window, 0);
        }
    }

    fn close(mut self) {
        let _ = Command::new("taskkill")
            .args(["/pid", &self.child.id().to_string()])
            .output();
        if wait(|| self.child.try_wait().ok().flatten()).is_none() {
            let _ = self.child.kill();
        }
    }
}

/// Polls `f` until it gives something or `WAIT` has passed.
fn wait<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Some(found) = f() {
            return Some(found);
        }
        if started.elapsed() > WAIT {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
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

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut exe = DEFAULT_EXE.to_string();
    if args.first().map(String::as_str) == Some("--exe") {
        exe = args[1].clone();
        args.drain(..2);
    }
    let scenario = args.first().cloned().unwrap_or_default();
    let emo = Emo::start(&exe);
    let result: Result = match scenario.as_str() {
        "tree" => {
            emo.tree();
            Ok(())
        }
        "dialog" => (|| -> Result {
            emo.invoke("drop")?;
            let dialog = wait(|| window_of(emo.child.id(), "#32770")).ok_or("no open dialog")?;
            unsafe {
                let element = emo.automation.ElementFromHandle(dialog).unwrap();
                let walker = emo.automation.ControlViewWalker().unwrap();
                show(&walker, &element, 0);
            }
            Ok(())
        })(),
        // A song in, slowed with reverb and paused, held still for a screenshot.
        "pose" => (|| -> Result {
            emo.open(Path::new(&args[1]))?;
            emo.set("speed", 0.8)?;
            emo.set("reverb", 0.35)?;
            emo.invoke("play")?;
            println!("posed {}", emo.hwnd.0 as isize);
            std::thread::sleep(Duration::from_secs_f64(args[2].parse().unwrap_or(10.0)));
            Ok(())
        })(),
        _ => Err("usage: e2e [--exe <emo.exe>] tree | pose <file> <seconds>".into()),
    };
    let _ = emo.select("tab-song");
    emo.close();
    if let Err(error) = result {
        eprintln!("failed: {error}");
        std::process::exit(1);
    }
}
