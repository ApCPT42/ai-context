// Typed adapter for the Rust commands. The types mirror
// `src-tauri/src/types.rs`; field names stay snake_case like the Rust structs.
import { Channel, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { openPath, revealItemInDir } from "@tauri-apps/plugin-opener";

export type TaskKind = "conversion" | "sql_export";
export type TaskPhase =
  | "queued"
  | "connect"
  | "execute"
  | "fetch_export"
  | "publish";
export type TaskStatus =
  | "queued"
  | "running"
  | "cancelling"
  | "succeeded"
  | "failed"
  | "cancelled";

export type OcrLanguage = "id" | "en";
export type OracleConnectType = "service_name" | "sid";

const PHASE_LABELS: Record<TaskPhase, string> = {
  queued: "menunggu",
  connect: "koneksi",
  execute: "eksekusi",
  fetch_export: "mengambil data",
  publish: "menyimpan",
};

/** Indonesian label for a task phase. */
export function describePhase(phase: TaskPhase | "-"): string {
  return phase === "-" ? "-" : PHASE_LABELS[phase];
}

/** Nonsecret Oracle profile. The password stays in Windows Credential Manager. */
export interface ConnectionProfile {
  id: string;
  name: string;
  driver: string;
  host: string;
  port: number;
  connect_type: OracleConnectType;
  service_name: string;
  sid: string;
  username: string;
  oracle_client_dir: string;
  has_password: boolean;
  verified: boolean;
  last_tested_at: number | null;
}

export interface ProfileInput {
  id: string;
  name: string;
  driver: "oracle";
  host: string;
  port: number;
  connect_type: OracleConnectType;
  service_name: string;
  sid: string;
  username: string;
  oracle_client_dir: string;
}

export interface ConnectionTestResult {
  elapsed_ms: number;
  message: string;
}

/** One Windows OCR language pack found on this machine. */
export interface OcrPack {
  language: OcrLanguage;
  /** Installed Windows language tag, such as `en-US`. */
  tag: string;
}

export interface TaskRequest {
  kind: TaskKind;
  /** Absolute path to any folder the user picked. The app has no allowlist. */
  output_dir: string;
  sources?: string[];
  label?: string;
  /** csv, xlsx or json. Only used by sql_export. */
  format?: string;
  /** One SELECT or WITH query. Only used by sql_export. */
  sql?: string;
  /** Absolute path to a SQLite file. Only used by sql_export. */
  database_path?: string;
  /** Saved Oracle profile. Only used by sql_export. */
  profile_id?: string;
  /** Installed OCR pack for scanned PDFs. */
  ocr_language?: OcrLanguage;
}

export interface ArtifactRef {
  kind: string;
  path: string;
}

export type FileStatus = "success" | "partial" | "failed";

/** One warning from a converted package. */
export interface FileWarning {
  code: string;
  message: string;
}

/** Result of one source file in a conversion batch. */
export interface FileOutcome {
  source: string;
  name: string;
  status: FileStatus;
  /** Package folder when a package was written. */
  artifact: string | null;
  /** Stable error code, set only when the file failed. */
  code: string | null;
  /** Short error text, set only when the file failed. */
  message: string | null;
  /** Package warnings, set when the package was written. */
  warnings: FileWarning[];
}

/** Result of scanning a folder for supported conversion inputs. */
export interface SourceScan {
  files: string[];
  skipped: number;
  truncated: boolean;
}

export interface TaskSnapshot {
  task_id: string;
  kind: TaskKind;
  status: TaskStatus;
  phase: TaskPhase;
  output_dir: string;
  rows: number;
  total_rows: number | null;
  percent: number | null;
  elapsed_ms: number;
  message: string | null;
  artifacts: ArtifactRef[];
  /** One entry per source file, filled as each file finishes. */
  files: FileOutcome[];
}

export interface IpcError {
  code: string;
  message: string;
}

export type TaskEvent =
  | { event: "started"; task_id: string; seq: number; kind: TaskKind; phase: TaskPhase }
  | {
      event: "progress";
      task_id: string;
      seq: number;
      phase: TaskPhase;
      rows: number | null;
      total_rows: number | null;
      percent: number | null;
      elapsed_ms: number;
    }
  | { event: "file_finished"; task_id: string; seq: number; file: FileOutcome }
  | { event: "completed"; task_id: string; seq: number; elapsed_ms: number; artifacts: ArtifactRef[] }
  | { event: "cancelled"; task_id: string; seq: number; elapsed_ms: number }
  | { event: "failed"; task_id: string; seq: number; code: string; message: string };

export function isIpcError(value: unknown): value is IpcError {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Partial<IpcError>;
  return typeof candidate.code === "string" && typeof candidate.message === "string";
}

/** Read a command error without echoing a raw object to the user. */
export function describeIpcError(value: unknown): string {
  return isIpcError(value) ? value.message : String(value);
}

/** Open the native folder picker. Any folder on any drive can be chosen. */
export async function pickDirectory(title: string): Promise<string | null> {
  const selected = await open({ directory: true, multiple: false, title });
  return typeof selected === "string" ? selected : null;
}

/** Open the native file picker. Any file on any drive can be chosen. */
export async function pickFile(
  title: string,
  extensions: string[],
): Promise<string | null> {
  const selected = await open({
    directory: false,
    multiple: false,
    title,
    filters: [{ name: "Database", extensions }],
  });
  return typeof selected === "string" ? selected : null;
}

/** Open the native file picker for several files. Any file can be chosen. */
export async function pickFiles(
  title: string,
  extensions: string[],
): Promise<string[]> {
  const selected = await open({
    directory: false,
    multiple: true,
    title,
    filters: [{ name: "File yang didukung", extensions }],
  });
  if (Array.isArray(selected)) {
    return selected;
  }
  return typeof selected === "string" ? [selected] : [];
}

/** Check whether the local LibreOffice engine for legacy DOC files is present. */
export async function docEngineAvailable(): Promise<boolean> {
  return invoke<boolean>("doc_engine_available");
}

/** List the Windows OCR language packs installed on this machine. */
export async function installedOcrPacks(): Promise<OcrPack[]> {
  return invoke<OcrPack[]>("installed_ocr_packs");
}

/** Show one result file or folder in File Explorer. */
export async function revealResult(path: string): Promise<void> {
  return revealItemInDir(path);
}

/** Open one result folder or file with the default app. */
export async function openResult(path: string): Promise<void> {
  return openPath(path);
}

/** Scan a chosen folder for supported conversion files, including subfolders. */
export async function scanConversionSources(folder: string): Promise<SourceScan> {
  return invoke<SourceScan>("scan_conversion_sources", { folder });
}

export async function startTask(
  request: TaskRequest,
  onEvent: (event: TaskEvent) => void,
): Promise<TaskSnapshot> {
  const channel = new Channel<TaskEvent>();
  channel.onmessage = onEvent;
  return invoke<TaskSnapshot>("start_task", { request, channel });
}

export async function cancelTask(taskId: string): Promise<void> {
  return invoke<void>("cancel_task", { taskId });
}

export async function getTask(taskId: string): Promise<TaskSnapshot> {
  return invoke<TaskSnapshot>("get_task", { taskId });
}

/** List Oracle profiles. Passwords are never returned. */
export async function listProfiles(): Promise<ConnectionProfile[]> {
  return invoke<ConnectionProfile[]>("list_profiles");
}

/** Save profile metadata and, when given, the password in the credential store. */
export async function saveProfile(
  profile: ProfileInput,
  password: string | null,
): Promise<ConnectionProfile> {
  return invoke<ConnectionProfile>("save_profile", { profile, password });
}

/** Delete a profile and its stored password. */
export async function deleteProfile(profileId: string): Promise<void> {
  return invoke<void>("delete_profile", { profileId });
}

/** Test the saved Oracle profile. The password stays in the credential store. */
export async function testConnection(profileId: string): Promise<ConnectionTestResult> {
  return invoke<ConnectionTestResult>("test_connection", { profileId });
}

/** Test a SQLite file with one SELECT 1. */
export async function testSqliteConnection(
  databasePath: string,
): Promise<ConnectionTestResult> {
  return invoke<ConnectionTestResult>("test_sqlite_connection", { databasePath });
}
