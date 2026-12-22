//! UI Automation (docs/window.md, *Screen readers*): every control and text of the window as an
//! element with a role, a name and an id, which a screen reader reads and the end-to-end test
//! drives. The link box is Windows' own edit control, which UI Automation reads by itself.
//!
//! Providers are made on the window's thread and UI Automation calls them there, so they reach the
//! window's state as its messages do; an element that's gone answers "not available".

// Windows' own names for its constants, matched on.
#![allow(non_upper_case_globals)]

use std::mem::ManuallyDrop;

use windows::core::{implement, Error, IUnknown, IUnknownImpl, BOOL, BSTR, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, VARIANT_BOOL, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_BSTR, VT_I4,
};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};

use super::app::Tab;
use super::view::{Element, Id, Look};
use super::window::{tip, with_shell, Shell};
use crate::export::Format;

/// An element by what it is, so a provider still finds it after the layout changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Id(Id),
    /// The nth text of the frame.
    Label(usize),
}

/// The elements UI Automation sees, in order.
fn keys(shell: &Shell) -> Vec<Key> {
    let mut labels = 0;
    shell
        .frame
        .elements
        .iter()
        .filter_map(|e| match (e.id, &e.look) {
            (Some(Id::Link), _) => None,
            (Some(id), _) => Some(Key::Id(id)),
            (None, Look::Label { .. }) => {
                labels += 1;
                Some(Key::Label(labels - 1))
            }
            _ => None,
        })
        .collect()
}

fn element(shell: &Shell, key: Key) -> Option<&Element> {
    match key {
        Key::Id(id) => shell.frame.get(id),
        Key::Label(n) => shell
            .frame
            .elements
            .iter()
            .filter(|e| e.id.is_none() && matches!(e.look, Look::Label { .. }))
            .nth(n),
    }
}

/// Names the link box for UI Automation, which reads Windows' edit control by itself: its
/// placeholder as its name, as Chromium named the old page's input, the id "link" and the Edit role.
pub fn name_link(edit: HWND, placeholder: &str) {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::WindowsAndMessaging::{CHILDID_SELF, OBJID_CLIENT};
    unsafe {
        let Ok(service) = CoCreateInstance::<_, IAccPropServices>(&CLSID_AccPropServices, None, CLSCTX_INPROC_SERVER)
        else {
            return;
        };
        let (object, child) = (OBJID_CLIENT.0 as u32, CHILDID_SELF);
        let _ = service.SetHwndPropStr(
            edit,
            object,
            child,
            Name_Property_GUID,
            &windows::core::HSTRING::from(placeholder),
        );
        let _ = service.SetHwndPropStr(
            edit,
            object,
            child,
            AutomationId_Property_GUID,
            windows::core::w!("link"),
        );
        let _ = service.SetHwndProp(
            edit,
            object,
            child,
            ControlType_Property_GUID,
            &variant_i32(UIA_EditControlTypeId.0),
        );
    }
}

/// `WM_GETOBJECT`: the window's root element.
pub fn get_object(shell: &mut Shell, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let hwnd = shell.win.hwnd;
    let root: IRawElementProviderSimple = Root { hwnd: hwnd.0 as isize }.into();
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &root) })
}

fn variant(vt: VARENUM, value: VARIANT_0_0_0) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: value,
            }),
        },
    }
}

fn variant_i32(value: i32) -> VARIANT {
    variant(VT_I4, VARIANT_0_0_0 { lVal: value })
}

fn variant_bool(value: bool) -> VARIANT {
    let flag = VARIANT_BOOL(if value { -1 } else { 0 });
    variant(VT_BOOL, VARIANT_0_0_0 { boolVal: flag })
}

fn variant_text(text: &str) -> VARIANT {
    let text = ManuallyDrop::new(BSTR::from(text));
    variant(VT_BSTR, VARIANT_0_0_0 { bstrVal: text })
}

/// The automation id the end-to-end test finds an element by: the old page's element ids.
fn automation_id(id: Id) -> &'static str {
    match id {
        Id::TabSong => "tab-song",
        Id::TabSpotify => "tab-spotify",
        Id::Link => "link",
        Id::Load => "load",
        Id::Open => "open",
        Id::Drop => "drop",
        Id::Cancel => "cancel",
        Id::Dismiss => "dismiss",
        Id::Volume => "volume",
        Id::Play => "play",
        Id::Seek => "seek",
        Id::Speed => "speed",
        Id::Reverb => "reverb",
        Id::Bass => "bass",
        Id::Format => "format",
        Id::FormatMp3 => "mp3",
        Id::FormatWav => "wav",
        Id::Export => "export",
        Id::LivePlay => "live-play",
        Id::LiveVolume => "live-volume",
        Id::LiveSpeed => "live-speed",
        Id::LiveReverb => "live-reverb",
        Id::LiveBass => "live-bass",
    }
}

