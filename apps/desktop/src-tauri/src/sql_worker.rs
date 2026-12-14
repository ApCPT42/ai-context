//! Python SQL worker: process lifecycle and the JSONL protocol.
//!
//! One worker process per SQL task. The request travels on stdin, events come
//! back on stdout as JSON Lines, and diagnostics go to stderr. There is no
//! HTTP port, no shell, and no secret on the command line.

use std::{
    env,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::types::{IpcError, TaskPhase};

pub const PROTOCOL_VERSION: u32 = 1;
const MAX_EVENT_LINE: usize = 64 * 1024;
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const TEST_TIMEOUT: Duration = Duration::from_secs(25);
const STDERR_TAIL_LIMIT: usize = 4000;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How to start the worker. Development runs the script with the local
/// `.venv` Python; a packaged build uses a bundled executable.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    Python { python: PathBuf, script: PathBuf },
    Exe(PathBuf),
}

impl WorkerCommand {
    fn to_command(&self) -> Command {
        match self {
            Self::Python { python, script } => {
                let mut command = Command::new(python);
                command.arg(script);
                command
            }
            Self::Exe(path) => Command::new(path),
        }
    }
}

/// Find the worker. Overrides: `AI_CONTEXT_SQL_WORKER`, `AI_CONTEXT_PYTHON`.
///
/// An installed app carries `sql-worker.exe` next to its own executable.
/// The repository `.venv` is only the development fallback.
pub fn resolve() -> Result<WorkerCommand, IpcError> {
    if let Some(exe) = env::var_os("AI_CONTEXT_SQL_WORKER") {
        return Ok(WorkerCommand::Exe(PathBuf::from(exe)));
    }

    if let Some(exe) = bundled_worker() {
        return Ok(WorkerCommand::Exe(exe));
    }

    // An installed app must carry its worker. Only a development build can
    // fall back to the repository `.venv`.
    if !cfg!(debug_assertions) {
        return Err(IpcError::new(
            "worker_missing",
            "Worker SQL tidak ditemukan. Pasang ulang AI Context.",
        ));
    }

    let root = repo_root();
    let python = env::var_os("AI_CONTEXT_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("sql-query-exporter/.venv/Scripts/python.exe"));
    let script = root.join("workers/sql-worker/sql_worker.py");

    if python.is_file() && script.is_file() {
        return Ok(WorkerCommand::Python { python, script });
    }

    Err(IpcError::new(
        "worker_missing",
        "Worker SQL tidak ditemukan. Jalankan run.bat sekali untuk membuat .venv, atau set AI_CONTEXT_SQL_WORKER.",
    ))
}

fn bundled_worker() -> Option<PathBuf> {
    let current = env::current_exe().ok()?;
    worker_in_dir(current.parent()?)
}

/// The sidecar name after Tauri strips the target triple from `externalBin`.
fn worker_in_dir(directory: &Path) -> Option<PathBuf> {
    let exe = directory.join("sql-worker.exe");
    exe.is_file().then_some(exe)
}

/// Repo root from the compiled manifest path (`apps/desktop/src-tauri`).
/// Development only; a packaged build must bundle the worker later.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

#[derive(Debug, Clone, Deserialize)]
pub struct WorkerArtifact {
    pub kind: String,
    pub path: String,
}

/// One JSONL message from the worker. Flat fields keep the wire format easy
/// to validate; unknown event names and protocol versions are rejected.
#[derive(Debug, Clone, Deserialize)]
pub struct WorkerEvent {
    pub protocol_version: u32,
    pub task_id: String,
    pub seq: u64,
    pub event: String,
    #[serde(default)]
    pub phase: Option<TaskPhase>,
    #[serde(default)]
    pub rows: Option<u64>,
    #[serde(default)]
    pub total_rows: Option<u64>,
    #[serde(default)]
    pub percent: Option<u8>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub artifact: Option<WorkerArtifact>,
}

impl WorkerEvent {
    pub fn parse(line: &str) -> Result<Self, String> {
        let event: Self = serde_json::from_str(line)
            .map_err(|error| format!("Event worker bukan JSON yang valid: {error}"))?;
        if event.protocol_version != PROTOCOL_VERSION {
            return Err(format!(
                "Versi protokol worker {} tidak didukung.",
                event.protocol_version
            ));
        }
        match event.event.as_str() {
            "started" | "progress" | "artifact_ready" | "completed" | "cancelled" | "error" => {
                Ok(event)
            }
            other => Err(format!("Event worker tidak dikenal: {other}")),
        }
    }
}

/// Handle shared with `cancel_task`: request cancellation on stdin, then kill
/// the worker if it ignores the request for `CANCEL_GRACE`.
#[derive(Clone)]
pub struct WorkerControl {
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Child>>,
    finished: Arc<AtomicBool>,
}

impl WorkerControl {
    pub fn request_cancel(&self, task_id: &str) {
        let message = serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "task_id": task_id,
            "action": "cancel",
        })
        .to_string();

        if let Ok(mut guard) = self.stdin.lock() {
            if let Some(stdin) = guard.as_mut() {
                let _ = writeln!(stdin, "{message}");
                let _ = stdin.flush();
            }
        }

        let control = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(CANCEL_GRACE);
            if control.finished.load(Ordering::SeqCst) {
                return;
            }
            if let Ok(mut child) = control.child.lock() {
                let _ = child.kill();
            }
        });
    }

    /// Stop a worker that ignored a cancellation or a connection timeout.
    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }

    fn mark_finished(&self) {
        self.finished.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
    }
}

