mod commands;
mod sql_worker;
mod tasks;
mod types;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(tasks::TaskRegistry::default())
        .invoke_handler(tauri::generate_handler![
            commands::doc_engine_available,
            commands::installed_ocr_packs,
            commands::start_task,
            commands::cancel_task,
            commands::get_task,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
