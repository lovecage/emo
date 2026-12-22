//! Spotify's own volume slider, read so that emo can undo it (docs/live.md, *Spotify's own slider*):
//! by the pointer while the user drags it, and through UI Automation, the interface screen readers use.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{Interface, Result, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::PtInRect;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationRangeValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_RangeValuePatternId, UIA_SliderControlTypeId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetSystemMetrics, GetWindowThreadProcessId, WindowFromPoint,
    GA_ROOT, SM_SWAPBUTTON,
};

/// Spotify's loudness from its slider's left end to its right, in dB: even all the way (measured).
const RANGE_DB: f64 = 50.0;
/// Spotify gives its slider's value rounded to this.
const READING_STEP: f64 = 0.1;
/// Below this the slider is at its left end, where Spotify is silent and there is nothing to undo.
const MUTED: f64 = 0.008;
/// How often the pointer is looked at, which asks nothing of Spotify.
const POINTER_EVERY: Duration = Duration::from_millis(15);
/// How often Spotify is asked for its slider's value, and how often its windows are searched for the
/// slider while none shows it.
const READ_EVERY: Duration = Duration::from_millis(200);
const FIND_EVERY: Duration = Duration::from_millis(500);
/// Spotify's value may lag a drag, so it isn't asked for until this long after.
const DRAG_SETTLE: Duration = Duration::from_secs(1);
/// Ends the remembered place of a slider that emo's volume was set without reading.
const BY_EAR: &str = " by ear";

/// How loud Spotify plays with its slider at `place`, as a share of its full volume.
pub fn loudness(place: f64) -> f64 {
    10f64.powf(RANGE_DB / 20.0 * (place - 1.0))
}

/// How far right the slider is moved to make Spotify `times` as loud.
pub fn distance(times: f64) -> f64 {
    20.0 / RANGE_DB * times.log10()
}

/// What emo knows of Spotify's slider before it reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known {
    /// Where it was when emo last read it. `None`: never read.
    pub place: Option<f64>,
    /// emo's volume was set since then without a reading, so by ear: once the slider is read, what is
    /// heard stays as loud as it was, and emo's volume changes to fit.
    pub by_ear: bool,
}

impl Known {
    pub const NOTHING: Known = Known {
        place: None,
        by_ear: true,
    };

    pub fn parse(text: &str) -> Known {
        let place = text.trim_end().trim_end_matches(BY_EAR).trim().parse::<f64>().ok();
        match place.filter(|p| (0.0..=1.0).contains(p)) {
            Some(place) => Known {
                place: Some(place),
                by_ear: text.trim_end().ends_with(BY_EAR),
            },
            None => Known::NOTHING,
        }
    }

    pub fn text(&self) -> String {
        let place = self.place.map(|p| p.to_string()).unwrap_or_default();
        format!("{place}{}", if self.by_ear { BY_EAR } else { "" })
    }
}

/// Follows Spotify's slider on a thread of its own: Spotify answers from its window's thread, which
/// may be busy. The thread ends by itself after the drop, so nothing waits for Spotify.
pub struct Watch(Arc<Shared>);

struct Shared {
    /// The last place seen, as bits; not a number until the first.
    place: AtomicU64,
    ended: AtomicBool,
}

impl Watch {
    /// `place`: where the slider was when emo last read it.
    pub fn start(place: Option<f64>) -> Watch {
        let shared = Arc::new(Shared {
            place: AtomicU64::new(f64::NAN.to_bits()),
            ended: AtomicBool::new(false),
        });
        let watch = Watch(shared.clone());
        std::thread::spawn(move || {
            super::mixer::com();
            let Ok(mut slider) = Slider::new(place) else { return };
            let mut due = Instant::now();
            while !shared.ended.load(Ordering::SeqCst) {
                let now = Instant::now();
                let mut seen = slider.dragged();
                if seen.is_some() {
                    due = now + DRAG_SETTLE;
                } else if now >= due {
                    seen = slider.read();
                    due = now + if seen.is_some() { READ_EVERY } else { FIND_EVERY };
                }
                if let Some(place) = seen.filter(|place| *place >= MUTED) {
                    shared.place.store(place.to_bits(), Ordering::SeqCst);
                }
                std::thread::sleep(POINTER_EVERY);
            }
        });
        watch
    }

    /// Where the slider is, 0 to 1, or was when last seen above its left end. `None` until the first
    /// reading.
    pub fn place(&self) -> Option<f64> {
        Some(f64::from_bits(self.0.place.load(Ordering::SeqCst))).filter(|p| !p.is_nan())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::SeqCst);
    }
}

