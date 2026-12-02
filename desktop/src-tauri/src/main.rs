#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            app.manage(bridge::Desktop::load(app.handle()).map_err(std::io::Error::other)?);
            bridge::start_events(app.handle().clone());
            bridge::picker::start(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge::targets,
            bridge::attach,
            bridge::recent_targets,
            bridge::attach_recent,
            bridge::forget_recent,
            bridge::detach,
            bridge::snapshot,
            bridge::search,
            bridge::act,
            bridge::set_highlights,
            bridge::picker::configure_picker,
            bridge::diagnostics,
            bridge::preferences,
            bridge::save_preferences
        ])
        .run(tauri::generate_context!())
        .expect("starting UIA Inspector");
}
