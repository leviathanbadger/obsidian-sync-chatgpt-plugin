"""One synthetic task event for a private, single-operator Windows MCP tunnel."""
import argparse
from contextlib import closing, contextmanager
import ctypes as c
from datetime import datetime, timezone
import hashlib
import hmac
import json
from pathlib import Path
import secrets
import sqlite3
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from event_webhook import CallbackError, callback, post, signing_key

FOLDER = Path(__file__).resolve().parents[1] / "target" / "tunnel-probe"
DATABASE = FOLDER / "event-probe.sqlite"
NAME = "probe.task_changed"
TOOL = "read_event_probe"
WINDOW = 2 * 3600


def schema(**fields):
    return {"type": "object", "properties": {name: {"type": "string", "description": description}
            for name, description in fields.items()}, "required": list(fields), "additionalProperties": False}


EVENT = {
    "name": NAME, "delivery": ["webhook"],
    "description": "Synthetic daily task change for a one-time wake-up test. No real vault data.",
    "inputSchema": schema(),
    "payloadSchema": schema(nonce="Pass this value to read_event_probe.", change="Synthetic change kind."),
}
READ = {
    "name": TOOL, "description": "Read the synthetic task receipt using the nonce from probe.task_changed.",
    "inputSchema": schema(nonce="The nonce in the delivered event data."),
    "annotations": {"readOnlyHint": True, "openWorldHint": False, "destructiveHint": False},
}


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
def state():
    # The CLI and one or more short-lived stdio sessions can share the probe.
    with closing(sqlite3.connect(DATABASE, timeout=12)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("CREATE TABLE IF NOT EXISTS probe (id INTEGER PRIMARY KEY, value BLOB)")
        row = db.execute("SELECT value FROM probe WHERE id=1").fetchone()
        data = json.loads(protect(row[0], decrypt=True)) if row else {}
        before = data.copy()
        now = time.time()
        if data.get("until", 0) <= now:
            data.clear()
        if data.get("subscription", {}).get("expires", 0) <= now:
            data.pop("subscription", None)
        yield data
        if before != data:
            if data:
                db.execute("REPLACE INTO probe VALUES (1,?)", (protect(json.dumps(data).encode()),))
            else:
                db.execute("DELETE FROM probe")


def enabled():
    if not DATABASE.is_file():
        return False
    with state() as data:
        return bool(data)


def subscribe(data, params, remove):
    delivery = params.get("delivery")
    if (params.get("name") != NAME or params.get("arguments", {}) != {}
            or not isinstance(delivery, dict) or delivery.get("mode") != "webhook"):
        raise ValueError
    url = delivery.get("url")
    callback(url)
    # The tunnel itself is the sole principal for this synthetic probe.
    sid = "sub_" + hashlib.sha256((NAME + "\n" + url).encode()).hexdigest()
    previous = data.get("subscription", {})
    if remove:
        if previous.get("id") == sid:
            data.pop("subscription")
            data["stage"] = "unsubscribed"
        return {}
    if previous and previous["id"] != sid:
        raise ValueError
    key = delivery.get("secret")
    signing_key(key)
    now = time.time()
    ttl = params.get("ttlMs")
    if ttl is not None and (type(ttl) is not int or ttl < 1000):
        raise ValueError
    expires = min(data["until"], int(now) + ttl // 1000) if ttl else data["until"]
    subscription = dict(id=sid, url=url, secret=key, expires=expires)
    verified = previous.get("verified", 0)
    if verified + 300 <= now or key != previous.get("secret"):
        post(subscription, {"type": "verification", "challenge": secrets.token_urlsafe(32)})
        verified = now
    subscription["verified"] = verified
    data.update(subscription=subscription, stage="verified")
    return {"id": sid, "refreshBefore": iso(expires), "cursor": None, "truncated": False}


def rpc(method, params):
    """Handle only probe requests. Never accept event payloads or send commands over MCP."""
    with state() as data:
        if not data:
            return {"error": {"code": -32601, "message": "Event probe disabled"}}
        if method == "events/list":
            data["discovered"] = True
            return {"result": {"events": [EVENT]}}
        if not isinstance(params, dict):
            return {"error": {"code": -32602, "message": "Invalid parameters"}}
        if method == "tools/call":
            args = params.get("arguments")
            nonce = args.get("nonce") if isinstance(args, dict) else None
            event = data.get("event")
            if (event and isinstance(nonce, str) and nonce.isascii()
                    and hmac.compare_digest(nonce, event["data"]["nonce"])):
                data["read"] = True
                return {"result": {"content": [{"type": "text", "text": "Synthetic receipt " + data["receipt"]}]}}
            return {"result": {"isError": True, "content": [{"type": "text", "text": "No matching event"}]}}
        if method not in ("events/subscribe", "events/unsubscribe"):
            return {"error": {"code": -32601, "message": "Unknown event method"}}
        try:
            return {"result": subscribe(data, params, method == "events/unsubscribe")}
        except CallbackError as error:
            data["stage"] = "callback error " + str(error)
            return {"error": {"code": -32015, "message": "Callback verification failed",
                              "data": {"reason": str(error)}}}
        except ValueError:
            data["stage"] = "invalid subscription or second subscriber"
            return {"error": {"code": -32602, "message": "Invalid probe subscription or already subscribed"}}


def fire(data):
    sub = data.get("subscription")
    if not sub:
        raise SystemExit("No verified subscription. Ask the Dot to subscribe first.")
    if data.get("accepted") or data.get("read") or data.get("permanent"):
        raise SystemExit("Probe already delivered or permanently rejected. Check status.")
    if data.get("attempts", 0) >= 3 or data.get("retry_after", 0) > time.time():
        raise SystemExit("Retry limit or backoff active.")
    if "event" not in data:
        data["event"] = {"eventId": "evt_" + secrets.token_hex(16), "name": NAME,
                         "timestamp": iso(time.time()), "cursor": None,
                         "data": {"nonce": secrets.token_hex(16), "change": "added"}}
        data["receipt"] = secrets.token_hex(6)
    data["attempts"] = data.get("attempts", 0) + 1
    try:
        post(sub, data["event"])
        data["accepted"] = True
        data["stage"] = "accepted"
    except CallbackError as error:
        reason = str(error)
        data["stage"] = "delivery error " + reason
        data["permanent"] = not (reason in ("timeout", "connection_failed", "http_408", "http_429")
                                 or reason.startswith("http_5"))
        data["retry_after"] = time.time() + 2 ** data["attempts"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["enable", "status", "fire", "disable"])
    action = parser.parse_args().action
    FOLDER.mkdir(parents=True, exist_ok=True)
    with state() as data:
        if action == "enable" and not data:
            data.update(until=int(time.time()) + WINDOW, stage="waiting")
        elif action == "disable":
            data.clear()
        elif action == "fire":
            fire(data)
        if not data:
            print("Event probe inactive.")
        else:
            print("Probe until", iso(data["until"]), "| initialized:", bool(data.get("initialized")),
                  "| events/list:", bool(data.get("discovered")),
                  "| subscribed:", bool(data.get("subscription")), "|", data["stage"],
                  "| receipt read:", bool(data.get("read")))
            if data.get("read"):
                print("Synthetic receipt", data["receipt"])
        failed = action == "fire" and not data.get("accepted")
    if failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
