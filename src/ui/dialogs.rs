//! Windows' file dialogs: the folder button's open dialog and export's save dialog.

use std::path::PathBuf;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, SIGDN_FILESYSPATH,
};

use crate::export::Format;

/// The files the open dialog lists: audio, and video with sound.
const OPENABLE: &str = "*.mp3;*.wav;*.flac;*.m4a;*.aac;*.alac;*.ogg;*.oga;*.opus;*.weba;*.webm;*.mp4;*.m4v;*.mov;*.mkv;*.aif;*.aiff;*.aifc;*.caf;*.wma;*.3gp";

/// The open dialog; `None` when the user cancels.
pub fn open_file(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let names = [
            HSTRING::from("audio and video"),
            HSTRING::from(OPENABLE),
            HSTRING::from("all files"),
            HSTRING::from("*.*"),
        ];
        let types = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(names[0].as_ptr()),
                pszSpec: PCWSTR(names[1].as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(names[2].as_ptr()),
                pszSpec: PCWSTR(names[3].as_ptr()),
            },
        ];
        dialog.SetFileTypes(&types).ok()?;
        show(&dialog.into(), owner)
    }
}

/// The save dialog for an export, with `name` suggested; `None` when the user cancels.
pub fn save_file(owner: HWND, name: &str, format: Format) -> Option<PathBuf> {
    let extension = format.extension();
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let label = HSTRING::from(format!("{extension} audio"));
        let spec = HSTRING::from(format!("*.{extension}"));
        let types = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(label.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        }];
        dialog.SetFileTypes(&types).ok()?;
        dialog.SetDefaultExtension(&HSTRING::from(extension)).ok()?;
        dialog.SetFileName(&HSTRING::from(format!("{name}.{extension}"))).ok()?;
        dialog.SetTitle(&HSTRING::from("export")).ok()?;
        show(&dialog.into(), owner)
    }
}

unsafe fn show(dialog: &IFileDialog, owner: HWND) -> Option<PathBuf> {
    unsafe {
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text.map(PathBuf::from)
    }
}
