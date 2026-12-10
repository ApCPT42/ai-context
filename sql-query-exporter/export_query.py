"""Compatibility CLI for the SQL exporter.

All reusable logic lives in the `exporter` package. This file keeps the old
run.bat workflow, prompts, messages and output formats unchanged.
"""

import sys
from datetime import datetime
from pathlib import Path
from uuid import uuid4

import oracledb
import xlsxwriter
from dotenv import dotenv_values
from sqlalchemy.exc import DBAPIError, SQLAlchemyError

from exporter import (
    ExportRequest,
    Progress,
    buffer_rows,
    cell_value,
    excel_value,
    export_value,
    make_engine,
    normalize_query,
    query_cell_texts,
    run_export,
    validate_output_name,
    validate_query,
    write_csv,
    write_excel,
    write_json,
)

# Kept for callers that imported these names from this module.
__all__ = [
    "buffer_rows",
    "cell_value",
    "excel_value",
    "export_value",
    "main",
    "make_engine",
    "query_cell_texts",
    "write_csv",
    "write_excel",
    "write_json",
]

ROOT = Path(__file__).resolve().parent
OUTPUT = ROOT / "output"


def choose_format():
    formats = {
        "1": "csv", "csv": "csv",
        "2": "xlsx", "excel": "xlsx", "xlsx": "xlsx",
        "3": "json", "json": "json",
    }
    while True:
        choice = input("Format hasil [1 = CSV, 2 = Excel, 3 = JSON]: ").strip().lower()
        if choice in formats:
            return formats[choice]
        print("Masukkan 1, 2, atau 3.")


def choose_destination(extension):
    while True:
        name = input(f"Nama file output .{extension} [Enter = nama otomatis]: ").strip()
        if not name:
            stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
            name = f"hasil_{stamp}_{uuid4().hex[:8]}"
        try:
            return OUTPUT / validate_output_name(name, extension, OUTPUT)
        except ValueError as error:
            print(error)


def main():
    try:
        settings = dotenv_values(ROOT / ".env", encoding="utf-8-sig", interpolate=False)
        use_percentage = (settings.get("EXPORT_PROGRESS") or "").strip().lower() != "stream"
        query_text = (ROOT / "query.txt").read_bytes().decode("utf-8-sig")
        sql = normalize_query(query_text)
        validate_query(sql)

        extension = choose_format()
        destination = choose_destination(extension)
        OUTPUT.mkdir(exist_ok=True)

        print("Membuka koneksi database...", flush=True)
        engine = make_engine(settings)
        try:
            result = run_export(
                engine,
                ExportRequest(
                    sql=sql,
                    query_text=query_text,
                    extension=extension,
                    destination=destination,
                    use_percentage=use_percentage,
                ),
                progress_factory=Progress,
            )
        finally:
            engine.dispose()

        print(f"Selesai. {result.rows} baris disimpan di {result.destination}")
        print(f"Total runtime {result.elapsed_seconds:.2f} detik")
        return 0
    except (KeyboardInterrupt, EOFError):
        print("Ekspor dibatalkan.", file=sys.stderr)
    except DBAPIError as error:
        print(f"Ekspor gagal. Pesan database: {error.orig}", file=sys.stderr)
    except (OSError, ValueError, ImportError, SQLAlchemyError, oracledb.Error,
            xlsxwriter.exceptions.XlsxWriterException) as error:
        print(f"Ekspor gagal. {error}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
