import xlsxwriter

from ..serialization import excel_value

EXCEL_MAX_ROWS = 1_048_576
EXCEL_MAX_CELL_UNITS = 32_767
EXCEL_MAX_CELL_LINE_FEEDS = 253


def query_cell_texts(query_text):
    """Split SQL text so each part fits one Excel cell."""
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
    """Write sheet `Hasil Query` plus sheet `Query` with the SQL text."""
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
