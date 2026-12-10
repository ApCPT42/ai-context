"""SQL worker for the AI Context desktop app.

Protocol: one JSON request line on stdin, JSON Lines events on stdout.
The Rust core owns this process, forwards progress, and asks for cancellation
on stdin. No HTTP server, no credentials on the command line.
"""

from __future__ import annotations

import json
import sys
import threading
from pathlib import Path
from time import perf_counter

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "sql-query-exporter"))

from exporter import (  # noqa: E402
    ExportRequest,
    make_engine,
    normalize_query,
    run_export,
    validate_query,
)

PROTOCOL_VERSION = 1
FORMATS = {"csv", "xlsx", "json"}
REPORT_INTERVAL = 0.2
PHASE_PREFIXES = (("Eksekusi", "execute"), ("Mengambil", "fetch_export"))
MAX_MESSAGE = 500


class Cancelled(Exception):
    """Raised when the Rust core asked the worker to stop."""


class WorkerError(Exception):
    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


class Events:
    def __init__(self, task_id: str, started_at: float) -> None:
        self.task_id = task_id
        self.started_at = started_at
        self.seq = 0
        self.lock = threading.Lock()

    def emit(self, name: str, **fields) -> None:
        with self.lock:
            self.seq += 1
            message = {
                "protocol_version": PROTOCOL_VERSION,
                "task_id": self.task_id,
                "seq": self.seq,
                "event": name,
                **fields,
            }
        sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
        sys.stdout.flush()

    def elapsed_ms(self) -> int:
        return int((perf_counter() - self.started_at) * 1000)


class WorkerProgress:
    """Progress adapter for `exporter.service.run_export`.

    `run_export` only needs a context manager with `track_rows` and
    `rows_written`, so this class sends bounded progress events instead of the
    CLI's terminal output.
    """

    def __init__(self, events, cancel, label, show_rows=False, total_rows=None):
        self.events = events
        self.cancel = cancel
        self.label = label
        self.show_rows = show_rows
        self.total_rows = total_rows
        self.rows_written = 0
        self.last_report = 0.0
        self.phase = next(
            (phase for prefix, phase in PHASE_PREFIXES if label.startswith(prefix)),
            "publish",
        )

    def __enter__(self):
        self.report()
        return self

    def report(self) -> None:
        self.last_report = perf_counter()
        fields = {
            "phase": self.phase,
            "rows": self.rows_written,
            "elapsed_ms": self.events.elapsed_ms(),
        }
        if self.total_rows is not None:
            fields["total_rows"] = self.total_rows
            fields["percent"] = min(100, self.rows_written * 100 // max(1, self.total_rows))
        self.events.emit("progress", **fields)

    def track_rows(self, rows):
        for row in rows:
            if self.cancel.is_set():
                raise Cancelled()
            yield row
            self.rows_written += 1
            if self.show_rows and perf_counter() - self.last_report >= REPORT_INTERVAL:
                self.report()

    def __exit__(self, error_type, error, traceback):
        if error_type is None:
            self.report()
        return False


def safe_message(value) -> str:
    line = " ".join(str(value).split())
    return (line or "Ekspor gagal.")[:MAX_MESSAGE]


def export(request, events, cancel):
    """Validate one request and run the shared exporter service."""
    payload = request.get("payload") or {}
    database = payload.get("database") or {}

    if database.get("driver") != "sqlite":
        raise WorkerError("unsupported_driver", "Hanya database SQLite yang didukung saat ini.")

    path = Path(str(database.get("path") or ""))
    if not path.is_absolute() or not path.is_file():
        raise WorkerError("database_missing", "File database tidak ditemukan.")

    extension = str(payload.get("format") or "").lower()
    if extension not in FORMATS:
        raise WorkerError("format_unsupported", "Format harus csv, xlsx, atau json.")

    filename = str(payload.get("filename") or "")
    if not filename or Path(filename).name != filename or "\\" in filename:
        raise WorkerError("filename_invalid", "Nama file output tidak valid.")

    output_dir = Path(str(payload.get("output_dir") or ""))
    if not output_dir.is_absolute():
        raise WorkerError("output_dir_invalid", "Folder output harus path absolut.")

    query_text = str(payload.get("sql") or "").strip()
    sql = normalize_query(query_text)
    try:
        validate_query(sql)
    except ValueError as error:
        raise WorkerError("query_invalid", str(error)) from None

    database_url = "sqlite:///file:" + path.as_posix() + "?mode=ro&uri=true"
    engine = make_engine({"DATABASE_URL": database_url})
    try:
        return run_export(
            engine,
            ExportRequest(
                sql=sql,
                query_text=query_text,
                extension=extension,
                destination=output_dir / filename,
                use_percentage=False,
            ),
            progress_factory=lambda label, show_rows=False, total_rows=None: WorkerProgress(
                events, cancel, label, show_rows, total_rows
            ),
        )
    finally:
        engine.dispose()


def read_request():
    line = sys.stdin.readline()
    if not line.strip():
        raise WorkerError("protocol_error", "Worker tidak menerima request.")
    try:
        request = json.loads(line)
    except ValueError:
        raise WorkerError("protocol_error", "Request bukan JSON yang valid.") from None
    if request.get("protocol_version") != PROTOCOL_VERSION:
        raise WorkerError("protocol_version", "Versi protokol request tidak cocok.")
    if request.get("action") != "export_query":
        raise WorkerError("unsupported_action", "Action request tidak didukung.")
    return request


def watch_control(task_id: str, cancel: threading.Event) -> None:
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("task_id") == task_id and message.get("action") == "cancel":
            cancel.set()


def main() -> int:
    started_at = perf_counter()
    events = None
    try:
        request = read_request()
        task_id = str(request.get("task_id") or "")
        if not task_id:
            raise WorkerError("protocol_error", "Request tidak memuat task_id.")

        events = Events(task_id, started_at)
        cancel = threading.Event()
        threading.Thread(target=watch_control, args=(task_id, cancel), daemon=True).start()

        events.emit("started", phase="connect")
        result = export(request, events, cancel)
        events.emit(
            "artifact_ready",
            artifact={
                "kind": result.destination.suffix.lstrip("."),
                "path": str(result.destination),
                "relative_path": result.destination.name,
            },
        )
        events.emit("completed", rows=result.rows, elapsed_ms=events.elapsed_ms())
        return 0
    except Cancelled:
        if events is not None:
            events.emit("cancelled", elapsed_ms=events.elapsed_ms())
        return 0
    except WorkerError as error:
        if events is not None:
            events.emit(
                "error", code=error.code, message=safe_message(error.message), retryable=False
            )
        else:
            print(f"sql_worker: {safe_message(error.message)}", file=sys.stderr)
        return 1
    except ValueError as error:
        if events is not None:
            events.emit(
                "error", code="export_failed", message=safe_message(error), retryable=False
            )
        return 1
    except Exception as error:  # noqa: BLE001 - the app never shows a raw traceback
        detail = getattr(error, "orig", None) or error
        if events is not None:
            events.emit(
                "error", code="export_failed", message=safe_message(detail), retryable=False
            )
        else:
            print(f"sql_worker: {safe_message(detail)}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
