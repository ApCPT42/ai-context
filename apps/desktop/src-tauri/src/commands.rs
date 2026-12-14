//! Tauri commands. Every input is validated in Rust, not only in the UI.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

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

/// Test a SQLite file with one `SELECT 1`, like the Oracle profile test.
#[tauri::command]
pub async fn test_sqlite_connection(
    database_path: String,
) -> Result<ConnectionTestResult, IpcError> {
    let path = sqlite_database_path(&database_path)?;
    let task_id = test_task_id();
    let request = serde_json::json!({
        "protocol_version": sql_worker::PROTOCOL_VERSION,
        "task_id": task_id,
        "action": "test_connection",
        "payload": {
            "database": { "driver": "sqlite", "path": path.to_string_lossy() }
        },
    });

    let elapsed_ms =
        tauri::async_runtime::spawn_blocking(move || sql_worker::test_connection(&request))
            .await
            .map_err(|error| {
                IpcError::new(
                    "connection_test_failed",
                    format!("Uji koneksi gagal dijalankan: {error}"),
                )
            })??;

    Ok(ConnectionTestResult {
        elapsed_ms,
        message: "Koneksi SQLite berhasil diuji.".to_string(),
    })
}

fn sqlite_database_path(raw: &str) -> Result<PathBuf, IpcError> {
    let path = PathBuf::from(raw.trim());
    if raw.trim().is_empty() || !path.is_absolute() {
        return Err(IpcError::new(
            "database_path_invalid",
            "Pilih file database SQLite dulu.",
        ));
    }
    if !path.is_file() {
        return Err(IpcError::new(
            "database_missing",
            "File database SQLite tidak ditemukan.",
        ));
    }
    Ok(path)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_file(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "ai-context-sqlite-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::write(&path, b"SQLite format 3\0").expect("file uji dibuat");
        path
    }

    #[test]
    fn sqlite_test_needs_an_absolute_existing_file() {
        assert_eq!(
            sqlite_database_path("")
                .expect_err("path kosong ditolak")
                .code,
            "database_path_invalid"
        );
        assert_eq!(
            sqlite_database_path("demo.sqlite")
                .expect_err("path relatif ditolak")
                .code,
            "database_path_invalid"
        );
        let missing = std::env::temp_dir().join("ai-context-tidak-ada.sqlite");
        assert_eq!(
            sqlite_database_path(&missing.to_string_lossy())
                .expect_err("file hilang ditolak")
                .code,
            "database_missing"
        );
    }

    #[test]
    fn sqlite_test_accepts_an_existing_file() {
        let path = temp_file("ok");
        assert_eq!(
            sqlite_database_path(&path.to_string_lossy()).expect("file ada"),
            path
        );
        let _ = fs::remove_file(path);
    }
}
