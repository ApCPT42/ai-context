//! Tauri commands. Every input is validated in Rust, not only in the UI.

use tauri::{ipc::Channel, State};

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
    request: TaskRequest,
    channel: Channel<TaskEvent>,
) -> Result<TaskSnapshot, IpcError> {
    match request.kind {
        TaskKind::SqlExport => tasks::start_sql(&state, request, channel),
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
