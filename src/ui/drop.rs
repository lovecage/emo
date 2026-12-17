//! Dragging onto the window: a file opens, a link (a browser's address or plain text) loads. The
//! drop target keeps what was dropped and wakes the window, which opens it.

use std::path::PathBuf;

use windows::core::{implement, Ref};
use windows::Win32::Foundation::{HWND, LPARAM, POINTL, WPARAM};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, ReleaseStgMedium, CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub enum Dropped {
    File(PathBuf),
    Text(String),
}

#[implement(IDropTarget)]
pub struct Target {
    hwnd: isize,
}

impl Target {
    pub fn new(hwnd: HWND) -> Target {
        Target { hwnd: hwnd.0 as isize }
    }

    fn set_dragging(&self, over: bool) {
        super::window::set_dragging(over);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), super::window::WM_NEWS, WPARAM(0), LPARAM(0));
        }
    }
}

/// The formats emo takes: files, a browser's link, and text.
fn formats() -> [u16; 3] {
    let url = unsafe { RegisterClipboardFormatW(windows::core::w!("UniformResourceLocatorW")) } as u16;
    [CF_HDROP.0, url, CF_UNICODETEXT.0]
}

fn format(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn takes(data: &IDataObject) -> bool {
    formats()
        .iter()
        .any(|cf| unsafe { data.QueryGetData(&format(*cf)) }.is_ok())
}

/// What `data` holds: its first file, else its link or text.
fn read(data: &IDataObject) -> Option<Dropped> {
    let [files, url, text] = formats();
    unsafe {
        if let Ok(mut medium) = data.GetData(&format(files)) {
            let drop = HDROP(medium.u.hGlobal.0);
            let length = DragQueryFileW(drop, 0, None);
            let mut buffer = vec![0u16; length as usize + 1];
            DragQueryFileW(drop, 0, Some(&mut buffer));
            ReleaseStgMedium(&mut medium);
            return Some(Dropped::File(PathBuf::from(String::from_utf16_lossy(
                &buffer[..length as usize],
            ))));
        }
        for cf in [url, text] {
            if let Ok(mut medium) = data.GetData(&format(cf)) {
                let global = medium.u.hGlobal;
                let pointer = GlobalLock(global) as *const u16;
                let mut found = None;
                if !pointer.is_null() {
                    let mut length = 0;
                    while *pointer.add(length) != 0 {
                        length += 1;
                    }
                    found = Some(String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length)));
                    let _ = GlobalUnlock(global);
                }
                ReleaseStgMedium(&mut medium);
                if let Some(text) = found.filter(|t| !t.trim().is_empty()) {
                    return Some(Dropped::Text(text));
                }
            }
        }
    }
    None
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let ok = data.as_ref().is_some_and(takes);
        unsafe { *effect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        self.set_dragging(ok);
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        unsafe {
            if *effect != DROPEFFECT_NONE {
                *effect = DROPEFFECT_COPY;
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.set_dragging(false);
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let dropped = data.as_ref().and_then(read);
        unsafe {
            *effect = if dropped.is_some() {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            }
        };
        if let Some(item) = dropped {
            super::window::DROPPED.with(|d| d.borrow_mut().push(item));
        }
        self.set_dragging(false);
        Ok(())
    }
}
