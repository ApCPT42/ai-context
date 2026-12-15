//! In-memory task registry plus the two runners.
//!
//! `start_conversion` runs the Rust conversion engine, one file at a time.
//! `start_sql` runs the real Python worker: typed JSON request on stdin,
//! JSONL events on stdout, cancellation on stdin with a kill fallback.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use file_conversion_4llm::{
    ConvertRequest, Mode, OcrLanguage, Status as PackageStatus, convert,
};
use tauri::ipc::Channel;

use crate::profiles::{self, ProfileStore};
use crate::sql_worker::{self, WorkerControl};
use crate::types::{
    ArtifactRef, FileOutcome, FileStatus, FileWarning, IpcError, TaskEvent, TaskKind, TaskPhase,
    TaskRequest, TaskSnapshot, TaskStatus,
};

#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
const TICK: Duration = Duration::from_millis(250);
#[cfg(test)]
const TICKS: u32 = 12;
#[cfg(test)]
const MOCK_TOTAL_ROWS: u64 = 3000;
const FORMATS: [&str; 3] = ["csv", "xlsx", "json"];

#[derive(Default)]
pub struct TaskRegistry {
    tasks: Mutex<HashMap<String, TaskHandle>>,
}

#[derive(Clone)]
struct TaskHandle {
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<TaskSnapshot>>,
    control: Arc<Mutex<Option<WorkerControl>>>,
}

// Do not derive Debug here: `database` holds the Oracle password.
struct SqlPlan {
    sql: String,
    /// Database payload for the worker. Oracle passwords stay in memory and
    /// travel on stdin only.
    database: serde_json::Value,
    format: String,
    output_dir: PathBuf,
    filename: String,
}

/// Only usability checks live here. The output folder may sit on any drive:
/// the app has no folder allowlist (PRD APP-11), so drive letters are not
/// inspected at all.
pub fn validate(request: &TaskRequest) -> Result<(), IpcError> {
    if request.output_dir.trim().is_empty() {
        return Err(IpcError::new(
            "output_dir_missing",
            "Pilih folder output dulu sebelum memulai task.",
        ));
    }

    if !Path::new(&request.output_dir).is_absolute() {
        return Err(IpcError::new(
            "output_dir_not_absolute",
            "Folder output harus berupa path absolut.",
        ));
    }

    Ok(())
}

fn validate_sql(
    request: &TaskRequest,
    task_id: &str,
    profile_store: Option<&ProfileStore>,
) -> Result<SqlPlan, IpcError> {
    validate(request)?;

    let sql = request.sql.as_deref().unwrap_or("").trim();
    if sql.is_empty() {
        return Err(IpcError::new(
            "sql_missing",
            "Isi query dulu sebelum memulai ekspor.",
        ));
    }

    let format = request
        .format
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !FORMATS.contains(&format.as_str()) {
        return Err(IpcError::new(
            "format_unsupported",
            "Format harus csv, xlsx, atau json.",
        ));
    }

    let profile_id = request.profile_id.as_deref().unwrap_or("").trim();
    let database = if profile_id.is_empty() {
        let database_path = request.database_path.as_deref().unwrap_or("").trim();
        if database_path.is_empty() {
            return Err(IpcError::new(
                "database_path_missing",
                "Pilih file database SQLite atau profil Oracle dulu.",
            ));
        }
        let database = Path::new(database_path);
        if !database.is_absolute() {
            return Err(IpcError::new(
                "database_path_not_absolute",
                "Path database harus absolut.",
            ));
        }
        if !database.is_file() {
            return Err(IpcError::new(
                "database_not_found",
                "File database tidak ditemukan.",
            ));
        }
        serde_json::json!({ "driver": "sqlite", "path": database_path })
    } else {
        let store = profile_store.ok_or_else(|| {
            IpcError::new(
                "profile_store_unavailable",
                "Penyimpanan profil koneksi tidak tersedia.",
            )
        })?;
        let profile = store.get(profile_id).ok_or_else(|| {
            IpcError::new("profile_not_found", "Profil koneksi tidak ditemukan.")
        })?;
        if profile.driver != "oracle" {
            return Err(IpcError::new(
                "profile_driver_invalid",
                "Profil ini bukan profil Oracle.",
            ));
        }
        let password = crate::credentials::read_password(profile_id)?;
        profiles::worker_database(&profile, &password)
    };

    let stem = task_id.strip_prefix("task-").unwrap_or(task_id);
    Ok(SqlPlan {
        sql: sql.to_string(),
        database,
        filename: format!("hasil_{stem}.{format}"),
        format,
        output_dir: PathBuf::from(request.output_dir.trim()),
    })
}

struct ConversionPlan {
    sources: Vec<PathBuf>,
    output_dir: PathBuf,
    ocr_language: OcrLanguage,
}

/// Only usability checks live here: paths must be absolute and the output
/// folder must already be a folder. No folder allowlist is applied. A missing
/// file is not a batch error; `run_conversion` records it as a per-file failure
/// so the other files still convert (PRD FC-05).
fn validate_conversion(request: &TaskRequest) -> Result<ConversionPlan, IpcError> {
    validate(request)?;

    let output_dir = PathBuf::from(request.output_dir.trim());
    if !output_dir.is_dir() {
        return Err(IpcError::new(
            "output_dir_not_found",
            "Folder output tidak ditemukan. Pilih folder yang sudah ada.",
        ));
    }

    let mut sources = Vec::new();
    for source in &request.sources {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(IpcError::new(
                "source_not_absolute",
                "Path file sumber harus absolut.",
            ));
        }
        sources.push(path);
    }

    if sources.is_empty() {
        return Err(IpcError::new(
            "sources_missing",
            "Pilih minimal satu file untuk dikonversi.",
        ));
    }

    let ocr_language = match request.ocr_language.as_deref() {
        None => file_conversion_4llm::default_ocr_language(),
        Some(value) if value.trim().is_empty() => file_conversion_4llm::default_ocr_language(),
        Some(value) => OcrLanguage::from_code(value).ok_or_else(|| {
            IpcError::new(
                "ocr_language_unsupported",
                "Bahasa OCR harus Indonesia (id) atau English (en).",
            )
        })?,
    };

    Ok(ConversionPlan {
        sources,
        output_dir,
        ocr_language,
    })
}

