#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod export;
mod link;
mod live;
mod temp;
mod tools;
mod update;

use tauri::Manager;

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
    tauri::Builder::default()
        .manage(link::Fetches::default())
        .manage(live::Live::default())
        .setup(|app| {
            let app_data = app.path().app_local_data_dir()?;
            live::restore_left_over(&app_data);
            tools::init(app_data);
            std::thread::spawn(tools::update_at_startup);
            std::thread::spawn({
                let app = app.handle().clone();
                move || update::at_launch(app)
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            link::fetch_link,
            link::take_audio,
            link::cancel_fetch,
            export::pick_save_path,
            export::export_audio,
            live::live_start,
            live::live_stop,
            live::live_take,
            live::live_press
        ])
        .build(tauri::generate_context!())
        .expect("emo failed to start")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                live::stop(&app.state::<live::Live>());
                temp::Job::kill_all();
                temp::remove_own();
            }
        });
}
