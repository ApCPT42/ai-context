"""Tests for the SQL worker protocol and export parity with the CLI baseline."""

import json
import re
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "sql-query-exporter"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from exporter import make_engine, run_export  # noqa: E402
from exporter.service import ExportRequest  # noqa: E402

import sql_worker  # noqa: E402

WORKER = Path(__file__).resolve().with_name("sql_worker.py")


class QuietProgress:
    def __init__(self, label, show_rows=False, total_rows=None):
        self.label = label
        self.total_rows = total_rows
        self.rows_written = 0

    def __enter__(self):
        return self

    def track_rows(self, rows):
        return iter(rows)

    def render(self, message, finished=False):
        pass

    def __exit__(self, error_type, error, traceback):
        return False


class WorkerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.db = self.dir / "demo.sqlite"
        connection = sqlite3.connect(self.db)
        connection.execute(
            "CREATE TABLE polis (kode TEXT, nama TEXT, nilai NUMERIC, catatan TEXT)"
        )
        connection.executemany(
            "INSERT INTO polis VALUES (?, ?, ?, ?)",
            [
                ("00001", "Polis, A", 12.5, None),
                ("00002", 'Kutip "x"', 0, "baris1\nbaris2"),
                ("00003", "Ünïcode", -0.125, ""),
            ],
        )
        connection.commit()
        connection.close()
        self.out = self.dir / "hasil"
        self.sql = (
            "SELECT kode AS KODE, nama AS NAMA, nilai AS NILAI, catatan AS CATATAN "
            "FROM polis ORDER BY kode"
        )

    def tearDown(self):
        self.tmp.cleanup()

    def payload(self, extension, filename=None):
        return {
            "database": {"driver": "sqlite", "path": str(self.db)},
            "format": extension,
            "sql": self.sql,
            "output_dir": str(self.out),
            "filename": filename or f"hasil.{extension}",
        }

    def run_worker(self, payload, cancel_on_progress=False, action="export_query"):
        request = {
            "protocol_version": 1,
            "task_id": "task-test",
            "action": action,
            "payload": payload,
        }
        process = subprocess.Popen(
            [sys.executable, "-u", str(WORKER)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        assert process.stdin and process.stdout and process.stderr
        process.stdin.write(json.dumps(request, ensure_ascii=False) + "\n")
        process.stdin.flush()

        events = []
        cancelled = False
        for line in process.stdout:
            event = json.loads(line)
            events.append(event)
            if cancel_on_progress and not cancelled and event["event"] == "progress":
                process.stdin.write(
                    json.dumps(
                        {"protocol_version": 1, "task_id": "task-test", "action": "cancel"}
                    )
                    + "\n"
                )
                process.stdin.flush()
                cancelled = True

        process.stdin.close()
        stderr = process.stderr.read()
        process.stdout.close()
        process.stderr.close()
        code = process.wait(timeout=60)
        return events, code, stderr

    @staticmethod
    def artifact_path(events):
        for event in events:
            if event["event"] == "artifact_ready":
                return Path(event["artifact"]["path"])
        raise AssertionError("artifact_ready tidak muncul")

    def test_csv_matches_cli_baseline(self):
        events, code, stderr = self.run_worker(self.payload("csv"))

        self.assertEqual(code, 0, stderr)
        self.assertEqual(events[0]["event"], "started")
        self.assertEqual(events[-1]["event"], "completed")
        self.assertEqual(events[-1]["rows"], 3)
        self.assertTrue(any(event["event"] == "progress" for event in events))

        exported = self.artifact_path(events)
        baseline = self.dir / "baseline.csv"
        engine = make_engine({"DATABASE_URL": f"sqlite:///{self.db.as_posix()}"})
        try:
            run_export(
                engine,
                ExportRequest(
                    sql=self.sql,
                    query_text=self.sql,
                    extension="csv",
                    destination=baseline,
                ),
                QuietProgress,
            )
        finally:
            engine.dispose()

        self.assertEqual(exported.read_bytes(), baseline.read_bytes())
        self.assertIn("00001", exported.read_text(encoding="utf-8-sig"))

    def test_json_keeps_nulls_and_unicode(self):
        events, code, stderr = self.run_worker(self.payload("json"))

        self.assertEqual(code, 0, stderr)
        data = json.loads(self.artifact_path(events).read_text(encoding="utf-8"))
        self.assertEqual([row["KODE"] for row in data], ["00001", "00002", "00003"])
        self.assertIsNone(data[0]["CATATAN"])
        self.assertEqual(data[1]["CATATAN"], "baris1\nbaris2")
        self.assertEqual(data[2]["NAMA"], "Ünïcode")

    def test_xlsx_has_two_sheets(self):
        events, code, stderr = self.run_worker(self.payload("xlsx"))

        self.assertEqual(code, 0, stderr)
        with zipfile.ZipFile(self.artifact_path(events)) as archive:
            workbook = archive.read("xl/workbook.xml").decode("utf-8")
        self.assertEqual(re.findall(r'name="([^"]+)"', workbook), ["Hasil Query", "Query"])

    def test_cancel_leaves_no_final_file(self):
        payload = self.payload("csv", "batal.csv")
        payload["sql"] = (
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 300000) "
            "SELECT x AS X FROM n"
        )
        events, code, stderr = self.run_worker(payload, cancel_on_progress=True)

        self.assertEqual(code, 0, stderr)
        self.assertEqual(events[-1]["event"], "cancelled")
        self.assertFalse(any(event["event"] in {"completed", "artifact_ready"} for event in events))
        self.assertEqual(list(self.out.iterdir()) if self.out.exists() else [], [])

    def test_non_select_query_is_rejected(self):
        payload = self.payload("csv")
        payload["sql"] = "DELETE FROM polis"
        events, code, stderr = self.run_worker(payload)

        self.assertEqual(code, 1, stderr)
        self.assertEqual(events[-1]["event"], "error")
        self.assertEqual(events[-1]["code"], "query_invalid")
        self.assertFalse(self.out.exists() and any(self.out.iterdir()))

    def test_missing_database_is_reported(self):
        payload = self.payload("csv")
        payload["database"]["path"] = str(self.dir / "tidak-ada.sqlite")
        events, code, stderr = self.run_worker(payload)

        self.assertEqual(code, 1, stderr)
        self.assertEqual(events[-1]["code"], "database_missing")

    def test_connection_action_succeeds_for_sqlite(self):
        events, code, stderr = self.run_worker(
            {"database": {"driver": "sqlite", "path": str(self.db)}},
            action="test_connection",
        )

        self.assertEqual(code, 0, stderr)
        self.assertEqual(events[0]["event"], "started")
        self.assertEqual(events[-1]["event"], "completed")
        self.assertEqual(events[-1]["rows"], 1)
        self.assertFalse(any(event["event"] == "artifact_ready" for event in events))

    def test_connection_action_reports_a_non_database_file(self):
        broken = self.dir / "bukan.sqlite"
        broken.write_text("bukan database", encoding="utf-8")

        events, code, stderr = self.run_worker(
            {"database": {"driver": "sqlite", "path": str(broken)}},
            action="test_connection",
        )

        self.assertEqual(code, 1, stderr)
        self.assertEqual(events[-1]["event"], "error")
        self.assertEqual(events[-1]["code"], "database_invalid")

    def test_oracle_url_uses_structured_fields(self):
        payload = {
            "driver": "oracle",
            "host": "127.0.0.1",
            "port": 1521,
            "connect_type": "service_name",
            "service_name": "XE",
            "username": "demo",
            "password": "p@ss word",
            "client_dir": "",
        }
        with patch.object(sql_worker, "make_engine", return_value=object()) as make:
            sql_worker.oracle_engine(payload)

        url = make.call_args.args[0]["DATABASE_URL"]
        self.assertEqual(url.username, "demo")
        self.assertEqual(url.password, "p@ss word")
        self.assertEqual(url.host, "127.0.0.1")
        self.assertEqual(url.port, 1521)
        self.assertEqual(url.query["service_name"], "XE")
        self.assertNotIn("p@ss word", str(url))

    def test_oracle_connection_needs_a_password(self):
        payload = {
            "database": {
                "driver": "oracle",
                "host": "127.0.0.1",
                "port": 1521,
                "connect_type": "service_name",
                "service_name": "XE",
                "username": "demo",
                "password": "",
            }
        }
        events, code, stderr = self.run_worker(payload, action="test_connection")

        self.assertEqual(code, 1, stderr)
        self.assertEqual(events[-1]["event"], "error")
        self.assertEqual(events[-1]["code"], "password_missing")

    def test_oracle_client_folder_must_have_oci_dll(self):
        client = self.dir / "instantclient"
        client.mkdir()
        payload = {
            "database": {
                "driver": "oracle",
                "host": "127.0.0.1",
                "port": 1521,
                "connect_type": "service_name",
                "service_name": "XE",
                "username": "demo",
                "password": "rahasia-uji",
                "client_dir": str(client),
            }
        }
        events, code, stderr = self.run_worker(payload, action="test_connection")

        self.assertEqual(code, 1, stderr)
        self.assertEqual(events[-1]["code"], "oracle_client_invalid")
        self.assertNotIn("rahasia-uji", events[-1]["message"])

    def test_error_message_redacts_the_password(self):
        message = sql_worker.safe_message("gagal login rahasia-uji", "rahasia-uji")
        self.assertNotIn("rahasia-uji", message)
        self.assertIn("***", message)


if __name__ == "__main__":
    unittest.main()
