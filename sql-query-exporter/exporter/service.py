import json
import sys
from contextlib import ExitStack, nullcontext
from dataclasses import dataclass
from functools import partial
from pathlib import Path
from tempfile import SpooledTemporaryFile, TemporaryDirectory
from time import perf_counter

from .progress import Progress, buffer_rows
from .writers import write_csv, write_excel, write_json


@dataclass
class ExportRequest:
    """All inputs for one export. No interactive IO happens here."""

    sql: str
    query_text: str
    extension: str
    destination: Path
    use_percentage: bool = False


@dataclass
class ExportResult:
    rows: int
    destination: Path
    elapsed_seconds: float


def run_export(engine, request, progress_factory=Progress):
    """Execute one query, write a staged file and publish it without overwrite."""
    writers = {
        "csv": write_csv,
        "xlsx": partial(write_excel, query_text=request.query_text),
        "json": write_json,
    }
    if request.extension not in writers:
        raise ValueError(f"Format {request.extension} tidak didukung.")
    destination = Path(request.destination)
    destination.parent.mkdir(parents=True, exist_ok=True)

    with TemporaryDirectory(dir=destination.parent) as directory, ExitStack() as database:
        staged = Path(directory) / f"hasil.{request.extension}"
        connection = database.enter_context(engine.connect())
        connection = connection.execution_options(no_parameters=True, yield_per=1000)
        with progress_factory("Eksekusi query"):
            started_at = perf_counter()
            result = database.enter_context(connection.exec_driver_sql(request.sql))
        if not result.returns_rows:
            raise ValueError("Query tidak menghasilkan result set.")
        columns = [column[0] for column in result.cursor.description]

        if request.use_percentage:
            buffer = SpooledTemporaryFile(
                max_size=8 * 1024 * 1024, mode="w+t", encoding="utf-8", dir=directory
            )
        else:
            buffer = nullcontext()

        with buffer as spool:
            rows = result
            total_rows = None
            if spool is not None:
                with progress_factory("Mengambil hasil", show_rows=True) as fetching:
                    buffer_rows(fetching.track_rows(result), spool, request.extension)
                    total_rows = fetching.rows_written
                database.close()
                rows = map(json.loads, spool)

            with progress_factory(
                f"Ekspor {request.extension.upper()}", show_rows=True, total_rows=total_rows
            ) as progress:
                count = writers[request.extension](staged, columns, progress.track_rows(rows))
                database.close()
                try:
                    if sys.platform == "win32":
                        staged.rename(destination)
                    else:
                        destination.hardlink_to(staged)
                except FileExistsError as error:
                    raise ValueError(
                        f"File {destination.name} sudah ada. Pilih nama lain."
                    ) from error
                elapsed = perf_counter() - started_at

    return ExportResult(rows=count, destination=destination, elapsed_seconds=elapsed)
