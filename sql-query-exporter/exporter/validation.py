import re
from pathlib import Path

QUERY_START = re.compile(
    r"(?:\s|--[^\n]*(?:\n|$)|(?>/\*.*?\*/))*(?:SELECT|WITH)\b", re.I | re.S
)
INVALID_FILENAME_CHARACTERS = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
WINDOWS_DEVICE_NAME = re.compile(
    r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]", re.I
)


def normalize_query(query_text):
    """Normalize line endings and drop one trailing semicolon."""
    normalized = query_text.replace("\r\n", "\n").replace("\r", "\n")
    return normalized.strip().removesuffix(";")


def validate_query(sql):
    """Reject input that clearly is not a single SELECT or WITH query.

    This check is not a security boundary. Use a read-only database account.
    """
    if not QUERY_START.match(sql):
        raise ValueError("Isi query.txt dengan satu query SELECT atau WITH ... SELECT.")


def validate_output_name(name, extension, directory):
    """Return a usable file name for `extension` or raise ValueError."""
    stem, dot, suffix = name.rpartition(".")
    if dot and suffix.lower() in {"csv", "xlsx", "json"}:
        if suffix.lower() != extension:
            raise ValueError(f"Gunakan ekstensi .{extension} sesuai format yang dipilih.")
        name = stem

    device_name = name.partition(".")[0].rstrip()
    if (not name or name.endswith((".", " "))
            or INVALID_FILENAME_CHARACTERS.search(name)
            or WINDOWS_DEVICE_NAME.fullmatch(device_name)):
        raise ValueError("Nama file tidak valid. Masukkan nama file yang berlaku di Windows.")

    filename = f"{name}.{extension}"
    if len(filename.encode("utf-16-le")) > 510:
        raise ValueError("Nama file terlalu panjang. Gunakan nama yang lebih pendek.")

    if (Path(directory) / filename).exists():
        raise ValueError(f"File {filename} sudah ada. Masukkan nama lain.")
    return filename
