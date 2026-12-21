"""Opt-in, time-limited local audit of Obsidian tool names and daily date coverage."""
import argparse
from datetime import date, datetime, timedelta
import hashlib
import json
from pathlib import Path
import secrets
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from event_paths import daily_paths
from event_store import state
import note_changes
import note_events

# Never accept an arbitrary name, argument or result string as a log field.
TOOLS = frozenset("""
    list_vaults list_directory read_file read_files read_daily_note read_daily_notes
    list_daily_notes list_tasks list_task_changes list_changes get_outline read_section
    get_note_info get_note_context search_notes get_search_snapshot find_notes
    list_recent_notes get_links get_backlinks resolve_link list_properties list_tags
    get_index_status get_sync_status get_image_description read_image get_video_metadata
    list_media_changes list_comments get_comment list_orphan_comments list_comment_changes
    create_comment update_comment delete_comment reattach_comment
""".split())
MAX_CALLS = 512
ROWS = {"list_tasks": "tasks", "search_notes": "results", "list_daily_notes": "days",
        "read_daily_notes": "days", "read_files": "files", "find_notes": "notes",
        "list_recent_notes": "notes", "get_search_snapshot": "matches",
        "list_task_changes": "changes", "list_changes": "changes"}


def database():
    return note_events.DATABASE.with_name("tool-trace.sqlite")


def fingerprint(key, vault, path):
    return hashlib.blake2b(json.dumps([vault, path]).encode(), key=key, digest_size=16).hexdigest()


def calendar_date(value):
    if isinstance(value, str) and len(value) == 10:
        try:
            return date.fromisoformat(value).isoformat()
        except ValueError:
            pass
    return None


def arm(start, end):
    if not time.time() < end or not 0 < end - start <= 2 * 3600:
        raise ValueError("Choose a window of up to two hours ending in the future.")
    # Compare arbitrary layouts without saving any vault name or path.
    key = secrets.token_bytes(32)
    first = date.fromtimestamp(start) - timedelta(days=7)
    days = {}
    for vault in note_changes.read("list_vaults")["vaults"]:
        for path, (day, _) in daily_paths(vault, first, 30).items():
            days[fingerprint(key, vault, path)] = day
    if not days:
        raise ValueError("No daily note layouts available.")
    with state(database()) as data:
        if data:
            raise ValueError("Review and clear the previous trace first.")
        data.update(start=start, end=end, key=key.hex(), days=days, calls=[], overflow=False)


def load():
    """Called once per relay startup. Optional diagnostics must never block startup."""
    try:
        if database().is_file():
            with state(database(), timeout=0.1) as data:
                if data and time.time() < data["end"]:
                    data["attached"] = time.time()
                    return Trace(data)
    except Exception:
        pass
    return None


class Trace:
    def __init__(self, data):
        self.start, self.end = data["start"], data["end"]
        self.key = bytes.fromhex(data["key"])
        self.days = data["days"]
        self.pending = {}

    def day(self, vault, path):
        if isinstance(vault, str) and isinstance(path, str):
            return self.days.get(fingerprint(self.key, vault, path))
        return None

    def request(self, message):
        try:
            now = time.time()
            if not self.start <= now < self.end or "id" not in message:
                return
            params = message["params"]
            name = params.get("name")
            if name not in TOOLS:
                return
            args = params.get("arguments") or {}
            vault = args.get("vault")
            if not isinstance(vault, str) or len(vault) > 512:
                vault = None
            row = dict(at=now, tool=name, outcome="unconfirmed")
            for field in ("date", "start_date", "end_date"):
                if day := calendar_date(args.get(field)):
                    row[field] = day
            if name == "list_tasks" and any(k in row for k in ("start_date", "end_date")):
                field = args.get("date_field") or "due"
                if field in ("due", "scheduled", "start", "created", "done", "cancelled"):
                    row["task_date_field"] = field
            if "path" in args or "paths" in args:
                paths = [args["path"]] if "path" in args else args["paths"][:16]
                row["requested_daily_paths"] = sorted({d for p in paths if (d := self.day(vault, p))})
            if "folder" in args:
                row["folder_filter"] = True
            if args.get("cursor"):
                row["continuation"] = True
            with state(database(), timeout=0.1) as data:
                if data.get("key") != self.key.hex():
                    return
                if len(data["calls"]) >= MAX_CALLS:
                    data["overflow"] = True
                    return
                index = len(data["calls"])
                data["calls"].append(row)
            # Request IDs and vault selectors only live in memory while in flight.
            self.pending[message["id"]] = (index, name, vault)
        except Exception:
            pass

    def response(self, raw):
        try:
            if time.time() >= self.end:
                self.pending.clear()
                return
            if not self.pending or len(raw) > 2 * 1024 * 1024:
                return
            message = json.loads(raw)
            if "method" in message or "id" not in message:
                return
            request = self.pending.pop(message["id"], None)
            if request is None:
                return
            index, name, vault = request
            result = message.get("result")
            failed = "error" in message or not isinstance(result, dict) or result.get("isError")
            update = dict(outcome="error" if failed else "ok")
            if not failed and name in ROWS:
                body = result.get("structuredContent")
                if not isinstance(body, dict):
                    # Some gateways preserve only the reader's JSON text block.
                    try:
                        body = json.loads(result["content"][0]["text"])
                    except (KeyError, IndexError, ValueError, TypeError):
                        body = None
                rows = body.get(ROWS[name]) if isinstance(body, dict) else None
                if isinstance(rows, list):
                    returned, missing = set(), set()
                    for item in rows[:1000]:
                        if not isinstance(item, dict):
                            continue
                        day = (calendar_date(item.get("date")) if name in ("list_daily_notes", "read_daily_notes")
                               else self.day(item.get("vault", vault), item.get("path")))
                        if day:
                            unavailable = "error" in item or item.get("status") in ("error", "missing")
                            (missing if unavailable else returned).add(day)
                    update.update(rows=len(rows), returned_daily_dates=sorted(returned))
                    if missing:
                        update["unavailable_dates"] = sorted(missing)
            with state(database(), timeout=0.1) as data:
                if data.get("key") == self.key.hex():
                    data["calls"][index].update(update)
        except Exception:
            pass


def local(stamp):
    return datetime.fromtimestamp(stamp).astimezone().isoformat(timespec="seconds")


def report(data):
    if not data:
        print("No trace configured.")
        return
    print("Local window", local(data["start"]), "to", local(data["end"]))
    print("Relay attached", local(data["attached"]) if "attached" in data else "pending reload")
    print("Calls", len(data["calls"]), "| limit reached", data["overflow"])
    for row in data["calls"]:
        print(json.dumps(dict(row, at=local(row["at"]))))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    schedule = commands.add_parser("arm")
    schedule.add_argument("start", type=datetime.fromisoformat)
    schedule.add_argument("end", type=datetime.fromisoformat)
    commands.add_parser("report")
    commands.add_parser("clear")
    args = parser.parse_args()
    if args.action == "arm":
        arm(args.start.timestamp(), args.end.timestamp())
        print("Trace armed. Reload the tunnel to attach.")
    elif database().is_file():
        with state(database()) as data:
            if args.action == "clear":
                data.clear()
                print("Trace cleared.")
            else:
                report(data)
    else:
        print("No trace configured.")


if __name__ == "__main__":
    main()
