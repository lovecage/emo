//! The clock of the window's frames (docs/window.md, *Drawing*): while it's on, one message for each
//! picture Windows puts together, and never a second one before the first is handled.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_FRAME: u32 = WM_APP + 3;

/// The least time between two frames: a faster screen shows every second or third.
const LEAST: Duration = Duration::from_millis(12);
/// Windows' wait returned at once, as it does with no screen to wait for: this wait takes its place.
const TOO_SOON: Duration = Duration::from_millis(1);
const INSTEAD: Duration = Duration::from_millis(16);
/// The screen's refreshes until a frame is seen: Windows puts it on its picture at the next one, and
/// that picture is on the screen at the one after.
const SEEN_AFTER: f64 = 2.0;

/// A message is on its way or being handled.
static WAITING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Switch {
    on: Mutex<bool>,
    turned: Condvar,
}

pub struct Ticker(Arc<Switch>);

impl Ticker {
    /// A ticker for `hwnd`, off. Its thread sleeps until it's turned on.
    pub fn new(hwnd: HWND) -> Ticker {
        let switch = Arc::new(Switch::default());
        let (theirs, hwnd) = (switch.clone(), hwnd.0 as isize);
        std::thread::spawn(move || {
            let mut last = Instant::now();
            loop {
                drop(theirs.turned.wait_while(theirs.on.lock().unwrap(), |on| !*on).unwrap());
                let from = Instant::now();
                let waited = unsafe { DwmFlush() }.is_ok() && from.elapsed() >= TOO_SOON;
                if !waited {
                    std::thread::sleep(INSTEAD);
                }
                if last.elapsed() >= LEAST && !WAITING.swap(true, Ordering::SeqCst) {
                    last = Instant::now();
                    let hwnd = HWND(hwnd as _);
                    if unsafe { PostMessageW(Some(hwnd), WM_FRAME, WPARAM(0), LPARAM(0)) }.is_err() {
                        handled();
                    }
                }
            }
        });
        Ticker(switch)
    }

    pub fn turn(&self, on: bool) {
        *self.0.on.lock().unwrap() = on;
        self.0.turned.notify_one();
    }
}

/// Seconds until a frame drawn now is seen; 0 when Windows doesn't tell the screen's rate.
pub fn seen_in() -> f64 {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    if unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.is_err() {
        return 0.0;
    }
    let rate = info.rateRefresh;
    SEEN_AFTER * rate.uiDenominator as f64 / rate.uiNumerator.max(1) as f64
}

/// The window is done with its `WM_FRAME`.
pub fn handled() {
    WAITING.store(false, Ordering::SeqCst);
}
