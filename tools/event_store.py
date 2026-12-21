"""Transactional per-user event storage for the Windows tunnel."""
from contextlib import closing, contextmanager
import ctypes as c
from datetime import datetime, timezone
import json
import sqlite3


def iso(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def protect(data, *, decrypt=False):
    """DPAPI scope is the signed-in worker account. Never persist a plaintext callback."""
    class Blob(c.Structure):
        _fields_ = [("size", c.c_uint32), ("pointer", c.c_void_p)]
    buf = c.create_string_buffer(data)
    source, result = Blob(len(data), c.addressof(buf)), Blob()
    api = c.WinDLL("crypt32", use_last_error=True)
    operation = api.CryptUnprotectData if decrypt else api.CryptProtectData
    if not operation(c.byref(source), None, None, None, None, 1, c.byref(result)):
        raise OSError("Windows data protection unavailable")
    try:
        return c.string_at(result.pointer, result.size)
    finally:
        c.WinDLL("kernel32").LocalFree(c.c_void_p(result.pointer))


@contextmanager
def state(database, *, timeout=12):
    # The CLI and one or more short-lived stdio sessions can share an encrypted record.
    with closing(sqlite3.connect(database, timeout=timeout)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("CREATE TABLE IF NOT EXISTS probe (id INTEGER PRIMARY KEY, value BLOB)")
        row = db.execute("SELECT value FROM probe WHERE id=1").fetchone()
        data = json.loads(protect(row[0], decrypt=True)) if row else {}
        before = json.dumps(data)
        yield data
        after = json.dumps(data)
        if before != after:
            if data:
                db.execute("REPLACE INTO probe VALUES (1,?)", (protect(after.encode()),))
            else:
                db.execute("DELETE FROM probe")
