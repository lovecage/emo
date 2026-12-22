//! What the end-to-end test (`examples/e2e.rs`) gets with `EMO_E2E` set: Spotify mode's jumps and
//! joins printed as JSON, one a line, on emo's standard output, `WM_E2E_HOLD`, which blocks the
//! window's thread for a while, `WM_E2E_POINTER`, a pointer of the test's own, a song tab that starts
//! at no volume, and a window that opens on the second monitor, without taking the keyboard from
//! whoever is using the PC. A file named in `EMO_E2E` is opened at once.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::live;

/// How far into the second monitor the test's window opens.
const MARGIN: i32 = 40;

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("EMO_E2E").is_some())
}

/// The song to open at once.
pub fn song() -> Option<PathBuf> {
    std::env::var_os("EMO_E2E")
        .map(PathBuf::from)
        .filter(|file| file.is_file())
}

/// Where the test's window opens. `None`: where Windows puts it.
pub fn spot() -> Option<(i32, i32)> {
    let area = second_monitor().filter(|_| on())?;
    Some((area.left + MARGIN, area.top + MARGIN))
}

/// The part of the second monitor that windows use. `None` with a single monitor.
pub fn second_monitor() -> Option<RECT> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let second = GetMonitorInfoW(monitor, &mut info).as_bool() && info.dwFlags & MONITORINFOF_PRIMARY == 0;
        if second {
            *(found.0 as *mut Option<RECT>) = Some(info.rcWork);
        }
        BOOL(!second as i32)
    }
    let mut found = None;
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut found as *mut Option<RECT> as isize)) };
    found
}

/// Prints a Spotify-mode event, with the milliseconds since emo started.
pub fn live(event: &live::Event) {
    if !on() || !matches!(event, live::Event::Jump(_) | live::Event::Joined { .. }) {
        return;
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let at = START.get_or_init(std::time::Instant::now).elapsed().as_millis();
    if let Ok(json) = serde_json::to_string(event) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{{\"at\":{at},\"live\":{json}}}");
        let _ = out.flush();
    }
}
