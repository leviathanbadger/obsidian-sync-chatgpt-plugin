"""Shared location filters for observations with one or more note paths."""
from datetime import date, datetime, timedelta
from fnmatch import fnmatchcase

from event_contracts import EDIT, InvalidFilter, LOOKAHEAD, PATH_FIELDS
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


def matches_path(pattern, path):
    """Match the entire journal path in memory, including the old side of a move."""
    if "*" not in pattern and "?" not in pattern:
        return path == pattern
    # Match writer globs. Escape the only fnmatch character class opener so
    # bracketed Obsidian titles remain literal. A single * never sees a slash.
    parts = pattern.replace("[", "[[]").split("/")
    names = path.split("/")
    p = i = 0
    recursive = None
    while i < len(names):
        if p < len(parts) and parts[p] == "**":
            p += 1
            recursive = p, i
        elif p < len(parts) and fnmatchcase(names[i], parts[p]):
            p += 1
            i += 1
        elif recursive is not None:
            # Only the latest ** needs to absorb another component.
            p, start = recursive
            i = start + 1
            recursive = p, i
        else:
            return False
    return all(part == "**" for part in parts[p:])


def matches_location(location, path):
    return (("path" not in location or matches_path(location["path"], path))
            and ("folder" not in location or path.startswith(location["folder"] + "/"))
            and not any(path.startswith(f + "/") for f in location.get("exclude_folders", [])))


def validate_daily_scope(args, now, lifetime):
    """Use the reader's layout, including missing notes and nested date folders."""
    start = date.fromtimestamp(now)
    ahead = args["days_ahead"]
    location = args.get("search", args)
    if not lifetime or not any(k in location for k in ("path", "folder", "exclude_folders")):
        daily_paths(args["vault"], start, ahead)
        return

    # Today's window can be disjoint even when tomorrow's matches. Cover all
    # local calendar days before expiration, in at most two reader pages.
    last = date.fromtimestamp(int(now) + lifetime - 1) + timedelta(days=ahead)
    while start <= last:
        span = min(LOOKAHEAD["maximum"], (last - start).days)
        paths = daily_paths(args["vault"], start, span)
        if any(matches_location(location, path) for path in paths):
            return
        start += timedelta(days=span + 1)
    if "search" in args:
        raise InvalidFilter("No daily note path matches search.folder and search.exclude_folders during this "
                            "subscription. Adjust the folders or omit days_ahead.")
    raise InvalidFilter("No daily note path matches the path or folder during this subscription. "
                        "Use the vault's daily layout, adjust days_ahead or omit the daily filter.")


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
        paths = row.get("paths") if name == EDIT else None
        for path in paths or (row.get(key) for key in PATH_FIELDS[name]):
            if not path or not matches_location(args, path):
                continue
            if "days_ahead" in args:
                start = observation_day(row["observed_at"])
                if start not in windows:
                    windows[start] = daily_paths(args["vault"], start, args["days_ahead"])
                match = windows[start].get(path)
                if match is None:
                    continue
                row = dict(row, date=match[0], days_ahead=match[1])
            yield dict(row, path=path) if paths else row
            break
