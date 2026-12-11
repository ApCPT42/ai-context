//! Tauri commands. Every input is validated in Rust, not only in the UI.

use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{ipc::Channel, Manager, State};

use crate::profiles::{self, ConnectionTestResult, ProfileInput, ProfileStore, ProfileView};
use crate::sql_worker;
use crate::tasks::{self, TaskRegistry};
use crate::types::{IpcError, TaskEvent, TaskKind, TaskRequest, TaskSnapshot};

#[tauri::command]
pub fn doc_engine_available() -> bool {
    file_conversion_4llm::doc_engine_available()
}

#[tauri::command]
pub fn installed_ocr_packs() -> Vec<file_conversion_4llm::OcrPack> {
    file_conversion_4llm::installed_ocr_packs()
}

#[tauri::command]
pub fn start_task(
    state: State<'_, TaskRegistry>,
    profile_store: State<'_, ProfileStore>,
    request: TaskRequest,
    channel: Channel<TaskEvent>,
) -> Result<TaskSnapshot, IpcError> {
    match request.kind {
        TaskKind::SqlExport => tasks::start_sql(&state, &profile_store, request, channel),
        TaskKind::Conversion => tasks::start_conversion(&state, request, channel),
    }
}

#[tauri::command]
pub fn cancel_task(state: State<'_, TaskRegistry>, task_id: String) -> Result<(), IpcError> {
    tasks::cancel(&state, &task_id)
}

#[tauri::command]
pub fn get_task(state: State<'_, TaskRegistry>, task_id: String) -> Result<TaskSnapshot, IpcError> {
    tasks::snapshot(&state, &task_id)
}

#[tauri::command]
pub fn list_profiles(store: State<'_, ProfileStore>) -> Vec<ProfileView> {
    store.list()
}

#[tauri::command]
pub fn save_profile(
    store: State<'_, ProfileStore>,
    profile: ProfileInput,
    password: Option<String>,
) -> Result<ProfileView, IpcError> {
    profiles::save_profile(&store, profile, password)
}

#[tauri::command]
pub fn delete_profile(
    store: State<'_, ProfileStore>,
    profile_id: String,
) -> Result<(), IpcError> {
    profiles::delete_profile(&store, &profile_id)
}

/// Test the saved Oracle profile with an on-demand worker.
///
/// The password goes to the worker on stdin. It is never returned to the UI,
/// written to the profile file, or passed as a process argument.
#[tauri::command]
pub async fn test_connection(
    app: tauri::AppHandle,
    profile_id: String,
) -> Result<ConnectionTestResult, IpcError> {
    let profile_id = profile_id.trim().to_string();
    if profile_id.is_empty() {
        return Err(IpcError::new(
            "profile_not_found",
            "Simpan profil dulu sebelum menguji koneksi.",
        ));
    }

    let store = app.state::<ProfileStore>();
    let profile = store.get(&profile_id).ok_or_else(|| {
        IpcError::new("profile_not_found", "Profil koneksi tidak ditemukan.")
    })?;
    let password = crate::credentials::read_password(&profile_id)?;
    let database = profiles::worker_database(&profile, &password);
    let task_id = test_task_id();
    let request = serde_json::json!({
        "protocol_version": sql_worker::PROTOCOL_VERSION,
        "task_id": task_id,
        "action": "test_connection",
        "payload": { "database": database },
    });

    drop(store);
    let test = tauri::async_runtime::spawn_blocking(move || sql_worker::test_connection(&request))
        .await
        .map_err(|error| {
            IpcError::new(
                "connection_test_failed",
                format!("Uji koneksi gagal dijalankan: {error}"),
            )
        })?;

    let store = app.state::<ProfileStore>();
    match test {
        Ok(elapsed_ms) => {
            if let Err(error) = store.mark_tested(&profile_id, true) {
                eprintln!("status uji profil tidak tersimpan: {}", error.message);
            }
            Ok(ConnectionTestResult {
                elapsed_ms,
                message: "Koneksi Oracle berhasil diuji.".to_string(),
            })
        }
        Err(error) => {
            if let Err(mark_error) = store.mark_tested(&profile_id, false) {
                eprintln!(
                    "status uji profil tidak tersimpan: {}",
                    mark_error.message
                );
            }
            Err(error)
        }
    }
}

fn test_task_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("test-{nanos}")
}