/// Real conversion through the Rust engine. Files run one at a time, and a
/// cancel stops the queue after the file that is already running. One failed
/// file never stops the batch (PRD FC-05); the task only fails when every file
/// fails.
pub fn start_conversion(
    registry: &TaskRegistry,
    request: TaskRequest,
    channel: Channel<TaskEvent>,
) -> Result<TaskSnapshot, IpcError> {
    let task_id = next_task_id();
    let plan = validate_conversion(&request)?;
    let total = plan.sources.len() as u64;

    let snapshot = TaskSnapshot {
        task_id: task_id.clone(),
        kind: TaskKind::Conversion,
        status: TaskStatus::Queued,
        phase: TaskPhase::Queued,
        output_dir: request.output_dir.clone(),
        rows: 0,
        total_rows: Some(total),
        percent: None,
        elapsed_ms: 0,
        message: None,
        artifacts: Vec::new(),
        files: Vec::new(),
    };

    let handle = TaskHandle {
        cancel: Arc::new(AtomicBool::new(false)),
        state: Arc::new(Mutex::new(snapshot.clone())),
        control: Arc::new(Mutex::new(None)),
    };

    registry.with_tasks(|tasks| tasks.insert(task_id.clone(), handle.clone()));

    let owned_id = task_id.clone();
    std::thread::spawn(move || {
        run_conversion(owned_id, plan, channel, handle.cancel, handle.state);
    });

    Ok(snapshot)
}

fn run_conversion(
    task_id: String,
    plan: ConversionPlan,
    channel: Channel<TaskEvent>,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<TaskSnapshot>>,
) {
    let started = Instant::now();
    let total = plan.sources.len() as u64;
    let mut seq: u64 = 0;

    seq += 1;
    send(
        &channel,
        TaskEvent::Started {
            task_id: task_id.clone(),
            seq,
            kind: TaskKind::Conversion,
            phase: TaskPhase::Execute,
        },
    );
    update(&state, |snapshot| {
        snapshot.status = TaskStatus::Running;
        snapshot.phase = TaskPhase::Execute;
        snapshot.total_rows = Some(total);
    });

    let mut artifacts: Vec<ArtifactRef> = Vec::new();
    let mut files: Vec<FileOutcome> = Vec::new();
    let mut partial_packages = 0u64;
    let mut failed_files = 0u64;

    for (index, source) in plan.sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            finish_conversion_cancelled(&task_id, &channel, &state, started, seq);
            return;
        }

        // FC-05: a bad file never stops the batch. Every file gets its own
        // outcome, and the loop always moves on to the next source.
        let (file, artifact) = convert_source(
            source,
            &plan.output_dir,
            &task_id,
            plan.ocr_language,
        );
        match file.status {
            FileStatus::Failed => failed_files += 1,
            FileStatus::Partial => partial_packages += 1,
            FileStatus::Success => {}
        }
        if let Some(artifact) = artifact {
            artifacts.push(artifact);
        }
        files.push(file.clone());

        seq += 1;
        send(
            &channel,
            TaskEvent::FileFinished {
                task_id: task_id.clone(),
                seq,
                file,
            },
        );
        update(&state, |snapshot| {
            snapshot.files = files.clone();
        });

        let done = (index + 1) as u64;
        let percent = (done * 100 / total) as u8;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        seq += 1;
        send(
            &channel,
            TaskEvent::Progress {
                task_id: task_id.clone(),
                seq,
                phase: TaskPhase::Execute,
                rows: Some(done),
                total_rows: Some(total),
                percent: Some(percent),
                elapsed_ms,
            },
        );
        update(&state, |snapshot| {
            snapshot.phase = TaskPhase::Execute;
            snapshot.rows = done;
            snapshot.percent = Some(percent);
            snapshot.elapsed_ms = elapsed_ms;
        });
    }

    if cancel.load(Ordering::Relaxed) {
        finish_conversion_cancelled(&task_id, &channel, &state, started, seq);
        return;
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;

    // The task fails only when nothing usable was written. Some failures with
    // at least one package still count as a finished batch with warnings.
    if failed_files == total {
        let message = format!(
            "Konversi gagal. Semua {total} file gagal. Lihat daftar file untuk alasannya."
        );
        seq += 1;
        send(
            &channel,
            TaskEvent::Failed {
                task_id: task_id.clone(),
                seq,
                code: "batch_failed".to_string(),
                message: message.clone(),
            },
        );
        update(&state, |snapshot| {
            snapshot.status = TaskStatus::Failed;
            snapshot.phase = TaskPhase::Publish;
            snapshot.rows = total;
            snapshot.percent = Some(100);
            snapshot.elapsed_ms = elapsed_ms;
            snapshot.files = files;
            snapshot.message = Some(message);
        });
        return;
    }

    let mut message = if failed_files == 0 {
        format!("Konversi selesai. {total} paket sudah ditulis.")
    } else {
        let succeeded = total - failed_files;
        format!("Konversi selesai. {succeeded} dari {total} file berhasil, {failed_files} gagal.")
    };
    if partial_packages > 0 {
        message.push_str(&format!(" {partial_packages} paket berstatus partial."));
    }

    seq += 1;
    send(
        &channel,
        TaskEvent::Completed {
            task_id: task_id.clone(),
            seq,
            elapsed_ms,
            artifacts: artifacts.clone(),
        },
    );
    update(&state, |snapshot| {
        snapshot.status = TaskStatus::Succeeded;
        snapshot.phase = TaskPhase::Publish;
        snapshot.rows = total;
        snapshot.percent = Some(100);
        snapshot.elapsed_ms = elapsed_ms;
        snapshot.artifacts = artifacts;
        snapshot.files = files;
        snapshot.message = Some(message);
    });
}

