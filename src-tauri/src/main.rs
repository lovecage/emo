#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod export;
mod link;
mod temp;
mod tools;

use tauri::Manager;

fn main() {
    std::thread::spawn(temp::sweep);
    tauri::Builder::default()
        .manage(link::Fetches::default())
        .setup(|app| {
            tools::init(app.path().app_local_data_dir()?);
            std::thread::spawn(tools::update_at_startup);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            link::fetch_link,
            link::take_audio,
            link::cancel_fetch,
            export::pick_save_path,
            export::export_audio
        ])
        .build(tauri::generate_context!())
        .expect("emo failed to start")
        .run(|_, event| {
            if let tauri::RunEvent::Exit = event {
                temp::Job::kill_all();
                temp::remove_own();
            }
        });
}