fn control_type(key: Key) -> UIA_CONTROLTYPE_ID {
    match key {
        Key::Label(_) => UIA_TextControlTypeId,
        Key::Id(Id::TabSong | Id::TabSpotify) => UIA_TabItemControlTypeId,
        Key::Id(id) if id.is_slider() => UIA_SliderControlTypeId,
        Key::Id(Id::Format) => UIA_ComboBoxControlTypeId,
        Key::Id(Id::FormatMp3 | Id::FormatWav) => UIA_ListItemControlTypeId,
        Key::Id(_) => UIA_ButtonControlTypeId,
    }
}

/// A slider's minimum, maximum and value, in the old page's units.
fn range(shell: &Shell, id: Id) -> (f64, f64, f64) {
    use crate::sound::{SPEED_MAX, SPEED_MIN};
    let app = &shell.app;
    match id {
        Id::Speed => (SPEED_MIN, SPEED_MAX, app.speed),
        Id::LiveSpeed => (SPEED_MIN, 1.0, app.live_speed),
        _ => (0.0, 1.0, app.slider_fraction(id)),
    }
}

/// S_OK with nothing: how UI Automation's methods say "none".
fn none<T>() -> windows::core::Result<T> {
    Err(Error::empty())
}

fn gone() -> Error {
    Error::from(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

/// The window, as UI Automation's root of its elements.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Root {
    hwnd: isize,
}

fn node(hwnd: isize, key: Key) -> IRawElementProviderFragment {
    Node { hwnd, key }.into()
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> windows::core::Result<IUnknown> {
        none()
    }

    fn GetPropertyValue(&self, _: UIA_PROPERTY_ID) -> windows::core::Result<VARIANT> {
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> windows::core::Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as _)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> windows::core::Result<IRawElementProviderFragment> {
        let keys = with_shell(|s| keys(s)).unwrap_or_default();
        let key = match direction {
            NavigateDirection_FirstChild => keys.first(),
            NavigateDirection_LastChild => keys.last(),
            _ => None,
        };
        key.map(|k| node(self.hwnd, *k)).ok_or_else(Error::empty)
    }

    fn GetRuntimeId(&self) -> windows::core::Result<*mut SAFEARRAY> {
        // The window's host provider gives the root its id.
        Ok(std::ptr::null_mut())
    }

    fn BoundingRectangle(&self) -> windows::core::Result<UiaRect> {
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> windows::core::Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> windows::core::Result<()> {
        unsafe {
            let _ = SetFocus(Some(HWND(self.hwnd as _)));
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> windows::core::Result<IRawElementProviderFragmentRoot> {
        Ok(Root { hwnd: self.hwnd }.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> windows::core::Result<IRawElementProviderFragment> {
        let hwnd = self.hwnd;
        let found = with_shell(|s| {
            let mut point = POINT {
                x: x as i32,
                y: y as i32,
            };
            unsafe {
                let _ = ScreenToClient(HWND(hwnd as _), &mut point);
            }
            let scale = s.dpi as f32 / 96.0;
            let (px, py) = (point.x as f32 / scale, point.y as f32 / scale + s.scroll);
            keys(s)
                .into_iter()
                .rev()
                .find(|k| element(s, *k).is_some_and(|e| e.rect.contains(px, py)))
        })
        .flatten();
        match found {
            Some(key) => Ok(node(hwnd, key)),
            None => Ok(Root { hwnd }.into()),
        }
    }

    fn GetFocus(&self) -> windows::core::Result<IRawElementProviderFragment> {
        let hwnd = self.hwnd;
        let focus = with_shell(|s| {
            let ours = unsafe { GetFocus() } == s.win.hwnd;
            s.app
                .focus
                .filter(|id| ours && *id != Id::Link && s.frame.get(*id).is_some())
        })
        .flatten();
        focus.map(|id| node(hwnd, Key::Id(id))).ok_or_else(Error::empty)
    }
}

/// One element of the window.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IRangeValueProvider,
    ISelectionItemProvider,
    IExpandCollapseProvider,
    IValueProvider
)]
struct Node {
    hwnd: isize,
    key: Key,
}

impl Node {
    /// Runs `f` on the shell when the element is still there.
    fn with<R>(&self, f: impl FnOnce(&mut Shell) -> R) -> windows::core::Result<R> {
        let key = self.key;
        with_shell(|s| {
            s.refresh();
            element(s, key).is_some().then(|| f(s))
        })
        .flatten()
        .ok_or_else(gone)
    }

    fn id(&self) -> windows::core::Result<Id> {
        match self.key {
            Key::Id(id) => Ok(id),
            Key::Label(_) => Err(gone()),
        }
    }
}

impl IRawElementProviderSimple_Impl for Node_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> windows::core::Result<IUnknown> {
        let Key::Id(id) = self.key else { return none() };
        let tab = matches!(id, Id::TabSong | Id::TabSpotify);
        let item = matches!(id, Id::FormatMp3 | Id::FormatWav);
        let unknown: Option<IUnknown> = match pattern {
            UIA_RangeValuePatternId if id.is_slider() => Some(self.to_interface::<IRangeValueProvider>().into()),
            UIA_SelectionItemPatternId if tab || item => Some(self.to_interface::<ISelectionItemProvider>().into()),
            UIA_ExpandCollapsePatternId if id == Id::Format => {
                Some(self.to_interface::<IExpandCollapseProvider>().into())
            }
            UIA_ValuePatternId if id == Id::Format => Some(self.to_interface::<IValueProvider>().into()),
            UIA_InvokePatternId if !id.is_slider() && !tab && id != Id::Format => {
                Some(self.to_interface::<IInvokeProvider>().into())
            }
            _ => None,
        };
        unknown.ok_or_else(Error::empty)
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> windows::core::Result<VARIANT> {
        let key = self.key;
        self.with(|s| {
            let e = element(s, key).unwrap();
            let focused = unsafe { GetFocus() } == s.win.hwnd && s.app.focus.map(Key::Id) == Some(key);
            match property {
                UIA_NamePropertyId => variant_text(&e.name),
                UIA_AutomationIdPropertyId => variant_text(match key {
                    Key::Id(id) => automation_id(id),
                    Key::Label(_) => e.key,
                }),
                UIA_ControlTypePropertyId => variant_i32(control_type(key).0),
                UIA_IsKeyboardFocusablePropertyId => variant_bool(matches!(key, Key::Id(id) if id.focusable())),
                UIA_HasKeyboardFocusPropertyId => variant_bool(focused),
                UIA_IsEnabledPropertyId => variant_bool(!(key == Key::Id(Id::Export) && s.app.exporting)),
                UIA_HelpTextPropertyId => variant_text(&tip(e).unwrap_or_default()),
                _ => VARIANT::default(),
            }
        })
    }

    fn HostRawElementProvider(&self) -> windows::core::Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Node_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> windows::core::Result<IRawElementProviderFragment> {
        let (hwnd, key) = (self.hwnd, self.key);
        if direction == NavigateDirection_Parent {
            return Ok(Root { hwnd }.into());
        }
        let keys = with_shell(|s| keys(s)).unwrap_or_default();
        let at = keys.iter().position(|k| *k == key);
        let next = match (direction, at) {
            (NavigateDirection_NextSibling, Some(i)) => keys.get(i + 1),
            (NavigateDirection_PreviousSibling, Some(i)) if i > 0 => keys.get(i - 1),
            _ => None,
        };
        next.map(|k| node(hwnd, *k)).ok_or_else(Error::empty)
    }

    fn GetRuntimeId(&self) -> windows::core::Result<*mut SAFEARRAY> {
        let number = match self.key {
            Key::Id(id) => id as i32 + 1,
            Key::Label(n) => 1000 + n as i32,
        };
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, value) in [UiaAppendRuntimeId as i32, number].iter().enumerate() {
                SafeArrayPutElement(array, &(i as i32), value as *const i32 as *const _)?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> windows::core::Result<UiaRect> {
        let key = self.key;
        self.with(|s| {
            let r = element(s, key).unwrap().rect.offset(-s.scroll);
            let scale = s.dpi as f32 / 96.0;
            let mut origin = POINT {
                x: (r.x * scale) as i32,
                y: (r.y * scale) as i32,
            };
            unsafe {
                let _ = ClientToScreen(s.win.hwnd, &mut origin);
            }
            UiaRect {
                left: origin.x as f64,
                top: origin.y as f64,
                width: (r.w * scale) as f64,
                height: (r.h * scale) as f64,
            }
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> windows::core::Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> windows::core::Result<()> {
        let id = self.id()?;
        self.with(|s| {
            if id.focusable() {
                s.app.focus = Some(id);
                s.app.focus_visible = true;
                unsafe {
                    let _ = SetFocus(Some(s.win.hwnd));
                }
                s.redraw();
            }
        })
    }

    fn FragmentRoot(&self) -> windows::core::Result<IRawElementProviderFragmentRoot> {
        Ok(Root { hwnd: self.hwnd }.into())
    }
}

impl IInvokeProvider_Impl for Node_Impl {
    fn Invoke(&self) -> windows::core::Result<()> {
        let id = self.id()?;
        self.with(|s| {
            s.activate(id);
            s.redraw();
        })
    }
}

impl IRangeValueProvider_Impl for Node_Impl {
    fn SetValue(&self, value: f64) -> windows::core::Result<()> {
        let id = self.id()?;
        self.with(|s| {
            let (min, max, _) = range(s, id);
            s.app.set_slider(id, (value - min) / (max - min), true);
            s.redraw();
        })
    }

    fn Value(&self) -> windows::core::Result<f64> {
        let id = self.id()?;
        self.with(|s| range(s, id).2)
    }

    fn IsReadOnly(&self) -> windows::core::Result<BOOL> {
        Ok(false.into())
    }

    fn Maximum(&self) -> windows::core::Result<f64> {
        let id = self.id()?;
        self.with(|s| range(s, id).1)
    }

    fn Minimum(&self) -> windows::core::Result<f64> {
        let id = self.id()?;
        self.with(|s| range(s, id).0)
    }

    fn LargeChange(&self) -> windows::core::Result<f64> {
        let id = self.id()?;
        self.with(|s| {
            let (min, max, _) = range(s, id);
            (max - min) / 10.0
        })
    }

    fn SmallChange(&self) -> windows::core::Result<f64> {
        Ok(0.01)
    }
}

impl ISelectionItemProvider_Impl for Node_Impl {
    fn Select(&self) -> windows::core::Result<()> {
        let id = self.id()?;
        self.with(|s| {
            match id {
                Id::TabSong => s.app.show_tab(Tab::Song),
                Id::TabSpotify => s.app.show_tab(Tab::Spotify),
                Id::FormatMp3 => s.app.choose_format(Format::Mp3),
                Id::FormatWav => s.app.choose_format(Format::Wav),
                _ => {}
            }
            s.redraw();
        })
    }

    fn AddToSelection(&self) -> windows::core::Result<()> {
        ISelectionItemProvider_Impl::Select(self)
    }

    fn RemoveFromSelection(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn IsSelected(&self) -> windows::core::Result<BOOL> {
        let id = self.id()?;
        self.with(|s| {
            match id {
                Id::TabSong => s.app.tab == Tab::Song,
                Id::TabSpotify => s.app.tab == Tab::Spotify,
                Id::FormatMp3 => s.app.format == Format::Mp3,
                Id::FormatWav => s.app.format == Format::Wav,
                _ => false,
            }
            .into()
        })
    }

    fn SelectionContainer(&self) -> windows::core::Result<IRawElementProviderSimple> {
        Ok(Root { hwnd: self.hwnd }.into())
    }
}

impl IExpandCollapseProvider_Impl for Node_Impl {
    fn Expand(&self) -> windows::core::Result<()> {
        self.with(|s| {
            s.app.format_open = true;
            s.redraw();
        })
    }

    fn Collapse(&self) -> windows::core::Result<()> {
        self.with(|s| {
            s.app.format_open = false;
            s.redraw();
        })
    }

    fn ExpandCollapseState(&self) -> windows::core::Result<ExpandCollapseState> {
        self.with(|s| {
            if s.app.format_open {
                ExpandCollapseState_Expanded
            } else {
                ExpandCollapseState_Collapsed
            }
        })
    }
}

impl IValueProvider_Impl for Node_Impl {
    fn SetValue(&self, value: &PCWSTR) -> windows::core::Result<()> {
        let text = unsafe { value.to_string() }.unwrap_or_default();
        self.with(|s| {
            match text.as_str() {
                "mp3" => s.app.choose_format(Format::Mp3),
                "wav" => s.app.choose_format(Format::Wav),
                _ => {}
            }
            s.redraw();
        })
    }

    fn Value(&self) -> windows::core::Result<BSTR> {
        self.with(|s| BSTR::from(s.app.format.extension()))
    }

    fn IsReadOnly(&self) -> windows::core::Result<BOOL> {
        Ok(false.into())
    }
}
