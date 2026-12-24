"""Poll each vault subscription from its own checkpoint without starting analysis."""
import re
import time

from event_paths import filter_paths, validate_daily_scope
from event_contracts import (
    DAILY_FIELDS, CATALOG, EDIT, ATTACHMENT, ATTACHMENT_PATTERN, REFERENCE_PATTERN, PROPOSAL_PATTERN,
    COMMENT, SYNC, IMAGE, STATES, SEARCH, PROVIDER, GAP, PROPERTY, PROPERTY_KINDS, TASK,
)
from event_snapshots import search_baseline, search_changes, provider_baseline, provider_changes
from event_store import iso
import note_changes as notes


def sync_snapshot(vault):
    result = notes.read("get_sync_status", vault=vault)
    if (result.get("vault") != vault or result.get("state") not in STATES
            or type(result.get("ready")) is not bool):
        raise notes.ReaderUnavailable
    return {"state": result["state"], "ready": result["ready"]}


def sync_changes(sub):
    args, previous = sub["args"], sub["cursor"]
    current = sync_snapshot(args["vault"])
    sub["cursor"] = current
    changes = []
    if args.get("health_only"):
        # A ready desktop vault may have no Sync observer at subscription.
        # Once observed, losing that observer counts as a failure. Persist
        # the failure across attempts so a retry loop never signals success.
        failed = previous.get("failed", previous["state"] not in ("synced", "syncing", "unconfigured"))
        state = current["state"]
        if state == "syncing":
            current["failed"] = failed
        elif state == "unconfigured":
            current["failed"] = failed or previous["state"] != "unconfigured"
        else:
            current["failed"] = state != "synced"
        if current["ready"] != previous["ready"]:
            changes.append("readiness_restored" if current["ready"] else "readiness_lost")
        if current["failed"] != failed:
            changes.append("sync_failed" if current["failed"] else "sync_recovered")
        if not changes:
            return
    if (previous == current or current["state"] not in args["states"]
            or args.get("ready", current["ready"]) != current["ready"]):
        return
    now = time.time()
    data = dict(vault=args["vault"], observed_at=iso(now), state=current["state"], ready=current["ready"],
                previous_state=previous["state"], previous_ready=previous["ready"])
    if changes:
        data["health_changes"] = changes
    notes.enqueue(sub, SYNC, [data], now)


def journal_page(name, args, cursor=None):
    if name == ATTACHMENT:
        return notes.edit_page(args["vault"], cursor, attachments=True)
    if name == EDIT:
        return notes.edit_page(args["vault"], cursor)
    if name == PROPERTY:
        selection = {k: args[k] for k in ("property", "from", "to") if k in args}
        return notes.page(args["vault"], cursor, property_filter=selection)
    if name == TASK:
        selection = {k: args[k] for k in ("heading_path", "include_subheadings") if k in args}
        return notes.page(args["vault"], cursor, "list_task_changes", **selection)
    tool = "list_changes" if name in (notes.NAME, notes.DAILY) else "list_media_changes"
    return notes.page(args["vault"], cursor, tool)


def baseline(name, args, *, lifetime=0):
    vault = args["vault"]
    if "days_ahead" in args:
        validate_daily_scope(args, time.time(), lifetime)
    if name == SEARCH:
        return search_baseline(args)
    if name == PROVIDER:
        return provider_baseline(args)
    if name == GAP:
        if vault not in notes.read("list_vaults")["vaults"]:
            raise notes.ReaderUnavailable
        return None
    if name == SYNC:
        return sync_snapshot(vault)
    if name == COMMENT:
        # Only the snapshot's checkpoint is retained. Never enqueue comment content.
        cursor = notes.read("list_comments", vault=vault, limit=1).get("change_cursor")
        if not isinstance(cursor, str) or not cursor:
            raise notes.ReaderUnavailable
        return cursor
    return journal_page(name, args)["next_cursor"]


def matches(name, args, item):
    if name in (EDIT, ATTACHMENT):
        identifier = "proposal_id" if name == EDIT else "attachment_id"
        return (item["status"] in args["statuses"] and all(
            item.get(key) == args[key] for key in ("client_reference", identifier) if key in args))
    if "comment_id" in args and args["comment_id"] != item.get("comment_id"):
        return False
    if name == TASK:
        return (item["kind"] in args["kinds"] and all(item.get(k) == args[k] for k in ("depth", "marker", "status") if k in args))
    if name in (COMMENT, PROPERTY):
        return item["kind"] in args["kinds"]
    owner = "comment" if item.get("comment_id") else "note"
    return (item["media_kind"] == ("image" if name == IMAGE else "video")
            and item["stage"] in args["stages"] and item["status"] in args["statuses"]
            and args.get("owner", owner) == owner
            and args.get("media_index", item["media_index"]) == item["media_index"])


