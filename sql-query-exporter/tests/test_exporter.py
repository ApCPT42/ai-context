import csv
import json
import re
import sys
import tempfile
import unittest
import zipfile
from datetime import date, datetime
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from exporter import (  # noqa: E402
    Progress,
    cell_value,
    excel_value,
    export_value,
    make_engine,
    normalize_query,
    run_export,
    validate_query,
    write_json,
)
from exporter.service import ExportRequest  # noqa: E402
from exporter.writers import write_csv, write_excel  # noqa: E402


class QuietProgress(Progress):
    def __enter__(self):
        from time import perf_counter

        self.started_at = perf_counter()
        return self

    def render(self, message, finished=False):
        pass

    def __exit__(self, error_type, error, traceback):
        return False


class SerializationTest(unittest.TestCase):
    def test_values(self):
        self.assertEqual(export_value(date(2026, 12, 10)), "2026-12-10")
        self.assertEqual(export_value(datetime(2026, 12, 10, 14, 30)), "2026-12-10T14:30:00")
        self.assertEqual(export_value(b"\x00\x01"), "base64:AAE=")
        self.assertEqual(export_value(float("nan")), "nan")
        self.assertEqual(export_value(Decimal("1.50")), "1.50")
        self.assertIsNone(export_value(None))

    def test_cell_value(self):
        self.assertEqual(cell_value({"a": 1}), '{"a": 1}')
        self.assertEqual(cell_value(["x", None]), '["x", null]')

    def test_excel_value(self):
        self.assertEqual(excel_value(Decimal("12.5")), 12.5)
        self.assertEqual(excel_value(Decimal("0.1234567890123456")), "0.1234567890123456")
        self.assertEqual(excel_value(10**15), "1000000000000000")
        self.assertEqual(excel_value("00001"), "00001")


class ValidationTest(unittest.TestCase):
    def test_normalize_query(self):
        self.assertEqual(normalize_query("SELECT 1;\r\n"), "SELECT 1")
        self.assertEqual(normalize_query("SELECT ';' AS a"), "SELECT ';' AS a")

    def test_validate_query(self):
        validate_query("SELECT 1")
        validate_query("-- komentar\nWITH x AS (SELECT 1) SELECT * FROM x")
        validate_query("/* catatan */ SELECT 1")
        with self.assertRaises(ValueError):
            validate_query("DROP TABLE t")
        with self.assertRaises(ValueError):
            validate_query("UPDATE t SET a = 1")


class WriterTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.columns = ["KODE", "NAMA", "KOSONG"]
        self.rows = [["00001", "Polis, A", None], ["00002", 'kutip "x"', "isi"]]

    def tearDown(self):
        self.tmp.cleanup()

    def test_csv_bytes(self):
        path = self.dir / "out.csv"
        self.assertEqual(write_csv(path, self.columns, self.rows), 2)
        raw = path.read_bytes()
        self.assertTrue(raw.startswith(b"\xef\xbb\xbf"))
        self.assertIn(b"\r\n", raw)
        with path.open(encoding="utf-8-sig", newline="") as file:
            data = list(csv.reader(file))
        self.assertEqual(data[0], self.columns)
        self.assertEqual(data[1], ["00001", "Polis, A", ""])
        self.assertEqual(data[2][1], 'kutip "x"')

    def test_excel_sheets(self):
        path = self.dir / "out.xlsx"
        self.assertEqual(write_excel(path, self.columns, self.rows, "SELECT 1"), 2)
        with zipfile.ZipFile(path) as archive:
            workbook = archive.read("xl/workbook.xml").decode("utf-8")
        self.assertEqual(re.findall(r'name="([^"]+)"', workbook), ["Hasil Query", "Query"])

    def test_json_output(self):
        path = self.dir / "out.json"
        self.assertEqual(write_json(path, self.columns, self.rows), 2)
        data = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(data[1], {"KODE": "00002", "NAMA": 'kutip "x"', "KOSONG": "isi"})

    def test_json_duplicate_columns(self):
        with self.assertRaises(ValueError):
            write_json(self.dir / "dup.json", ["A", "A"], [["1", "2"]])


class ServiceTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.engine = make_engine({"DATABASE_URL": f"sqlite:///{self.dir / 'db.sqlite'}"})
        with self.engine.begin() as connection:
            connection.exec_driver_sql("CREATE TABLE polis (kode TEXT, nama TEXT, kosong TEXT)")
            connection.exec_driver_sql(
                "INSERT INTO polis VALUES ('00001', 'Polis, A', NULL),"
                " ('00002', 'Polis B', 'ada'), ('00003', 'Polis C', NULL)"
            )
        self.sql = "SELECT kode AS KODE, nama AS NAMA, kosong AS KOSONG FROM polis ORDER BY kode"

    def tearDown(self):
        self.engine.dispose()
        self.tmp.cleanup()

    def request(self, extension, use_percentage=False):
        return ExportRequest(
            sql=self.sql,
            query_text=self.sql,
            extension=extension,
            destination=self.dir / "output" / f"hasil.{extension}",
            use_percentage=use_percentage,
        )

    def test_csv_export(self):
        result = run_export(self.engine, self.request("csv"), QuietProgress)
        self.assertEqual(result.rows, 3)
        text = result.destination.read_text(encoding="utf-8-sig")
        self.assertIn('00001,"Polis, A",', text)

    def test_percentage_mode(self):
        result = run_export(self.engine, self.request("json", use_percentage=True), QuietProgress)
        self.assertEqual(result.rows, 3)
        data = json.loads(result.destination.read_text(encoding="utf-8"))
        self.assertEqual([row["KODE"] for row in data], ["00001", "00002", "00003"])
        self.assertIsNone(data[0]["KOSONG"])

    def test_no_overwrite(self):
        first = run_export(self.engine, self.request("csv"), QuietProgress)
        original = first.destination.read_bytes()
        with self.assertRaises(ValueError):
            run_export(self.engine, self.request("csv"), QuietProgress)
        self.assertEqual(first.destination.read_bytes(), original)

    def test_non_select_rejected(self):
        with self.assertRaises(ValueError):
            validate_query("DELETE FROM polis")


if __name__ == "__main__":
    unittest.main()
