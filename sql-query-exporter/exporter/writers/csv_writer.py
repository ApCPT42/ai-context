import csv

from ..serialization import cell_value


def write_csv(path, columns, rows):
    """Write UTF-8 BOM CSV with comma, CRLF and empty fields for NULL."""
    with path.open("w", encoding="utf-8-sig", newline="") as file:
        writer = csv.writer(file)
        writer.writerow(columns)
        count = 0
        for count, row in enumerate(rows, start=1):
            writer.writerow(cell_value(value) for value in row)
    return count
