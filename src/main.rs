#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod export;
mod link;
mod live;
mod sound;
mod temp;
mod tools;
mod ui;
mod update;

use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};

/// emo's folder in `%LOCALAPPDATA%`; Tauri's name for it, so it carries over.
const APP_DATA: &str = "app.emo";
/// WebView2's data, which emo's window used until it was drawn in Rust.
const OLD_WEBVIEW_DATA: &str = "EBWebView";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(live::GUARD_FLAG) {
        // emo started as Spotify mode's guard: no window, just the wait (live/mixer.rs).
        if let (Some(pid), Some(file)) = (args.get(2).and_then(|p| p.parse().ok()), args.get(3)) {
            live::guard(pid, file.into());
        }
        return;
    }

    std::thread::spawn(temp::sweep);
    let app_data = app_data();
    let _ = std::fs::create_dir_all(&app_data);
    std::thread::spawn({
        let old = app_data.join(OLD_WEBVIEW_DATA);
        move || {
            let _ = std::fs::remove_dir_all(old);
        }
    });
    live::restore_left_over(&app_data);
    tools::init(app_data.clone());
    std::thread::spawn(tools::update_at_startup);
    ui::run(app_data);
    temp::Job::kill_all();
    temp::remove_own();
}

fn app_data() -> PathBuf {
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
        .join(APP_DATA)
}