pub struct Worker {
    pub control: WorkerControl,
    stdout: BufReader<ChildStdout>,
    stderr: Arc<Mutex<String>>,
}

/// Start a worker, send one `test_connection` request, and wait for its
/// terminal event. A hung connect is killed after `TEST_TIMEOUT`.
pub fn test_connection(request: &serde_json::Value) -> Result<u64, IpcError> {
    let expected_task = request
        .get("task_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let command = resolve()?;
    let mut worker = spawn(&command)?;
    worker.send_request(request)?;
    let control = worker.control.clone();

    let (sender, receiver) = mpsc::channel::<Result<WorkerEvent, String>>();
    std::thread::spawn(move || {
        loop {
            match worker.next_event() {
                Ok(Some(event)) => {
                    if sender.send(Ok(event)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = sender.send(Err(
                        "Worker SQL berhenti tanpa status akhir.".to_string(),
                    ));
                    break;
                }
                Err(message) => {
                    let _ = sender.send(Err(message));
                    break;
                }
            }
        }
        let _ = worker.finish();
    });

    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            control.kill();
            return Err(IpcError::new(
                "connection_test_timeout",
                "Uji koneksi melewati batas waktu 25 detik.",
            ));
        }

        match receiver.recv_timeout(remaining) {
            Ok(Ok(event)) => {
                if event.task_id != expected_task {
                    control.kill();
                    return Err(IpcError::new(
                        "worker_protocol",
                        "Task ID dari worker tidak cocok.",
                    ));
                }
                match event.event.as_str() {
                    "started" => {}
                    "completed" => return Ok(event.elapsed_ms.unwrap_or(0)),
                    "error" => {
                        let code = event
                            .code
                            .unwrap_or_else(|| "connection_test_failed".to_string());
                        let message = event
                            .message
                            .unwrap_or_else(|| "Uji koneksi gagal.".to_string());
                        return Err(IpcError::new(&code, message));
                    }
                    other => {
                        control.kill();
                        return Err(IpcError::new(
                            "worker_protocol",
                            format!("Event worker tidak dikenal saat uji koneksi: {other}"),
                        ));
                    }
                }
            }
            Ok(Err(message)) => {
                return Err(IpcError::new("worker_protocol", message));
            }
            Err(RecvTimeoutError::Timeout) => {
                control.kill();
                return Err(IpcError::new(
                    "connection_test_timeout",
                    "Uji koneksi melewati batas waktu 25 detik.",
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(IpcError::new(
                    "worker_protocol",
                    "Worker SQL berhenti sebelum uji koneksi selesai.",
                ));
            }
        }
    }
}

pub fn spawn(command: &WorkerCommand) -> Result<Worker, IpcError> {
    let mut process = command.to_command();
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = process.spawn().map_err(|error| {
        IpcError::new(
            "worker_spawn_failed",
            format!("Worker SQL gagal dijalankan: {error}"),
        )
    })?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| IpcError::new("worker_spawn_failed", "Stdin worker tidak tersedia."))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| IpcError::new("worker_spawn_failed", "Stdout worker tidak tersedia."))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| IpcError::new("worker_spawn_failed", "Stderr worker tidak tersedia."))?;

    // Drain stderr or a chatty worker can fill the pipe and hang.
    let stderr = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&stderr);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr_pipe);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let mut tail = sink.lock().unwrap_or_else(|poison| poison.into_inner());
                    if tail.len() < STDERR_TAIL_LIMIT {
                        tail.push_str(&line);
                    }
                }
            }
        }
    });

    let control = WorkerControl {
        stdin: Arc::new(Mutex::new(Some(stdin))),
        child: Arc::new(Mutex::new(child)),
        finished: Arc::new(AtomicBool::new(false)),
    };

    Ok(Worker {
        control,
        stdout: BufReader::new(stdout),
        stderr,
    })
}

