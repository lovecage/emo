#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use emo::update::{Handoff, HANDOFF_FLAG};
use emo::{live, temp, tools, ui};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(live::GUARD_FLAG) {
        // emo started as Spotify mode's guard: no window, just the wait (live/mixer.rs).
        if let (Some(pid), Some(file)) = (args.get(2).and_then(|p| p.parse().ok()), args.get(3)) {
            live::guard(pid, file.into());
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some(emo::setup::UNINSTALL_FLAG) {
        emo::setup::uninstall();
        return;
    }

    std::thread::spawn(temp::sweep);
    let app_data = emo::app_data();
    let _ = std::fs::create_dir_all(&app_data);
    std::thread::spawn({
        let old = app_data.join(emo::OLD_WEBVIEW_DATA);
        move || {
            let _ = std::fs::remove_dir_all(old);
        }
    });
    live::restore_left_over(&app_data);
    tools::init(app_data.clone());
    std::thread::spawn(tools::update_at_startup);
    // Started by the emo this one replaced: take its window's place (update.rs).
    let handoff = match args.get(1) {
        Some(flag) if flag == HANDOFF_FLAG => Handoff::parse(&args[2..]),
        _ => None,
    };
    ui::run(app_data, handoff);
    temp::Job::kill_all();
    temp::remove_own();
}
