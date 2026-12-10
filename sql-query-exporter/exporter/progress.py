import json
import sys
from itertools import cycle
from threading import Event, Thread
from time import perf_counter

from .writers.excel_writer import EXCEL_MAX_ROWS
from .serialization import cell_value, excel_value, export_value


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


def buffer_rows(rows, spool, extension):
    """Write prepared rows to a spool for exact export-phase percentages."""
    convert = {"csv": cell_value, "xlsx": excel_value, "json": export_value}[extension]
    for count, row in enumerate(rows, start=1):
        if extension == "xlsx" and count >= EXCEL_MAX_ROWS:
            raise ValueError("Jumlah baris melebihi batas Excel. Pilih CSV atau JSON.")
        prepared = [convert(value) for value in row]
        spool.write(json.dumps(prepared, ensure_ascii=False, default=export_value, allow_nan=False))
        spool.write("\n")
    spool.seek(0)