pub struct Slider {
    automation: IUIAutomation,
    found: Option<Found>,
    /// The last place read or dragged to.
    place: Option<f64>,
    drag: Drag,
}

struct Found {
    window: HWND,
    slider: IUIAutomationRangeValuePattern,
    /// The element exactly around the bar the slider is drawn as, and where that was on the screen at
    /// the last read.
    bar: IUIAutomationElement,
    rect: RECT,
}

impl Slider {
    /// `place`: where the slider was when emo last read it.
    pub fn new(place: Option<f64>) -> Result<Slider> {
        Ok(Slider {
            automation: unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)? },
            found: None,
            place,
            drag: Drag::default(),
        })
    }

    /// Where Spotify's slider is, 0 to 1. `None` while Spotify shows none: it isn't open, or its
    /// window has been hidden since before emo first asked. Spotify gives a rounded value, so the last
    /// place stands as long as it rounds to that.
    pub fn read(&mut self) -> Option<f64> {
        if self.found.is_none() {
            self.found = spotify_windows()
                .into_iter()
                .find_map(|window| self.find(window).ok().flatten());
        }
        match self.found.as_mut()?.read() {
            Ok(reading) => {
                let exact = self.place.filter(|place| rounds_to(*place, reading));
                self.place = exact.or(Some(reading));
                self.place
            }
            Err(_) => {
                self.found = None;
                None
            }
        }
    }

    /// Where the user is dragging the slider to, worked out from the pointer as Spotify does it: to the
    /// pixel, and before the sound changes.
    fn dragged(&mut self) -> Option<f64> {
        let found = self.found.as_ref()?;
        let (at, held, pressed) = pointer()?;
        let over =
            unsafe { PtInRect(&found.rect, at).as_bool() && GetAncestor(WindowFromPoint(at), GA_ROOT) == found.window };
        if !self.drag.follow(held, pressed, over) {
            return None;
        }
        self.place = Some(place_on(&found.rect, at.x));
        self.place
    }

    /// Spotify's window and where the slider's bar is on the screen, for the end-to-end test's pointer.
    pub fn bar(&self) -> Option<(HWND, RECT)> {
        self.found.as_ref().map(|found| (found.window, found.rect))
    }

    /// Moves Spotify's slider, for the end-to-end test: to a tenth, the finest Spotify takes this way.
    pub fn set(&mut self, place: f64) -> bool {
        // By default Spotify would get the keyboard.
        if let Ok(automation) = self.automation.cast::<IUIAutomation2>() {
            let _ = unsafe { automation.SetAutoSetFocus(false) };
        }
        self.found = None;
        self.read();
        self.found
            .as_ref()
            .is_some_and(|found| unsafe { found.slider.SetValue(place) }.is_ok())
    }

    /// The slider in `window` that runs from 0 to 1. Its name changes with Spotify's language, and
    /// Spotify's other sliders count milliseconds and pixels.
    fn find(&self, window: HWND) -> Result<Option<Found>> {
        unsafe {
            let is_slider = self
                .automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_SliderControlTypeId.0))?;
            let sliders = self
                .automation
                .ElementFromHandle(window)?
                .FindAll(TreeScope_Descendants, &is_slider)?;
            for i in 0..sliders.Length()? {
                let element = sliders.GetElement(i)?;
                let slider: IUIAutomationRangeValuePattern =
                    element.GetCurrentPattern(UIA_RangeValuePatternId)?.cast()?;
                if slider.CurrentMinimum()? == 0.0 && slider.CurrentMaximum()? == 1.0 {
                    let walker = self.automation.RawViewWalker()?;
                    let bar = walker.GetParentElement(&walker.GetParentElement(&element)?)?;
                    return Ok(Some(Found {
                        window,
                        slider,
                        rect: bar.CurrentBoundingRectangle()?,
                        bar,
                    }));
                }
            }
            Ok(None)
        }
    }
}

impl Found {
    fn read(&mut self) -> Result<f64> {
        unsafe {
            self.rect = self.bar.CurrentBoundingRectangle()?;
            self.slider.CurrentValue()
        }
    }
}

/// The end-to-end test's pointer, once it gave one.
static TEST_POINTER: Mutex<Option<(POINT, bool)>> = Mutex::new(None);

/// Takes the pointer from the end-to-end test instead of Windows from now on.
pub fn test_pointer(at: POINT, held: bool) {
    *TEST_POINTER.lock().unwrap() = Some((at, held));
}

