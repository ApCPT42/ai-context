import json

from ..serialization import export_value


def write_json(path, columns, rows):
    """Write an array of objects. Column names must be unique."""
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
