from sqlalchemy import create_engine
from sqlalchemy.engine import make_url
from sqlalchemy.exc import ArgumentError


def make_engine(settings):
    """Create a SQLAlchemy engine from DATABASE_URL and ORACLE_CLIENT_DIR."""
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
