//! Whether the window is out of sight behind others (docs/window.md, *Drawing*). Windows tells a
//! program when it's minimized, but not that.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgnIndirect, DeleteObject, GetWindowRgnBox, GDI_REGION_TYPE, NULLREGION, RGN_DIFF,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindow, GetWindowLongW, IsIconic, IsWindowVisible, GWL_EXSTYLE, GW_HWNDPREV, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TRANSPARENT,
};

/// The most windows looked at: their order can change meanwhile, and lead back to one already seen.
const MOST: usize = 1000;

/// Whether `hwnd` is on another virtual desktop, or nothing of it shows between the windows above it.
pub fn covered(hwnd: HWND) -> bool {
    if cloaked(hwnd) {
        return true;
    }
    let Some(own) = bounds(hwnd) else { return false };
    unsafe {
        let left = CreateRectRgnIndirect(&own);
        let mut covered = false;
        let mut above = hwnd;
        for _ in 0..MOST {
            let Ok(next) = GetWindow(above, GW_HWNDPREV) else { break };
            above = next;
            let Some(theirs) = Some(above).filter(|w| solid(*w)).and_then(bounds) else {
                continue;
            };
            let cut = CreateRectRgnIndirect(&theirs);
            covered = CombineRgn(Some(left), Some(left), Some(cut), RGN_DIFF) == NULLREGION;
            let _ = DeleteObject(cut.into());
            if covered {
                break;
            }
        }
        let _ = DeleteObject(left.into());
        covered
    }
}

/// Whether a window hides all that's behind it. One that may be see-through doesn't count.
fn solid(hwnd: HWND) -> bool {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let see_through = (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP).0;
        IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && style & see_through == 0
            // A window cut to a shape has a region.
            && GetWindowRgnBox(hwnd, &mut RECT::default()) == GDI_REGION_TYPE(0)
            && !cloaked(hwnd)
    }
}

/// Kept from the screen by Windows: a window of another virtual desktop, or a sleeping app's.
fn cloaked(hwnd: HWND) -> bool {
    let mut why = 0u32;
    let read = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut why as *mut _ as *mut _, 4) };
    read.is_ok() && why != 0
}

/// A window's edges as seen, without the invisible border it's resized by.
fn bounds(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut _,
            size_of::<RECT>() as u32,
        )
    }
    .ok()?;
    Some(rect)
}
