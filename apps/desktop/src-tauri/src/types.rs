//! Wire types for the Tauri IPC contract.
//!
//! Field names stay snake_case to match the event examples in `prd.md`.
//! `apps/desktop/src/services/ipc.ts` mirrors these types; the tests below
//! lock the JSON shape so the two sides cannot drift silently.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Conversion,
    SqlExport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    Queued,
    Connect,
    Execute,
    FetchExport,
    Publish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}

/// Request payload for `start_task`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRequest {
    pub kind: TaskKind,
    /// Absolute path to any folder the user picked. No allowlist is applied.
    pub output_dir: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub label: String,
    /// `csv`, `xlsx` or `json`. Only used by `sql_export`.
    #[serde(default)]
    pub format: Option<String>,
    /// One SELECT or WITH query. Only used by `sql_export`.
    #[serde(default)]
    pub sql: Option<String>,
    /// Absolute path to a SQLite file the user picked. Used by `sql_export`.
    #[serde(default)]
    pub database_path: Option<String>,
    /// Saved Oracle connection profile. Used by `sql_export` instead of
    /// `database_path`.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// OCR language for scanned PDFs: `id` or `en`.
    #[serde(default)]
    pub ocr_language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub kind: String,
    pub path: String,
}

/// Result of one source file in a conversion batch (PRD FC-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Success,
    Partial,
    Failed,
}

/// One warning from a converted package, shown under its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWarning {
    pub code: String,
    pub message: String,
}

/// Per-file outcome, so one bad input cannot hide the rest of the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOutcome {
    /// Absolute source path, kept for the file list in the UI.
    pub source: String,
    /// File name only, without the folder.
    pub name: String,
    pub status: FileStatus,
    /// Package folder when a package was written.
    pub artifact: Option<String>,
    /// Stable error code, set only when the file failed.
    pub code: Option<String>,
    /// Short error text, set only when the file failed.
    pub message: Option<String>,
    /// Package warnings, set when the package was written.
    #[serde(default)]
    pub warnings: Vec<FileWarning>,
}

/// Result of scanning a folder for supported conversion inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceScan {
    /// Absolute paths to supported files.
    pub files: Vec<String>,
    /// Files with unsupported extensions, plus folders that could not be read.
    pub skipped: usize,
    /// True when the file limit was reached before the scan finished.
    pub truncated: bool,
}

/// One message of the progress stream. Serialized with the `event` tag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TaskEvent {
    Started {
        task_id: String,
        seq: u64,
        kind: TaskKind,
        phase: TaskPhase,
    },
    Progress {
        task_id: String,
        seq: u64,
        phase: TaskPhase,
        rows: Option<u64>,
        total_rows: Option<u64>,
        percent: Option<u8>,
        elapsed_ms: u64,
    },
    FileFinished {
        task_id: String,
        seq: u64,
        file: FileOutcome,
    },
    Completed {
        task_id: String,
        seq: u64,
        elapsed_ms: u64,
        artifacts: Vec<ArtifactRef>,
    },
    Cancelled {
        task_id: String,
        seq: u64,
        elapsed_ms: u64,
    },
    Failed {
        task_id: String,
        seq: u64,
        code: String,
        message: String,
    },
}

/// App-visible state of one task, returned by `start_task` and `get_task`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSnapshot {
    pub task_id: String,
    pub kind: TaskKind,
    pub status: TaskStatus,
    pub phase: TaskPhase,
    pub output_dir: String,
    pub rows: u64,
    pub total_rows: Option<u64>,
    pub percent: Option<u8>,
    pub elapsed_ms: u64,
    pub message: Option<String>,
    pub artifacts: Vec<ArtifactRef>,
    /// One entry per source file, filled as each file finishes.
    #[serde(default)]
    pub files: Vec<FileOutcome>,
}

/// Typed error returned by every command. Never carries a raw stack trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    pub message: String,
}

impl IpcError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_event_uses_tag_and_snake_case() {
        let event = TaskEvent::Progress {
            task_id: "t1".to_string(),
            seq: 3,
            phase: TaskPhase::FetchExport,
            rows: Some(1000),
            total_rows: None,
            percent: None,
            elapsed_ms: 900,
        };

        let value = serde_json::to_value(&event).expect("event serializes");

        assert_eq!(value["event"], "progress");
        assert_eq!(value["phase"], "fetch_export");
        assert_eq!(value["rows"], 1000);
        assert!(value["total_rows"].is_null());
    }

    #[test]
    fn request_accepts_missing_optional_fields() {
        let request: TaskRequest = serde_json::from_str(r#"{"kind":"sql_export","output_dir":"D:\\hasil"}"#)
            .expect("request decodes");

        assert_eq!(request.kind, TaskKind::SqlExport);
        assert!(request.sources.is_empty());
        assert!(request.label.is_empty());
        assert!(request.format.is_none());
        assert!(request.sql.is_none());
        assert!(request.database_path.is_none());
        assert!(request.profile_id.is_none());
        assert!(request.ocr_language.is_none());
    }

    #[test]
    fn snapshot_round_trips() {
        let snapshot = TaskSnapshot {
            task_id: "t1".to_string(),
            kind: TaskKind::Conversion,
            status: TaskStatus::Cancelled,
            phase: TaskPhase::Execute,
            output_dir: "D:\\hasil".to_string(),
            rows: 250,
            total_rows: Some(3000),
            percent: Some(8),
            elapsed_ms: 120,
            message: None,
            artifacts: vec![],
            files: vec![],
        };

        let text = serde_json::to_string(&snapshot).expect("snapshot serializes");
        let back: TaskSnapshot = serde_json::from_str(&text).expect("snapshot decodes");

        assert_eq!(back.status, TaskStatus::Cancelled);
    }
}