impl Worker {
    pub fn send_request(&mut self, request: &serde_json::Value) -> Result<(), IpcError> {
        let mut guard = self
            .control
            .stdin
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let stdin = guard
            .as_mut()
            .ok_or_else(|| IpcError::new("worker_closed", "Worker SQL sudah berhenti."))?;
        writeln!(stdin, "{request}").and_then(|_| stdin.flush()).map_err(|error| {
            IpcError::new(
                "worker_write_failed",
                format!("Gagal mengirim request ke worker: {error}"),
            )
        })
    }

    pub fn next_event(&mut self) -> Result<Option<WorkerEvent>, String> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self
                .stdout
                .read_line(&mut line)
                .map_err(|error| format!("Gagal membaca event worker: {error}"))?;
            if read == 0 {
                return Ok(None);
            }
            if read > MAX_EVENT_LINE {
                return Err("Event worker melebihi batas ukuran.".to_string());
            }
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            return WorkerEvent::parse(text).map(Some);
        }
    }

    /// Close stdin, then reap the worker. Kill it only if it hangs.
    pub fn finish(&mut self) -> Option<i32> {
        self.control.mark_finished();
        let deadline = Instant::now() + CANCEL_GRACE;
        loop {
            {
                let mut child = self
                    .control
                    .child
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                match child.try_wait() {
                    Ok(Some(status)) => return status.code(),
                    Err(_) => return None,
                    Ok(None) => {}
                }
            }
            if Instant::now() >= deadline {
                if let Ok(mut child) = self.control.child.lock() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_event() {
        let event = WorkerEvent::parse(
            r#"{"protocol_version":1,"task_id":"t1","seq":3,"event":"progress","phase":"fetch_export","rows":1000,"total_rows":null,"percent":null,"elapsed_ms":900}"#,
        )
        .expect("event valid");

        assert_eq!(event.event, "progress");
        assert_eq!(event.phase, Some(TaskPhase::FetchExport));
        assert_eq!(event.rows, Some(1000));
        assert!(event.percent.is_none());
    }

    #[test]
    fn rejects_unknown_event() {
        let error = WorkerEvent::parse(
            r#"{"protocol_version":1,"task_id":"t1","seq":1,"event":"teleport"}"#,
        )
        .expect_err("event asing ditolak");

        assert!(error.contains("tidak dikenal"));
    }

    #[test]
    fn rejects_wrong_protocol_version() {
        let error = WorkerEvent::parse(
            r#"{"protocol_version":2,"task_id":"t1","seq":1,"event":"started","phase":"connect"}"#,
        )
        .expect_err("versi lain ditolak");

        assert!(error.contains("protokol"));
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(WorkerEvent::parse("{bukan json}").is_err());
    }

    #[test]
    fn finds_only_a_worker_file_next_to_the_app() {
        let dir = std::env::temp_dir().join(format!(
            "ai-context-sidecar-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("folder uji dibuat");
        assert!(worker_in_dir(&dir).is_none());

        let exe = dir.join("sql-worker.exe");
        std::fs::write(&exe, b"uji").expect("file uji dibuat");
        assert_eq!(worker_in_dir(&dir), Some(exe.clone()));

        std::fs::remove_dir_all(&dir).expect("folder uji dihapus");
    }
}
