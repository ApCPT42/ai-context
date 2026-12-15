//! Tauri commands. Every input is validated in Rust, not only in the UI.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use tauri::{ipc::Channel, Manager, State};

use crate::profiles::{self, ConnectionTestResult, ProfileInput, ProfileStore, ProfileView};
use crate::sql_worker;
use crate::tasks::{self, TaskRegistry};
use crate::types::{IpcError, SourceScan, TaskEvent, TaskKind, TaskRequest, TaskSnapshot};

/// Largest number of files returned by one folder scan.
const MAX_SCAN_FILES: usize = 5_000;

#[tauri::command]
pub fn doc_engine_available() -> bool {
    file_conversion_4llm::doc_engine_available()
}

#[tauri::command]
pub fn installed_ocr_packs() -> Vec<file_conversion_4llm::OcrPack> {
    file_conversion_4llm::installed_ocr_packs()
}

/// Scan one user-chosen folder and return supported files in a stable order.
/// Subfolders are included. Symlinks are not followed, so a scan cannot loop.
#[tauri::command]
pub fn scan_conversion_sources(folder: String) -> Result<SourceScan, IpcError> {
    let raw = folder.trim();
    if raw.is_empty() {
        return Err(IpcError::new(
            "folder_missing",
            "Pilih folder sumber dulu.",
        ));
    }
    let root = PathBuf::from(raw);
    if !root.is_absolute() {
        return Err(IpcError::new(
            "folder_not_absolute",
            "Path folder sumber harus absolut.",
        ));
    }
    if !root.is_dir() {
        return Err(IpcError::new(
            "folder_not_found",
            "Folder sumber tidak ditemukan.",
        ));
    }

    let mut files = Vec::new();
    let mut skipped = 0usize;
    let mut truncated = false;
    if is_conversion_package(&root) {
        return Ok(SourceScan {
            files,
            skipped: 1,
            truncated,
        });
    }
    let mut pending = vec![root];
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let mut subfolders = Vec::new();
        for entry in entries {
            if files.len() >= MAX_SCAN_FILES {
                truncated = true;
                break;
            }
            let Ok(entry) = entry else {
                skipped += 1;
                continue;
            };
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                skipped += 1;
                continue;
            };
            if file_type.is_dir() {
                if is_conversion_package(&path) {
                    skipped += 1;
                } else {
                    subfolders.push(path);
                }
            } else if file_type.is_file() {
                let extension = path
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or_default();
                if file_conversion_4llm::is_supported_extension(extension) {
                    files.push(path.display().to_string());
                } else {
                    skipped += 1;
                }
            } else {
                // Symlinks and special files are skipped to avoid loops.
                skipped += 1;
            }
        }
        if truncated {
            break;
        }
        subfolders.sort();
        for subfolder in subfolders.into_iter().rev() {
            pending.push(subfolder);
        }
    }
    files.sort();

    Ok(SourceScan {
        files,
        skipped,
        truncated,
    })
}

/// True when a folder is an output package made by this app. A package has a
/// manifest with the package keys and a README next to it.
fn is_conversion_package(path: &Path) -> bool {
    let manifest = path.join("manifest.json");
    let Ok(metadata) = fs::metadata(&manifest) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > 256 * 1024 {
        return false;
    }
    if !path.join("README.md").is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(&manifest) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .is_some()
        && value
            .get("task_id")
            .and_then(serde_json::Value::as_str)
            .is_some()
        && value
            .get("source")
            .map(|source| {
                source.get("format").is_some() && source.get("sha256").is_some()
            })
            .unwrap_or(false)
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

    #[test]
    fn scan_finds_supported_files_recursively_and_counts_skips() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "ai-context-scan-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("sub")).expect("folder tes dibuat");
        fs::write(root.join("satu.txt"), b"a").unwrap();
        fs::write(root.join("sub").join("dua.pdf"), b"%PDF-1.4").unwrap();
        fs::write(root.join("abaikan.bin"), b"x").unwrap();

        let package = root.join("satu__task-lama");
        fs::create_dir_all(package.join("tables")).unwrap();
        fs::write(
            package.join("manifest.json"),
            r#"{"schema_version":1,"task_id":"task-lama","source":{"name":"satu.txt","format":"txt","sha256":"abc"},"status":"success","mode":"smart"}"#,
        )
        .unwrap();
        fs::write(package.join("README.md"), b"# pack").unwrap();
        fs::write(package.join("content.md"), b"isi paket").unwrap();
        fs::write(package.join("tables").join("data.csv"), b"a,b\n").unwrap();

        let scan = scan_conversion_sources(root.join("sub").display().to_string());
        assert!(scan.is_ok());
        let scan = scan_conversion_sources(root.display().to_string()).expect("scan berhasil");
        assert_eq!(scan.files.len(), 2);
        assert_eq!(scan.skipped, 2);
        assert!(!scan.truncated);
        assert!(scan.files[0].ends_with("satu.txt"));
        assert!(scan.files[1].ends_with("dua.pdf"));
        assert!(scan.files.iter().all(|path| !path.contains("task-lama")));

        let package_scan = scan_conversion_sources(package.display().to_string()).expect("scan paket");
        assert!(package_scan.files.is_empty());
        assert_eq!(package_scan.skipped, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