/// Convert one source file and describe the result without failing the batch.
fn convert_source(
    source: &Path,
    output_dir: &Path,
    task_id: &str,
    ocr_language: OcrLanguage,
) -> (FileOutcome, Option<ArtifactRef>) {
    let name = file_label(source);
    let source_path = source.display().to_string();

    if !source.is_file() {
        return (
            FileOutcome {
                source: source_path,
                name,
                status: FileStatus::Failed,
                artifact: None,
                code: Some("source_not_found".to_string()),
                message: Some("File sumber tidak ditemukan atau bukan file.".to_string()),
                warnings: Vec::new(),
            },
            None,
        );
    }

    let request = ConvertRequest::new(source, output_dir, task_id)
        .with_mode(Mode::Smart)
        .with_ocr_language(ocr_language);

    match convert(&request) {
        Ok(outcome) => {
            let partial = outcome.manifest.status == PackageStatus::Partial;
            let warnings = outcome
                .manifest
                .warnings
                .iter()
                .map(|warning| FileWarning {
                    code: warning.code.clone(),
                    message: truncate(&warning.message, 500),
                })
                .collect();
            let artifact = ArtifactRef {
                kind: if partial {
                    "package_partial".to_string()
                } else {
                    "package".to_string()
                },
                path: outcome.package_dir.display().to_string(),
            };
            (
                FileOutcome {
                    source: source_path,
                    name,
                    status: if partial {
                        FileStatus::Partial
                    } else {
                        FileStatus::Success
                    },
                    artifact: Some(artifact.path.clone()),
                    code: None,
                    message: None,
                    warnings,
                },
                Some(artifact),
            )
        }
        Err(error) => (
            FileOutcome {
                source: source_path,
                name,
                status: FileStatus::Failed,
                artifact: None,
                code: Some(error.code().to_string()),
                message: Some(truncate(&error.to_string(), 500)),
                warnings: Vec::new(),
            },
            None,
        ),
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn finish_conversion_cancelled(
    task_id: &str,
    channel: &Channel<TaskEvent>,
    state: &Mutex<TaskSnapshot>,
    started: Instant,
    mut seq: u64,
) {
    let elapsed_ms = started.elapsed().as_millis() as u64;
    seq += 1;

    send(
        channel,
        TaskEvent::Cancelled {
            task_id: task_id.to_string(),
            seq,
            elapsed_ms,
        },
    );
    update(state, |snapshot| {
        snapshot.status = TaskStatus::Cancelled;
        snapshot.elapsed_ms = elapsed_ms;
        snapshot.message =
            Some("Konversi dibatalkan. Paket yang sudah selesai tetap ada.".to_string());
    });
}

/// Mock conversion task for tests only. It writes no file.
#[cfg(test)]
pub fn start_mock(
    registry: &TaskRegistry,
    request: TaskRequest,
    channel: Channel<TaskEvent>,
) -> Result<TaskSnapshot, IpcError> {
    validate(&request)?;

    let task_id = next_task_id();
    let snapshot = TaskSnapshot {
        task_id: task_id.clone(),
        kind: request.kind,
        status: TaskStatus::Queued,
        phase: TaskPhase::Queued,
        output_dir: request.output_dir.clone(),
        rows: 0,
        total_rows: Some(MOCK_TOTAL_ROWS),
        percent: None,
        elapsed_ms: 0,
        message: None,
        artifacts: Vec::new(),
        files: Vec::new(),
    };

    let handle = TaskHandle {
        cancel: Arc::new(AtomicBool::new(false)),
        state: Arc::new(Mutex::new(snapshot.clone())),
        control: Arc::new(Mutex::new(None)),
    };

    registry.with_tasks(|tasks| tasks.insert(task_id.clone(), handle.clone()));

    let owned_id = task_id.clone();
    std::thread::spawn(move || {
        run_mock(owned_id, request, channel, handle.cancel, handle.state);
    });

    Ok(snapshot)
}

/// Real SQL export through the Python worker. SQLite only in this phase.
pub fn start_sql(
    registry: &TaskRegistry,
    profile_store: &ProfileStore,
    request: TaskRequest,
    channel: Channel<TaskEvent>,
) -> Result<TaskSnapshot, IpcError> {
    let task_id = next_task_id();
    let plan = validate_sql(&request, &task_id, Some(profile_store))?;

    let snapshot = TaskSnapshot {
        task_id: task_id.clone(),
        kind: TaskKind::SqlExport,
        status: TaskStatus::Queued,
        phase: TaskPhase::Queued,
        output_dir: request.output_dir.clone(),
        rows: 0,
        total_rows: None,
        percent: None,
        elapsed_ms: 0,
        message: None,
        artifacts: Vec::new(),
        files: Vec::new(),
    };

    let handle = TaskHandle {
        cancel: Arc::new(AtomicBool::new(false)),
        state: Arc::new(Mutex::new(snapshot.clone())),
        control: Arc::new(Mutex::new(None)),
    };

    registry.with_tasks(|tasks| tasks.insert(task_id.clone(), handle.clone()));

    let owned_id = task_id.clone();
    std::thread::spawn(move || {
        run_sql(
            owned_id,
            plan,
            channel,
            handle.cancel,
            handle.state,
            handle.control,
        );
    });

    Ok(snapshot)
}

pub fn cancel(registry: &TaskRegistry, task_id: &str) -> Result<(), IpcError> {
    let (cancel_flag, state, control) = registry
        .with_tasks(|tasks| {
            tasks.get(task_id).map(|handle| {
                (
                    handle.cancel.clone(),
                    Arc::clone(&handle.state),
                    Arc::clone(&handle.control),
                )
            })
        })
        .ok_or_else(|| IpcError::new("task_not_found", "Task tidak ditemukan."))?;

    cancel_flag.store(true, Ordering::Relaxed);

    let worker = control
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if let Some(worker) = worker {
        worker.request_cancel(task_id);
    }

    update(&state, |snapshot| {
        if snapshot.status == TaskStatus::Running {
            snapshot.status = TaskStatus::Cancelling;
        }
    });

    Ok(())
}

pub fn snapshot(registry: &TaskRegistry, task_id: &str) -> Result<TaskSnapshot, IpcError> {
    registry
        .with_tasks(|tasks| tasks.get(task_id).map(|handle| read(&handle.state)))
        .ok_or_else(|| IpcError::new("task_not_found", "Task tidak ditemukan."))
}

fn run_sql(
    task_id: String,
    plan: SqlPlan,
    channel: Channel<TaskEvent>,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<TaskSnapshot>>,
    control_slot: Arc<Mutex<Option<WorkerControl>>>,
) {
    let mut seq = 0u64;

    let command = match sql_worker::resolve() {
        Ok(command) => command,
        Err(error) => {
            seq += 1;
            finish_failed(&task_id, &channel, &state, seq, &error.code, &error.message);
            return;
        }
    };

    let mut worker = match sql_worker::spawn(&command) {
        Ok(worker) => worker,
        Err(error) => {
            seq += 1;
            finish_failed(&task_id, &channel, &state, seq, &error.code, &error.message);
            return;
        }
    };

    let control = worker.control.clone();
    *control_slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(control.clone());

    let request = serde_json::json!({
        "protocol_version": sql_worker::PROTOCOL_VERSION,
        "task_id": task_id,
        "action": "export_query",
        "payload": {
            "database": plan.database,
            "format": plan.format,
            "sql": plan.sql,
            "output_dir": plan.output_dir.display().to_string(),
            "filename": plan.filename,
        }
    });

    if let Err(error) = worker.send_request(&request) {
        let _ = worker.finish();
        seq += 1;
        finish_failed(&task_id, &channel, &state, seq, &error.code, &error.message);
        return;
    }

    if cancel.load(Ordering::Relaxed) {
        control.request_cancel(&task_id);
    }

    let mut artifacts: Vec<ArtifactRef> = Vec::new();
    let mut terminal = false;

    loop {
        match worker.next_event() {
            Err(message) => {
                seq += 1;
                finish_failed(&task_id, &channel, &state, seq, "worker_protocol", &message);
                terminal = true;
                break;
            }
            Ok(None) => break,
            Ok(Some(event)) => {
                if event.task_id != task_id {
                    seq += 1;
                    finish_failed(
                        &task_id,
                        &channel,
                        &state,
                        seq,
                        "worker_protocol",
                        "Task ID dari worker tidak cocok.",
                    );
                    terminal = true;
                    break;
                }

                seq = event.seq;
                match event.event.as_str() {
                    "started" => {
                        let phase = event.phase.unwrap_or(TaskPhase::Connect);
                        send(
                            &channel,
                            TaskEvent::Started {
                                task_id: task_id.clone(),
                                seq,
                                kind: TaskKind::SqlExport,
                                phase,
                            },
                        );
                        update(&state, |snapshot| {
                            snapshot.status = TaskStatus::Running;
                            snapshot.phase = phase;
                        });
                    }
                    "progress" => {
                        let phase = event.phase.unwrap_or(TaskPhase::FetchExport);
                        let rows = event.rows.unwrap_or(0);
                        let elapsed_ms = event.elapsed_ms.unwrap_or(0);
                        send(
                            &channel,
                            TaskEvent::Progress {
                                task_id: task_id.clone(),
                                seq,
                                phase,
                                rows: Some(rows),
                                total_rows: event.total_rows,
                                percent: event.percent,
                                elapsed_ms,
                            },
                        );
                        update(&state, |snapshot| {
                            snapshot.phase = phase;
                            snapshot.rows = rows;
                            snapshot.total_rows = event.total_rows;
                            snapshot.percent = event.percent;
                            snapshot.elapsed_ms = elapsed_ms;
                        });
                    }
                    "artifact_ready" => match event.artifact {
                        Some(artifact) if output_artifact(&artifact.path, &plan.output_dir) => {
                            artifacts.push(ArtifactRef {
                                kind: artifact.kind,
                                path: artifact.path,
                            });
                        }
                        _ => {
                            seq += 1;
                            finish_failed(
                                &task_id,
                                &channel,
                                &state,
                                seq,
                                "artifact_invalid",
                                "Worker mengembalikan path output yang tidak valid.",
                            );
                            terminal = true;
                            break;
                        }
                    },
                    "completed" => {
                        let rows = event.rows.unwrap_or(0);
                        let elapsed_ms = event.elapsed_ms.unwrap_or(0);
                        if artifacts.is_empty()
                            || !artifacts
                                .iter()
                                .all(|artifact| output_artifact(&artifact.path, &plan.output_dir))
                        {
                            seq += 1;
                            finish_failed(
                                &task_id,
                                &channel,
                                &state,
                                seq,
                                "artifact_missing",
                                "File hasil tidak ditemukan setelah ekspor.",
                            );
                        } else {
                            send(
                                &channel,
                                TaskEvent::Completed {
                                    task_id: task_id.clone(),
                                    seq,
                                    elapsed_ms,
                                    artifacts: artifacts.clone(),
                                },
                            );
                            update(&state, |snapshot| {
                                snapshot.status = TaskStatus::Succeeded;
                                snapshot.phase = TaskPhase::Publish;
                                snapshot.rows = rows;
                                snapshot.percent = Some(100);
                                snapshot.elapsed_ms = elapsed_ms;
                                snapshot.artifacts = artifacts.clone();
                                snapshot.message =
                                    Some("Ekspor selesai. File hasil sudah ditulis.".to_string());
                            });
                        }
                        terminal = true;
                        break;
                    }
                    "cancelled" => {
                        let elapsed_ms = event.elapsed_ms.unwrap_or(0);
                        send(
                            &channel,
                            TaskEvent::Cancelled {
                                task_id: task_id.clone(),
                                seq,
                                elapsed_ms,
                            },
                        );
                        update(&state, |snapshot| {
                            snapshot.status = TaskStatus::Cancelled;
                            snapshot.elapsed_ms = elapsed_ms;
                            snapshot.message =
                                Some("Ekspor dibatalkan. File sementara sudah dihapus.".to_string());
                        });
                        terminal = true;
                        break;
                    }
                    "error" => {
                        let code = event.code.unwrap_or_else(|| "worker_error".to_string());
                        let message = event
                            .message
                            .unwrap_or_else(|| "Worker SQL melaporkan error.".to_string());
                        finish_failed(&task_id, &channel, &state, seq, &code, &message);
                        terminal = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let exit = worker.finish();
    let tail = worker.stderr_tail();
    if !tail.trim().is_empty() {
        eprintln!("worker sql stderr: {tail}");
    }
    *control_slot.lock().unwrap_or_else(|poison| poison.into_inner()) = None;

    if !terminal {
        seq += 1;
        let message = match exit {
            Some(code) => format!("Worker SQL berhenti tanpa status akhir (exit {code})."),
            None => "Worker SQL berhenti tanpa status akhir.".to_string(),
        };
        finish_failed(&task_id, &channel, &state, seq, "worker_exit", &message);
    }
}

fn output_artifact(path: &str, output_dir: &Path) -> bool {
    let candidate = Path::new(path);
    if !candidate.is_absolute() || !candidate.is_file() {
        return false;
    }
    let Some(parent) = candidate.parent() else {
        return false;
    };
    match (parent.canonicalize(), output_dir.canonicalize()) {
        (Ok(parent), Ok(root)) => parent == root,
        _ => false,
    }
}

fn finish_failed(
    task_id: &str,
    channel: &Channel<TaskEvent>,
    state: &Mutex<TaskSnapshot>,
    seq: u64,
    code: &str,
    message: &str,
) {
    let message = truncate(message, 500);
    send(
        channel,
        TaskEvent::Failed {
            task_id: task_id.to_string(),
            seq,
            code: code.to_string(),
            message: message.clone(),
        },
    );
    update(state, |snapshot| {
        snapshot.status = TaskStatus::Failed;
        snapshot.message = Some(message);
    });
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        text.chars().take(limit).collect()
    }
}

impl TaskRegistry {
    fn with_tasks<R>(&self, action: impl FnOnce(&mut HashMap<String, TaskHandle>) -> R) -> R {
        let mut tasks = self.tasks.lock().unwrap_or_else(|poison| poison.into_inner());
        action(&mut tasks)
    }
}

#[cfg(test)]
fn run_mock(
    task_id: String,
    request: TaskRequest,
    channel: Channel<TaskEvent>,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<TaskSnapshot>>,
) {
    let started = Instant::now();
    let mut seq: u64 = 0;

    seq += 1;
    send(
        &channel,
        TaskEvent::Started {
            task_id: task_id.clone(),
            seq,
            kind: request.kind,
            phase: TaskPhase::Connect,
        },
    );
    update(&state, |snapshot| {
        snapshot.status = TaskStatus::Running;
        snapshot.phase = TaskPhase::Connect;
        snapshot.message = Some("Task palsu berjalan. Tidak ada file yang ditulis.".to_string());
    });

    for tick in 1..=TICKS {
        if cancel.load(Ordering::Relaxed) {
            finish_cancelled(&task_id, &channel, &state, started, seq);
            return;
        }

        std::thread::sleep(TICK);

        let phase = match tick {
            1..=2 => TaskPhase::Connect,
            3..=7 => TaskPhase::Execute,
            8..=10 => TaskPhase::FetchExport,
            _ => TaskPhase::Publish,
        };
        let rows = u64::from(tick) * 250;
        let percent = (tick * 100 / TICKS) as u8;
        let elapsed_ms = started.elapsed().as_millis() as u64;

        seq += 1;
        send(
            &channel,
            TaskEvent::Progress {
                task_id: task_id.clone(),
                seq,
                phase,
                rows: Some(rows),
                total_rows: Some(MOCK_TOTAL_ROWS),
                percent: Some(percent),
                elapsed_ms,
            },
        );
        update(&state, |snapshot| {
            snapshot.status = TaskStatus::Running;
            snapshot.phase = phase;
            snapshot.rows = rows;
            snapshot.percent = Some(percent);
            snapshot.elapsed_ms = elapsed_ms;
        });
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let artifacts = mock_artifacts(&request);

    seq += 1;
    send(
        &channel,
        TaskEvent::Completed {
            task_id: task_id.clone(),
            seq,
            elapsed_ms,
            artifacts: artifacts.clone(),
        },
    );
    update(&state, |snapshot| {
        snapshot.status = TaskStatus::Succeeded;
        snapshot.phase = TaskPhase::Publish;
        snapshot.rows = MOCK_TOTAL_ROWS;
        snapshot.percent = Some(100);
        snapshot.elapsed_ms = elapsed_ms;
        snapshot.artifacts = artifacts;
        snapshot.message = Some("Task palsu selesai. Tidak ada file yang ditulis.".to_string());
    });
}

#[cfg(test)]
fn finish_cancelled(
    task_id: &str,
    channel: &Channel<TaskEvent>,
    state: &Mutex<TaskSnapshot>,
    started: Instant,
    mut seq: u64,
) {
    let elapsed_ms = started.elapsed().as_millis() as u64;
    seq += 1;

    send(
        channel,
        TaskEvent::Cancelled {
            task_id: task_id.to_string(),
            seq,
            elapsed_ms,
        },
    );
    update(state, |snapshot| {
        snapshot.status = TaskStatus::Cancelled;
        snapshot.elapsed_ms = elapsed_ms;
        snapshot.message = Some("Task dibatalkan. Tidak ada file yang ditulis.".to_string());
    });
}

#[cfg(test)]
fn mock_artifacts(request: &TaskRequest) -> Vec<ArtifactRef> {
    let root = Path::new(&request.output_dir);
    let label = if request.label.trim().is_empty() {
        "mock".to_string()
    } else {
        request.label.clone()
    };

    let artifact = match request.kind {
        TaskKind::Conversion => ArtifactRef {
            kind: "mock_manifest".to_string(),
            path: root
                .join(format!("{label}__mock"))
                .join("manifest.json")
                .display()
                .to_string(),
        },
        TaskKind::SqlExport => ArtifactRef {
            kind: "mock_csv".to_string(),
            path: root.join(format!("{label}__mock.csv")).display().to_string(),
        },
    };

    vec![artifact]
}

fn send(channel: &Channel<TaskEvent>, event: TaskEvent) {
    if let Err(error) = channel.send(event) {
        eprintln!("task event tidak terkirim: {error}");
    }
}

fn update(state: &Mutex<TaskSnapshot>, change: impl FnOnce(&mut TaskSnapshot)) {
    let mut snapshot = state.lock().unwrap_or_else(|poison| poison.into_inner());
    change(&mut snapshot);
}

fn read(state: &Mutex<TaskSnapshot>) -> TaskSnapshot {
    state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

fn next_task_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("task-{nanos}-{counter}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(output_dir: &str) -> TaskRequest {
        TaskRequest {
            kind: TaskKind::Conversion,
            output_dir: output_dir.to_string(),
            sources: Vec::new(),
            label: "demo".to_string(),
            format: None,
            sql: None,
            database_path: None,
            profile_id: None,
            ocr_language: None,
        }
    }

    fn sql_request(output_dir: &Path, database: &Path) -> TaskRequest {
        TaskRequest {
            kind: TaskKind::SqlExport,
            output_dir: output_dir.display().to_string(),
            sources: Vec::new(),
            label: "demo".to_string(),
            format: Some("csv".to_string()),
            sql: Some("SELECT kode AS KODE, nama AS NAMA FROM demo ORDER BY kode".to_string()),
            database_path: Some(database.display().to_string()),
            profile_id: None,
            ocr_language: None,
        }
    }

    #[test]
    fn empty_output_dir_is_rejected() {
        let error = validate(&request("")).expect_err("empty path is rejected");
        assert_eq!(error.code, "output_dir_missing");
    }

    #[test]
    fn relative_output_dir_is_rejected() {
        let error = validate(&request("hasil")).expect_err("relative path is rejected");
        assert_eq!(error.code, "output_dir_not_absolute");
    }

    #[test]
    fn any_absolute_folder_is_accepted() {
        for path in ["C:\\hasil", "D:\\hasil", "F:\\folder kantor\\output"] {
            assert!(validate(&request(path)).is_ok(), "{path} harus diterima");
        }
    }

    #[test]
    fn sql_requires_a_query_and_a_real_database() {
        let root = test_dir("validasi-sql");
        let missing = root.join("tidak-ada.sqlite");
        let mut sql = sql_request(&root, &missing);

        assert_eq!(
            validate_sql(&sql, "task-1", None).err().map(|error| error.code),
            Some("database_not_found".to_string())
        );

        std::fs::write(&missing, b"bukan database").expect("file dummy dibuat");
        assert!(validate_sql(&sql, "task-1", None).is_ok());

        sql.sql = Some("   ".to_string());
        assert_eq!(
            validate_sql(&sql, "task-1", None).err().map(|error| error.code),
            Some("sql_missing".to_string())
        );

        sql.sql = Some("SELECT 1".to_string());
        sql.format = Some("parquet".to_string());
        assert_eq!(
            validate_sql(&sql, "task-1", None).err().map(|error| error.code),
            Some("format_unsupported".to_string())
        );

        sql.format = Some("json".to_string());
        let plan = validate_sql(&sql, "task-123", None).expect("plan valid");
        assert_eq!(plan.filename, "hasil_123.json");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn oracle_profile_needs_a_stored_password() {
        let root = test_dir("profil-sql");
        let store = profiles::ProfileStore::load(root.join("profiles.json"))
            .expect("penyimpanan profil dibuat");
        let saved = profiles::save_profile(
            &store,
            profiles::ProfileInput {
                id: String::new(),
                name: "Oracle uji".to_string(),
                driver: "oracle".to_string(),
                host: "127.0.0.1".to_string(),
                port: 1521,
                connect_type: "service_name".to_string(),
                service_name: "XE".to_string(),
                sid: String::new(),
                username: "demo".to_string(),
                oracle_client_dir: String::new(),
            },
            None,
        )
        .expect("profil disimpan");

        let mut sql = sql_request(&root.join("out"), &root.join("tidak-ada.sqlite"));
        sql.database_path = None;
        sql.profile_id = Some(saved.profile.id);

        let error = validate_sql(&sql, "task-1", Some(&store))
            .err()
            .expect("password wajib ada");
        assert_eq!(error.code, "password_missing");

        let _ = std::fs::remove_dir_all(&root);
    }

    struct Collector {
        events: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    impl Collector {
        fn new() -> (Self, Channel<TaskEvent>) {
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&events);
            let channel = Channel::<TaskEvent>::new(move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(text) = body {
                    let value = serde_json::from_str(&text).expect("event adalah JSON");
                    sink.lock().unwrap_or_else(|p| p.into_inner()).push(value);
                }
                Ok(())
            });
            (Self { events }, channel)
        }

        fn events(&self) -> Vec<serde_json::Value> {
            self.events
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }

        fn names(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .map(|event| event["event"].as_str().unwrap_or("?").to_string())
                .collect()
        }

        fn wait_for(&self, name: &str) {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if self.names().iter().any(|event| event == name) {
                    return;
                }
                assert!(Instant::now() < deadline, "event {name} tidak muncul");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    fn test_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("{label}-{}", next_task_id()));
        std::fs::create_dir_all(&path).expect("folder tes dibuat");
        path
    }

    #[test]
    fn mock_task_streams_progress_then_completes() {
        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();

        let started = start_mock(&registry, request("C:\\hasil"), channel).expect("task mulai");
        assert_eq!(started.status, TaskStatus::Queued);

        collector.wait_for("completed");

        let names = collector.names();
        assert_eq!(names.first().map(String::as_str), Some("started"));
        assert_eq!(names.last().map(String::as_str), Some("completed"));
        assert!(names.iter().filter(|name| *name == "progress").count() >= TICKS as usize - 1);

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Succeeded);
        assert_eq!(finished.percent, Some(100));
        assert_eq!(finished.artifacts.len(), 1);
        assert!(finished.artifacts[0].path.starts_with("C:\\hasil"));
    }

    #[test]
    fn cancel_stops_the_mock_task_before_completion() {
        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();

        let started = start_mock(&registry, request("D:\\hasil"), channel).expect("task mulai");
        cancel(&registry, &started.task_id).expect("cancel diterima");

        collector.wait_for("cancelled");

        let names = collector.names();
        assert!(!names.iter().any(|name| name == "completed"));
        assert_eq!(
            snapshot(&registry, &started.task_id).expect("snapshot ada").status,
            TaskStatus::Cancelled
        );
        assert_eq!(
            snapshot(&registry, "tidak-ada").err().map(|error| error.code),
            Some("task_not_found".to_string())
        );
    }

    #[test]
    fn conversion_needs_files_and_a_real_output_folder() {
        let root = test_dir("validasi-konversi");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");
        let source = root.join("catatan.txt");
        std::fs::write(&source, b"halo\n").expect("file sumber dibuat");

        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![source.display().to_string()];
        assert!(validate_conversion(&conversion).is_ok());

        conversion.sources.clear();
        assert_eq!(
            validate_conversion(&conversion).err().map(|error| error.code),
            Some("sources_missing".to_string())
        );

        // FC-05: a missing file is not a batch-level error. The run reports it
        // per file and keeps the other files going.
        conversion.sources = vec![root.join("hilang.txt").display().to_string()];
        assert!(validate_conversion(&conversion).is_ok());

        conversion.sources = vec![source.display().to_string()];
        conversion.output_dir = root.join("tidak-ada").display().to_string();
        assert_eq!(
            validate_conversion(&conversion).err().map(|error| error.code),
            Some("output_dir_not_found".to_string())
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn conversion_ocr_language_is_validated() {
        let root = test_dir("validasi-ocr");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");

        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![root.join("scan.pdf").display().to_string()];

        conversion.ocr_language = Some("en-US".to_string());
        assert_eq!(
            validate_conversion(&conversion)
                .expect("English accepted")
                .ocr_language,
            OcrLanguage::En
        );

        conversion.ocr_language = Some("id".to_string());
        assert_eq!(
            validate_conversion(&conversion)
                .expect("Indonesian accepted")
                .ocr_language,
            OcrLanguage::Id
        );

        conversion.ocr_language = None;
        assert_eq!(
            validate_conversion(&conversion)
                .expect("default accepted")
                .ocr_language,
            file_conversion_4llm::default_ocr_language()
        );

        conversion.ocr_language = Some("fr".to_string());
        assert_eq!(
            validate_conversion(&conversion)
                .err()
                .map(|error| error.code),
            Some("ocr_language_unsupported".to_string())
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn conversion_task_writes_a_package() {
        let root = test_dir("konversi");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");
        let source = root.join("laporan 2026.csv");
        std::fs::write(&source, b"kode,nama\n001,Budi\n").expect("file sumber dibuat");

        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();
        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![source.display().to_string()];

        let started = start_conversion(&registry, conversion, channel).expect("task mulai");
        collector.wait_for("completed");

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Succeeded);
        assert_eq!(finished.rows, 1);
        assert_eq!(finished.total_rows, Some(1));
        assert_eq!(finished.percent, Some(100));
        assert_eq!(finished.artifacts.len(), 1);
        assert_eq!(finished.artifacts[0].kind, "package");

        let package = PathBuf::from(&finished.artifacts[0].path);
        assert!(package.join("manifest.json").is_file());
        assert!(package.join("tables/laporan 2026.csv").is_file());

        let readme = std::fs::read_to_string(package.join("README.md")).expect("README ada");
        assert!(readme.contains("tables/laporan%202026.csv"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn conversion_marks_packages_with_warnings() {
        let root = test_dir("konversi-partial");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");
        let source = root.join("ragged.csv");
        std::fs::write(&source, b"a,b\n1\n").expect("file sumber dibuat");

        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();
        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![source.display().to_string()];

        let started = start_conversion(&registry, conversion, channel).expect("task mulai");
        collector.wait_for("completed");

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Succeeded);
        assert_eq!(finished.artifacts.len(), 1);
        assert_eq!(finished.artifacts[0].kind, "package_partial");
        assert!(
            finished
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("partial")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_continues_after_a_malformed_file() {
        let root = test_dir("konversi-batch");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");

        let good = root.join("baik.csv");
        std::fs::write(&good, b"kode,nama\n001,Budi\n").expect("file sumber dibuat");
        let bad = root.join("rusak.json");
        std::fs::write(&bad, b"{ bukan json").expect("file rusak dibuat");
        let missing = root.join("hilang.txt");

        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();
        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![
            bad.display().to_string(),
            good.display().to_string(),
            missing.display().to_string(),
        ];

        let started = start_conversion(&registry, conversion, channel).expect("task mulai");
        collector.wait_for("completed");

        let finished: Vec<serde_json::Value> = collector
            .events()
            .into_iter()
            .filter(|event| event["event"] == "file_finished")
            .collect();
        assert_eq!(finished.len(), 3, "setiap file punya satu hasil");
        assert_eq!(finished[0]["file"]["name"], "rusak.json");
        assert_eq!(finished[0]["file"]["status"], "failed");
        assert_eq!(finished[0]["file"]["code"], "invalid_json");
        assert_eq!(finished[1]["file"]["status"], "success");
        assert_eq!(finished[2]["file"]["status"], "failed");
        assert_eq!(finished[2]["file"]["code"], "source_not_found");

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Succeeded);
        assert_eq!(finished.rows, 3);
        assert_eq!(finished.files.len(), 3);
        assert_eq!(finished.artifacts.len(), 1);
        let message = finished.message.unwrap_or_default();
        assert!(message.contains("1 dari 3"), "{message}");
        assert!(message.contains("2 gagal"), "{message}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_fails_only_when_every_file_fails() {
        let root = test_dir("konversi-gagal");
        let output = root.join("out");
        std::fs::create_dir(&output).expect("folder output dibuat");
        let first = root.join("satu.json");
        std::fs::write(&first, b"bukan json").expect("file rusak dibuat");
        let second = root.join("dua.json");
        std::fs::write(&second, b"{ juga rusak").expect("file rusak dibuat");

        let registry = TaskRegistry::default();
        let (collector, channel) = Collector::new();
        let mut conversion = request(&output.display().to_string());
        conversion.sources = vec![first.display().to_string(), second.display().to_string()];

        let started = start_conversion(&registry, conversion, channel).expect("task mulai");
        collector.wait_for("failed");

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Failed);
        assert_eq!(finished.files.len(), 2);
        assert!(
            finished
                .files
                .iter()
                .all(|file| file.status == FileStatus::Failed)
        );
        assert!(finished.artifacts.is_empty());
        assert!(
            finished
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("Semua 2 file gagal")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    fn create_sqlite(python: &Path, database: &Path) {
        let script = "import sqlite3, sys\n\
                      connection = sqlite3.connect(sys.argv[1])\n\
                      connection.execute('CREATE TABLE demo (kode TEXT, nama TEXT)')\n\
                      connection.execute(\"INSERT INTO demo VALUES ('00001', 'Polis, A'), ('00002', 'Polis B')\")\n\
                      connection.commit()\n\
                      connection.close()\n";
        let status = std::process::Command::new(python)
            .arg("-c")
            .arg(script)
            .arg(database)
            .status()
            .expect("python dev berjalan");
        assert!(status.success(), "fixture SQLite dibuat");
    }

    #[test]
    fn sql_task_exports_through_the_python_worker() {
        let command = match sql_worker::resolve() {
            Ok(command) => command,
            Err(error) => {
                eprintln!("lewat: worker SQL tidak tersedia ({}).", error.message);
                return;
            }
        };
        let python = match &command {
            sql_worker::WorkerCommand::Python { python, .. } => python.clone(),
            sql_worker::WorkerCommand::Exe(_) => {
                eprintln!("lewat: tes ini butuh Python dev, bukan executable hasil paket.");
                return;
            }
        };

        let root = test_dir("sql-worker");
        let database = root.join("demo.sqlite");
        create_sqlite(&python, &database);

        let registry = TaskRegistry::default();
        let profiles = profiles::ProfileStore::load(root.join("profiles.json"))
            .expect("penyimpanan profil dibuat");
        let (collector, channel) = Collector::new();
        let started = start_sql(
            &registry,
            &profiles,
            sql_request(&root.join("out"), &database),
            channel,
        )
        .expect("task mulai");

        collector.wait_for("completed");

        let finished = snapshot(&registry, &started.task_id).expect("snapshot ada");
        assert_eq!(finished.status, TaskStatus::Succeeded);
        assert_eq!(finished.rows, 2);
        assert_eq!(finished.artifacts.len(), 1);
        assert_eq!(finished.artifacts[0].kind, "csv");

        let csv = std::fs::read_to_string(&finished.artifacts[0].path).expect("file hasil ada");
        assert!(csv.contains("KODE,NAMA"));
        assert!(csv.contains("00001"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
