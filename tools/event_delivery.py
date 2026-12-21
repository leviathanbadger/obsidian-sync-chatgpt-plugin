"""Local journal consumer and persistent, ordered webhook delivery."""
from copy import deepcopy
import sqlite3
import time

from event_store import iso
from event_webhook import post, CallbackError
import note_changes as notes
from note_events import store
from event_sources import collect

POLL_SECONDS = 5
MAX_ATTEMPTS = 6


def revoke(data, sid):
    del data["subscriptions"][sid]
    data["revoked"] = data.get("revoked", 0) + 1


def finish(sub, reason):
    queue = sub["queue"]
    item = queue[0]
    if not reason:
        queue.pop(0)
        sub["delivered"] += 1
        return
    transient = (reason in ("timeout", "connection_failed", "http_408", "http_429")
                 or reason.startswith("http_5"))
    if transient and item["attempts"] < MAX_ATTEMPTS:
        item["due"] = time.time() + 5 * 2 ** (item["attempts"] - 1)
        return
    queue.pop(0)
    sub["failed"] += 1
    if queue:
        queue[0]["event"]["data"]["history_gap"] = True
    else:
        sub["gap"] = True


def process(sid, vaults):
    # Do network I/O outside transactions. A cursor comparison prevents
    # competing stdio sessions from adding a page twice.
    with store() as data:
        current = data.get("subscriptions", {}).get(sid)
        if not current:
            return
        if current["args"]["vault"] not in vaults:
            revoke(data, sid)
            return
        original_queue = current["queue"]
        sub = deepcopy(current)
        cursor = sub["cursor"]
    if sub.get("poll_after", 0) <= time.time():
        collect(sub)
        sub["poll_after"] = time.time() + (1 if sub["more"] else POLL_SECONDS)
    with store() as data:
        current = data.get("subscriptions", {}).get(sid)
        if not current or current["cursor"] != cursor or current["queue"] != original_queue:
            return
        for key in ("cursor", "queue", "gaps", "more", "poll_after"):
            current[key] = sub[key]
        if sub.get("gap"):
            current["gap"] = True
        else:
            current.pop("gap", None)
        if not current["queue"] or current["queue"][0]["due"] > time.time():
            return
        # Commit a short lease and the immutable event ID before the POST.
        # A crash leaves the same delivery available for another attempt.
        item = current["queue"][0]
        if item["attempts"] >= MAX_ATTEMPTS:
            finish(current, "timeout")
            return
        item["attempts"] += 1
        item["due"] = time.time() + 60
        event = item["event"]
    reason = None
    try:
        post(current, event)
    except CallbackError as error:
        reason = str(error)
    with store() as data:
        sub = data.get("subscriptions", {}).get(sid)
        if not sub or not sub["queue"] or sub["queue"][0] != item:
            return
        if reason in ("http_401", "http_403", "http_404", "http_410"):
            revoke(data, sid)
        else:
            finish(sub, reason)
    return reason


def tick():
    with store() as data:
        now = time.time()
        due = [sid for sid, sub in data.get("subscriptions", {}).items()
               if sub.get("poll_after", 0) <= now or sub["queue"] and sub["queue"][0]["due"] <= now]
    if not due:
        return 1 if data.get("subscriptions") else POLL_SECONDS
    status = "healthy"
    try:
        vaults = notes.read("list_vaults")["vaults"]
        if not isinstance(vaults, list) or not all(isinstance(v, str) for v in vaults):
            raise notes.ReaderUnavailable
        for sid in due:
            try:
                status = process(sid, vaults) or status
            except notes.ReaderUnavailable:
                status = "waiting for reader"
    except notes.ReaderUnavailable:
        status = "waiting for reader"
    with store() as data:
        if data:
            data.update(status=status, checked=iso(time.time()))
    return POLL_SECONDS if status == "waiting for reader" else 1


def run(stop):
    delay = 1
    while not stop.wait(delay):
        try:
            delay = tick()
        except (sqlite3.Error, OSError, ValueError, KeyError, TypeError, AttributeError):
            # Leave committed work available. Never log RPC frames or secrets.
            delay = POLL_SECONDS
