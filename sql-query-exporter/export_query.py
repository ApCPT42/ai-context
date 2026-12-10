import csv
import json
import math
import re
import sys
from base64 import b64encode
from contextlib import ExitStack, nullcontext
from datetime import date, datetime, time
from decimal import Decimal
from functools import partial
from itertools import cycle
from pathlib import Path
from tempfile import SpooledTemporaryFile, TemporaryDirectory
from threading import Event, Thread
from time import perf_counter
from uuid import uuid4

import oracledb
import xlsxwriter
from dotenv import dotenv_values
from sqlalchemy import create_engine
from sqlalchemy.engine import make_url
from sqlalchemy.exc import ArgumentError, DBAPIError, SQLAlchemyError


ROOT = Path(__file__).resolve().parent
OUTPUT = ROOT / "output"
EXCEL_MAX_ROWS = 1_048_576
EXCEL_MAX_CELL_UNITS = 32_767
EXCEL_MAX_CELL_LINE_FEEDS = 253
QUERY_START = re.compile(
    r"(?:\s|--[^\n]*(?:\n|$)|(?>/\*.*?\*/))*(?:SELECT|WITH)\b", re.I | re.S
)
INVALID_FILENAME_CHARACTERS = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
WINDOWS_DEVICE_NAME = re.compile(
    r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]", re.I
)


