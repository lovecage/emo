#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod temp;

fn main() {
    std::thread::spawn(temp::sweep);
    tauri::Builder::default()
        .build(tauri::generate_context!())
        .expect("emo failed to start")
        .run(|_, event| {
            if let tauri::RunEvent::Exit = event {
                temp::Job::kill_all();
                temp::remove_own();
            }
        });
}