/// Where the pointer is, whether its button is held, and whether it was pressed since the last look,
/// for a click in between.
fn pointer() -> Option<(POINT, bool, bool)> {
    if let Some((at, held)) = *TEST_POINTER.lock().unwrap() {
        return Some((at, held, false));
    }
    let mut at = POINT::default();
    let button = unsafe {
        GetCursorPos(&mut at).ok()?;
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        GetAsyncKeyState(if swapped { VK_RBUTTON } else { VK_LBUTTON }.0 as i32) as u16
    };
    Some((at, button & 0x8000 != 0, button & 1 != 0))
}

/// A drag of the slider: begun by a press on the bar, and going on wherever the pointer goes until the
/// button is let go.
#[derive(Default)]
struct Drag {
    held: bool,
    on: bool,
}

impl Drag {
    /// Whether the slider is dragged now. `held`: the button is down. `pressed`: it went down since the
    /// last call. `over`: the pointer is on the bar.
    fn follow(&mut self, held: bool, pressed: bool, over: bool) -> bool {
        let began = over && (pressed || (held && !self.held));
        self.on = began || (self.on && held);
        self.held = held;
        self.on
    }
}

/// Where on the bar `x` is, 0 to 1.
fn place_on(bar: &RECT, x: i32) -> f64 {
    ((x - bar.left) as f64 / (bar.right - bar.left).max(1) as f64).clamp(0.0, 1.0)
}

/// Whether Spotify gives `reading` for `place`, give or take a pixel.
fn rounds_to(place: f64, reading: f64) -> bool {
    (place - reading).abs() <= READING_STEP / 2.0 + 0.01
}

/// Spotify's windows, hidden ones too.
fn spotify_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let mut class = [0u16; 32];
        let length = GetClassNameW(window, &mut class) as usize;
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if String::from_utf16_lossy(&class[..length]).starts_with("Chrome_WidgetWin") && super::mixer::is_spotify(pid) {
            (*(found.0 as *mut Vec<HWND>)).push(window);
        }
        BOOL(1)
    }
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_follows_spotifys_measured_curve() {
        for (place, measured) in [
            (1.0, 1.0),
            (0.9, 0.562592),
            (0.6, 0.100033),
            (0.4, 0.03163),
            (0.1, 0.005623),
        ] {
            assert!((loudness(place) / measured - 1.0).abs() < 0.001, "{place}");
            assert!((1.0 + distance(measured) - place).abs() < 0.001, "{place}");
        }
    }

    #[test]
    fn a_pixel_on_the_bar_is_the_place_spotify_makes_of_it() {
        let bar = RECT {
            left: 3167,
            top: 960,
            right: 3260,
            bottom: 972,
        };
        // Measured: a click at pixel 33 of 93 played at 0.355 and read as 0.4.
        let place = place_on(&bar, 3167 + 33);
        assert!((place - 0.355).abs() < 0.001);
        assert!(rounds_to(place, 0.4));
        assert!(!rounds_to(place, 0.2) && !rounds_to(place, 0.5));
        // Dragged past either end.
        assert_eq!(place_on(&bar, 3000), 0.0);
        assert_eq!(place_on(&bar, 3400), 1.0);
    }

    #[test]
    fn a_drag_begins_on_the_bar_and_ends_with_the_button() {
        let mut drag = Drag::default();
        assert!(!drag.follow(false, false, true));
        assert!(drag.follow(true, true, true));
        // Off the bar while held, Spotify still follows the pointer.
        assert!(drag.follow(true, false, false));
        assert!(!drag.follow(false, false, true));
        // A click over between two looks.
        assert!(drag.follow(false, true, true));
        assert!(!drag.follow(false, false, true));
        // Something else dragged over the bar.
        assert!(!drag.follow(true, true, false));
        assert!(!drag.follow(true, false, true));
    }

    #[test]
    fn what_emo_knows_round_trips() {
        for known in [
            Known::NOTHING,
            Known {
                place: Some(33.0 / 93.0),
                by_ear: false,
            },
            Known {
                place: Some(0.4),
                by_ear: true,
            },
        ] {
            assert_eq!(Known::parse(&known.text()), known);
        }
        assert_eq!(Known::parse(""), Known::NOTHING);
        assert_eq!(Known::parse("loud"), Known::NOTHING);
        assert_eq!(Known::parse("7"), Known::NOTHING);
    }
}
