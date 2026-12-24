"""Local journal consumer and persistent, ordered webhook delivery."""
from copy import deepcopy
import sqlite3
import time

from event_store import iso
from event_contracts import GAP
from event_webhook import post, CallbackError
import note_changes as notes
from note_events import store
from event_sources import collect

POLL_SECONDS = 5
MAX_ATTEMPTS = 6


def revoke(data, sid):
    del data["subscriptions"][sid]
    data["revoked"] = data.get("revoked", 0) + 1


def history_gap(data, source, reason):
    """Fan out in the same transaction as the lost checkpoint or delivery."""
    name = source.get("name", notes.NAME)
    if name == GAP:
        return  # A failed gap callback must never generate more gap callbacks.
    vault = source["args"]["vault"]
    now = time.time()
    for target in data["subscriptions"].values():
        args = target["args"]
        if (target.get("name") != GAP or args["vault"] != vault or name not in args["source_events"]
                or args.get("subscription_id", source["id"]) != source["id"]):
            continue
        if len(target["queue"]) >= notes.PAGE:
            target["failed"] += 1
            target["gap"] = True
            continue
        row = dict(vault=vault, subscription_id=source["id"], source_event=name,
                   reason=reason, observed_at=iso(now))
        notes.enqueue(target, GAP, [row], now)


def finish(data, sub, reason):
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
    history_gap(data, sub, "delivery_failed")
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
        instance = current.get("instance")
        original_queue = current["queue"]
        sub = deepcopy(current)
        cursor = sub["cursor"]
    loss = None
    polling_error = None
    if sub.get("poll_after", 0) <= time.time():
        try:
            loss = collect(sub)
        except (notes.ReaderUnavailable, KeyError, ValueError, TypeError, AttributeError, RecursionError, OverflowError):
            # A single journal may be down even though access to this vault
            # was just confirmed. Deliver already committed work on time.
            sub = deepcopy(current)
            polling_error = "waiting for reader"
        if loss:
            sub["gaps"] += 1
            sub["gap"] = True
        sub["poll_after"] = time.time() + (1 if sub["more"] else POLL_SECONDS)
    with store() as data:
        current = data.get("subscriptions", {}).get(sid)
        if (not current or current.get("instance") != instance
                or current["cursor"] != cursor or current["queue"] != original_queue):
            return
        for key in ("cursor", "queue", "gaps", "more", "poll_after"):
            current[key] = sub[key]
        if sub.get("gap"):
            current["gap"] = True
        else:
            current.pop("gap", None)
        if loss:
            history_gap(data, current, loss)
        if not current["queue"] or current["queue"][0]["due"] > time.time():
            return polling_error
        # Commit a short lease and the immutable event ID before the POST.
        # A crash leaves the same delivery available for another attempt.
        item = current["queue"][0]
        if item["attempts"] >= MAX_ATTEMPTS:
            finish(data, current, "timeout")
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
        if not sub or sub.get("instance") != instance or not sub["queue"] or sub["queue"][0] != item:
            return
        if reason and sub["secret"] != current["secret"]:
            # Authorization failures for the old secret cannot revoke a
            # freshly verified callback. Keep the same event and retry cap.
            reason = "connection_failed"
        if reason in ("http_401", "http_403", "http_404", "http_410"):
            history_gap(data, sub, "callback_revoked")
            revoke(data, sid)
        else:
            finish(data, sub, reason)
    return reason or polling_error


def tick():
    with store() as data:
        now = time.time()
        subs = data.get("subscriptions", {})
        due = [sid for sid, sub in subs.items()
               if sub.get("poll_after", 0) <= now
               or sub["queue"] and sub["queue"][0]["due"] <= now]
        # Run gap observers last so a loss is deliverable on this same tick,
        # including when their subscription predated the monitored one.
        if due:
            due = [sid for sid in due if subs[sid].get("name") != GAP]
            due.extend(sid for sid, sub in subs.items() if sub.get("name") == GAP)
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
    except (notes.ReaderUnavailable, KeyError, TypeError, RecursionError):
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
