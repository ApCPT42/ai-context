mod commands;
mod credentials;
mod profiles;
mod sql_worker;
mod tasks;
mod types;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(tasks::TaskRegistry::default())
        .setup(|app| {
            let path = app.path().app_config_dir()?.join("profiles.json");
            let store = profiles::ProfileStore::load(path)
                .map_err(|error| std::io::Error::other(error.message))?;
            app.manage(store);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::doc_engine_available,
            commands::installed_ocr_packs,
            commands::scan_conversion_sources,
            commands::start_task,
            commands::cancel_task,
            commands::get_task,
            commands::list_profiles,
            commands::save_profile,
            commands::delete_profile,
            commands::test_sqlite_connection,
            commands::test_connection,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