class Progress:
    width = 18

    def __init__(self, label, show_rows=False, total_rows=None):
        self.label = label
        self.show_rows = show_rows
        self.total_rows = total_rows
        self.rows_written = 0
        self.stop = Event()
        self.thread = None
        self.line_length = 0

    def __enter__(self):
        self.started_at = perf_counter()
        self.interactive = sys.stderr.isatty()
        if self.total_rows is not None:
            self.render(self.status(self.percentage_bar(0), 0))
        elif not self.interactive:
            self.render(f"{self.label}...")
        if self.interactive:
            self.thread = Thread(target=self.animate, daemon=True)
            self.thread.start()
        return self

    def render(self, message, finished=False):
        if self.interactive:
            line = message.ljust(self.line_length)
            self.line_length = len(message)
            print(f"\r{line}", end="\n" if finished else "", file=sys.stderr, flush=True)
        else:
            print(message, file=sys.stderr, flush=True)

    def status(self, state, rows_written):
        elapsed = perf_counter() - self.started_at
        message = f"{self.label} {state} | {elapsed:.2f} detik"
        if self.total_rows is not None:
            message += f" | {rows_written:,}/{self.total_rows:,} baris"
        elif self.show_rows:
            message += f" | {rows_written:,} baris"
        return message

    def percentage_bar(self, percent):
        filled = percent * self.width // 100
        bar = "=" * filled + "." * (self.width - filled)
        return f"[{bar}] {percent:3d}%"

    def animate(self):
        for position in cycle(range(self.width - 2)):
            rows_written = self.rows_written
            if self.total_rows is None:
                bar = "." * position + "===" + "." * (self.width - 3 - position)
                state = f"[{bar}]"
            else:
                percent = min(99, rows_written * 100 // max(1, self.total_rows))
                state = self.percentage_bar(percent)
            self.render(self.status(state, rows_written))
            if self.stop.wait(0.15):
                break

    def track_rows(self, rows):
        for row in rows:
            yield row
            self.rows_written += 1

    def __exit__(self, error_type, error, traceback):
        if self.thread is not None:
            self.stop.set()
            self.thread.join()
        state = "selesai" if error_type is None else "terhenti"
        if error_type is None and self.total_rows is not None:
            state = f"{self.percentage_bar(100)} {state}"
        self.render(self.status(state, self.rows_written), finished=True)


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

        stem, dot, suffix = name.rpartition(".")
        if dot and suffix.lower() in {"csv", "xlsx", "json"}:
            if suffix.lower() != extension:
                print(f"Gunakan ekstensi .{extension} sesuai format yang dipilih.")
                continue
            name = stem

        device_name = name.partition(".")[0].rstrip()
        if (not name or name.endswith((".", " "))
                or INVALID_FILENAME_CHARACTERS.search(name)
                or WINDOWS_DEVICE_NAME.fullmatch(device_name)):
            print("Nama file tidak valid. Masukkan nama file yang berlaku di Windows.")
            continue

        filename = f"{name}.{extension}"
        if len(filename.encode("utf-16-le")) > 510:
            print("Nama file terlalu panjang. Gunakan nama yang lebih pendek.")
            continue

        destination = OUTPUT / filename
        if destination.exists():
            print(f"File {filename} sudah ada. Masukkan nama lain.")
            continue
        return destination


def make_engine(settings):
    database_url = settings.get("DATABASE_URL")
    if not database_url:
        raise ValueError("Isi DATABASE_URL di file .env.")
    try:
        url = make_url(database_url)
    except ArgumentError:
        raise ValueError("Format DATABASE_URL di .env tidak valid.") from None

    client_dir = settings.get("ORACLE_CLIENT_DIR")
    if url.drivername == "oracle+oracledb" and client_dir:
        return create_engine(url, thick_mode={"lib_dir": client_dir}, hide_parameters=True)
    return create_engine(url, hide_parameters=True)


def export_value(value):
    if isinstance(value, (date, time)):
        return value.isoformat()
    if isinstance(value, (bytes, bytearray, memoryview)):
        return "base64:" + b64encode(value).decode("ascii")
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if value is None or isinstance(value, (str, int, float, dict, list)):
        return value
    return str(value)


def cell_value(value):
    value = export_value(value)
    if isinstance(value, (dict, list)):
        return json.dumps(value, ensure_ascii=False, default=export_value)
    return value


def excel_value(value):
    if isinstance(value, Decimal) and value.is_finite() and len(value.as_tuple().digits) <= 15:
        number = float(value)
        if math.isfinite(number) and Decimal(str(number)) == value:
            return number
    if isinstance(value, int) and abs(value) >= 10**15:
        return str(value)
    return cell_value(value)


def buffer_rows(rows, spool, extension):
    convert = {"csv": cell_value, "xlsx": excel_value, "json": export_value}[extension]
    for count, row in enumerate(rows, start=1):
        if extension == "xlsx" and count >= EXCEL_MAX_ROWS:
            raise ValueError("Jumlah baris melebihi batas Excel. Pilih CSV atau JSON.")
        prepared = [convert(value) for value in row]
        spool.write(json.dumps(prepared, ensure_ascii=False, default=export_value, allow_nan=False))
        spool.write("\n")
    spool.seek(0)


def query_cell_texts(query_text):
    if (len(query_text.encode("utf-16-le")) <= 2 * EXCEL_MAX_CELL_UNITS
            and query_text.count("\n") <= EXCEL_MAX_CELL_LINE_FEEDS):
        yield query_text
        return

    # One SQL line per row makes long queries easy to read and copy in Excel.
    for line in query_text.replace("\r\n", "\n").replace("\r", "\n").split("\n"):
        if len(line.encode("utf-16-le")) <= 2 * EXCEL_MAX_CELL_UNITS:
            yield line
            continue

        start = units = 0
        for index, character in enumerate(line):
            width = 2 if ord(character) > 0xFFFF else 1
            if units + width > EXCEL_MAX_CELL_UNITS:
                yield line[start:index]
                start = index
                units = 0
            units += width
        yield line[start:]


def write_excel(path, columns, rows, query_text):
    if len(columns) > 16_384:
        raise ValueError("Jumlah kolom melebihi batas Excel. Pilih CSV atau JSON.")
    with xlsxwriter.Workbook(path, {"constant_memory": True}) as workbook:
        sheet = workbook.add_worksheet("Hasil Query")
        header_format = workbook.add_format({"bold": True})
        blank_format = workbook.add_format()
        sheet.freeze_panes(1, 0)

        query_sheet = workbook.add_worksheet("Query")
        query_sheet.set_column("A:A", 125)
        query_format = workbook.add_format(
            {"font_name": "Consolas", "text_wrap": True, "valign": "top"}
        )
        for row_number, query_part in enumerate(query_cell_texts(query_text)):
            if row_number >= EXCEL_MAX_ROWS:
                raise ValueError("Isi query.txt melebihi kapasitas baris sheet Query.")
            if query_sheet.write_string(row_number, 0, query_part, query_format) != 0:
                raise ValueError(f"Gagal menulis SQL di sel Query!A{row_number + 1}.")

        for column_number, name in enumerate(columns):
            if sheet.write_string(0, column_number, name, header_format) != 0:
                raise ValueError("Salah satu judul kolom melebihi batas karakter Excel.")

        count = 0
        for count, row in enumerate(rows, start=1):
            if count >= EXCEL_MAX_ROWS:
                raise ValueError("Jumlah baris melebihi batas Excel. Pilih CSV atau JSON.")
            for column_number, value in enumerate(row):
                value = excel_value(value)
                if isinstance(value, str):
                    if sheet.write_string(count, column_number, value) != 0:
                        raise ValueError("Isi sel melebihi batas 32.767 karakter Excel.")
                elif value is None:
                    sheet.write_blank(count, column_number, None, blank_format)
                else:
                    sheet.write(count, column_number, value)
    return count


def write_csv(path, columns, rows):
    with path.open("w", encoding="utf-8-sig", newline="") as file:
        writer = csv.writer(file)
        writer.writerow(columns)
        count = 0
        for count, row in enumerate(rows, start=1):
            writer.writerow(cell_value(value) for value in row)
    return count


def write_json(path, columns, rows):
    if len(set(columns)) != len(columns):
        raise ValueError("Beri alias yang unik pada setiap kolom untuk ekspor JSON.")
    with path.open("w", encoding="utf-8") as file:
        file.write("[")
        count = 0
        for count, row in enumerate(rows, start=1):
            record = dict(zip(columns, map(export_value, row), strict=True))
            file.write("\n  " if count == 1 else ",\n  ")
            file.write(json.dumps(record, ensure_ascii=False, default=export_value, allow_nan=False))
        file.write("\n]\n" if count else "]\n")
    return count


def main():
    try:
        settings = dotenv_values(ROOT / ".env", encoding="utf-8-sig", interpolate=False)
        use_percentage = (settings.get("EXPORT_PROGRESS") or "").strip().lower() != "stream"
        query_text = (ROOT / "query.txt").read_bytes().decode("utf-8-sig")
        normalized_query = query_text.replace("\r\n", "\n").replace("\r", "\n")
        sql = normalized_query.strip().removesuffix(";")
        if not QUERY_START.match(sql):
            raise ValueError("Isi query.txt dengan satu query SELECT atau WITH ... SELECT.")

        extension = choose_format()
        writers = {
            "csv": write_csv,
            "xlsx": partial(write_excel, query_text=query_text),
            "json": write_json,
        }
        destination = choose_destination(extension)
        OUTPUT.mkdir(exist_ok=True)

        print("Membuka koneksi database...", flush=True)
        engine = make_engine(settings)
        try:
            with TemporaryDirectory(dir=OUTPUT) as directory, ExitStack() as database:
                staged = Path(directory) / f"hasil.{extension}"
                connection = database.enter_context(engine.connect())
                connection = connection.execution_options(no_parameters=True, yield_per=1000)
                with Progress("Eksekusi query"):
                    started_at = perf_counter()
                    result = database.enter_context(connection.exec_driver_sql(sql))
                if not result.returns_rows:
                    raise ValueError("Query tidak menghasilkan result set.")
                columns = [column[0] for column in result.cursor.description]

                if use_percentage:
                    buffer = SpooledTemporaryFile(
                        max_size=8 * 1024 * 1024, mode="w+t", encoding="utf-8", dir=directory
                    )
                else:
                    buffer = nullcontext()

                with buffer as spool:
                    rows = result
                    total_rows = None
                    if spool is not None:
                        with Progress("Mengambil hasil", show_rows=True) as fetching:
                            buffer_rows(fetching.track_rows(result), spool, extension)
                            total_rows = fetching.rows_written
                        database.close()
                        rows = map(json.loads, spool)

                    with Progress(
                        f"Ekspor {extension.upper()}", show_rows=True, total_rows=total_rows
                    ) as progress:
                        count = writers[extension](staged, columns, progress.track_rows(rows))
                        database.close()
                        try:
                            if sys.platform == "win32":
                                staged.rename(destination)
                            else:
                                destination.hardlink_to(staged)
                        except FileExistsError as error:
                            raise ValueError(f"File {destination.name} sudah ada. Pilih nama lain.") from error
                        total_runtime = perf_counter() - started_at
        finally:
            engine.dispose()

        print(f"Selesai. {count} baris disimpan di {destination}")
        print(f"Total runtime {total_runtime:.2f} detik")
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
