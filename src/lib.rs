//! emo: slow a song down or speed it up, add reverb, save it (README.md). The window, the sound,
//! links, export, Spotify mode, updates, and the setup program share this library.

pub mod cover;
pub mod export;
pub mod link;
pub mod live;
pub mod setup;
pub mod sound;
pub mod temp;
pub mod tools;
pub mod ui;
pub mod update;

use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};

/// emo's folder in `%LOCALAPPDATA%`; Tauri's name for it, so it carries over.
const APP_DATA: &str = "app.emo";
/// WebView2's data, which emo's window used until it was drawn in Rust.
pub const OLD_WEBVIEW_DATA: &str = "EBWebView";

/// `%LOCALAPPDATA%`.
pub fn local_app_data() -> PathBuf {
    let local = unsafe {
        SHGetKnownFolderPath(&FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG(0), None)
            .ok()
            .map(|path| {
                let text = path.to_string().unwrap_or_default();
                CoTaskMemFree(Some(path.0 as *const _));
                PathBuf::from(text)
            })
    };
    local
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
}

/// emo's own folder: its helpers, settings and Spotify's saved level.
pub fn app_data() -> PathBuf {
    local_app_data().join(APP_DATA)
}
