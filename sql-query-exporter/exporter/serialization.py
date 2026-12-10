import json
import math
from base64 import b64encode
from datetime import date, time
from decimal import Decimal


def export_value(value):
    """Normalize one database value for JSON output."""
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
    """Normalize one value for CSV output."""
    value = export_value(value)
    if isinstance(value, (dict, list)):
        return json.dumps(value, ensure_ascii=False, default=export_value)
    return value


def excel_value(value):
    """Normalize one value for XLSX output without losing digits."""
    if isinstance(value, Decimal) and value.is_finite() and len(value.as_tuple().digits) <= 15:
        number = float(value)
        if math.isfinite(number) and Decimal(str(number)) == value:
            return number
    if isinstance(value, int) and abs(value) >= 10**15:
        return str(value)
    return cell_value(value)