def observations(name, args, changes):
    if name in (notes.NAME, notes.DAILY):
        yield from notes.observations(name, args, changes)
        return
    schema = CATALOG[name]["payloadSchema"]["properties"]["changes"]["items"]
    for item in changes:
        if name == PROPERTY:
            change = item.get("property_change")
            if (not isinstance(change, dict) or change.get("property") != args["property"]
                    or change.get("kind") not in PROPERTY_KINDS):
                raise notes.ReaderUnavailable
            item = dict(item, note_kind=item["kind"], kind=change["kind"], property=args["property"],
                        previous_type=change.get("previous_type"), current_type=change.get("current_type"))
        if not matches(name, args, item):
            continue
        # The payload schema is the allowlist. No journal cursors, URLs or free text.
        data = {"vault": args["vault"]}
        for key, field in schema["properties"].items():
            if key in ("vault", "history_gap") or key in DAILY_FIELDS or item.get(key) is None:
                continue
            value = item[key]
            if (field["type"] == "string" and not isinstance(value, str)
                    or field["type"] == "integer" and (type(value) is not int or value < 0)
                    or "enum" in field and value not in field["enum"]):
                raise notes.ReaderUnavailable
            data[key] = value
        if not data.keys() >= set(schema["required"]):
            raise notes.ReaderUnavailable
        if name == ATTACHMENT:
            if (not re.fullmatch(ATTACHMENT_PATTERN, data["attachment_id"])
                    or "client_reference" in data and not re.fullmatch(REFERENCE_PATTERN, data["client_reference"])):
                raise notes.ReaderUnavailable
        if name == EDIT:
            if "paths" in data:
                paths = data["paths"]
                if (not isinstance(paths, list) or not 2 <= len(paths) <= 8
                        or not all(isinstance(p, str) for p in paths) or paths[0] != data["path"]
                        or len(set(paths)) != len(paths)):
                    raise notes.ReaderUnavailable
                try:
                    for path in paths:
                        notes.validate_path(path)
                except ValueError as error:
                    raise notes.ReaderUnavailable from error
            counts = data["operations"]
            if (not re.fullmatch(PROPOSAL_PATTERN, data["proposal_id"])
                    or "client_reference" in data and not re.fullmatch(REFERENCE_PATTERN, data["client_reference"])
                    or type(data["rebased"]) is not bool or not isinstance(counts, dict) or len(counts) > 64
                    or any(not re.fullmatch("[a-z_]{1,48}", op) or type(n) is not int or not 1 <= n <= 256
                           for op, n in counts.items())):
                raise notes.ReaderUnavailable
        yield data


def collect(sub):
    """Advance past filtered items too. The worker commits cursor and queue together."""
    if len(sub["queue"]) >= notes.PAGE:
        return
    name = sub.get("name", notes.NAME)  # Older subscriptions were all note.changed.
    args = sub["args"]
    vault, cursor = args["vault"], sub["cursor"]
    if name == GAP:
        return
    if name == SEARCH:
        return search_changes(sub)
    if name == PROVIDER:
        return provider_changes(sub)
    if name == SYNC:
        return sync_changes(sub)

    try:
        if name == COMMENT:
            batch = notes.read("list_comment_changes", vault=vault, cursor=cursor, limit=notes.PAGE)
        else:
            batch = journal_page(name, args, cursor)
    except notes.ExpiredCursor:
        sub["cursor"] = baseline(name, args)
        sub["more"] = False
        return "cursor_expired"
    # An empty idle page may keep the cursor. Replaying a nonempty page
    # with that cursor would emit the same observations on every poll.
    if (not isinstance(batch, dict) or not isinstance(batch.get("next_cursor"), str)
            or not batch["next_cursor"] or not isinstance(batch.get("changes"), list)
            or len(batch["changes"]) > notes.PAGE or type(batch.get("has_more")) is not bool
            or (batch["next_cursor"] == cursor and (batch["changes"] or batch["has_more"]))):
        raise notes.ReaderUnavailable
    rows = observations(name, args, batch["changes"])
    notes.enqueue(sub, name, filter_paths(name, args, rows), time.time())
    sub["cursor"] = batch["next_cursor"]
    sub["more"] = batch["has_more"]
