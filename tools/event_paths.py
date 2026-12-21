"""Shared location filters for observations with one or more note paths."""
from datetime import datetime, timedelta

from event_contracts import PATH_FIELDS
import note_changes as notes


def daily_paths(vault, start, days_ahead):
    """Resolve the entire local calendar window, including deleted or missing notes."""
    end = start + timedelta(days=days_ahead)
    result = notes.read("list_daily_notes", vault=vault, start_date=start.isoformat(), end_date=end.isoformat())
    days = result.get("days")
    if (result.get("vault") != vault or result.get("next_cursor")
            or not isinstance(days, list) or len(days) != days_ahead + 1):
        raise notes.ReaderUnavailable
    paths = {}
    for offset, entry in enumerate(days):
        day = (start + timedelta(days=offset)).isoformat()
        if not isinstance(entry, dict) or entry.get("date") != day:
            raise notes.ReaderUnavailable
        path = entry.get("path")
        try:
            notes.validate_path(path)
        except ValueError as error:
            raise notes.ReaderUnavailable from error
        if path in paths:
            raise notes.ReaderUnavailable
        paths[path] = (day, offset)
    return paths


def observation_day(stamp):
    try:
        observed = datetime.fromisoformat(stamp)
        if observed.tzinfo is None:
            raise notes.ReaderUnavailable
        return observed.astimezone().date()
    except (ValueError, TypeError, OverflowError, OSError) as error:
        raise notes.ReaderUnavailable from error


def filter_paths(name, args, rows):
    """Match all location constraints on the same side of a move."""
    if not any(key in args for key in ("path", "folder", "days_ahead")):
        yield from rows
        return

    # Journal pages can span midnight. Cache only for this page so layout
    # changes apply to the next read and idle subscriptions do no daily I/O.
    windows = {}
    for row in rows:
        for key in PATH_FIELDS[name]:
            path = row.get(key)
            if not path or ("path" in args and path != args["path"]):
                continue
            if "folder" in args and not path.startswith(args["folder"] + "/"):
                continue
            if "days_ahead" in args:
                start = observation_day(row["observed_at"])
                if start not in windows:
                    windows[start] = daily_paths(args["vault"], start, args["days_ahead"])
                match = windows[start].get(path)
                if match is None:
                    continue
                row = dict(row, date=match[0], days_ahead=match[1])
            yield row
            break
