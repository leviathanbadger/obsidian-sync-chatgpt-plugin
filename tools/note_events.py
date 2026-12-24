"""Operator controls and MCP subscription lifecycle for the private Windows tunnel."""
import argparse
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import secrets
import sqlite3
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import planner
from event_store import iso, state
from event_webhook import callback, CallbackError, post, signing_key
from event_contracts import CATALOG, EDIT, ATTACHMENT, GAP, InvalidFilter, filters
from event_sources import baseline
from event_snapshots import SearchOverflow
from note_changes import ReaderUnavailable

DATABASE = Path(__file__).resolve().parents[1] / "target" / "tunnel-probe" / "note-events.sqlite"
LIMIT = 16
LIFETIME = 7 * 86400


@contextmanager
def store():
    with state(DATABASE) as data:
        now = time.time()
        subs = data.get("subscriptions", {})
        for sid, sub in list(subs.items()):
            if sub["expires"] <= now:
                del subs[sid]
            elif sub.get("rotation_until", 0) <= now:
                sub.pop("previous_secret", None)
                sub.pop("rotation_until", None)
        yield data


def enabled():
    if not DATABASE.is_file():
        return False
    with store() as data:
        return bool(data)


def attached():
    with store() as data:
        if data:
            data["attached"] = iso(time.time())
            data["discovered"] = False
            data.pop("tools_list", None)
            data.pop("file_probe", None)


def catalog():
    with store() as data:
        if data:
            data["discovered"] = True
            return [v for k, v in CATALOG.items() if k not in (EDIT, ATTACHMENT) or planner.feed_enabled()]
    return []


def subscribe(params, remove=False):
    name = params.get("name")
    args = filters(params.get("arguments"), name, remove=remove)
    delivery = params.get("delivery")
    if not isinstance(delivery, dict) or delivery.get("mode") != "webhook":
        raise ValueError
    url = delivery.get("url")
    callback(url)
    with store() as data:
        if not data:
            raise ValueError
        # One private tunnel principal. A fresh enable gets a new identity.
        identity = json.dumps([data["owner"], url, name, args], sort_keys=True)
        sid = "sub_" + hashlib.sha256(identity.encode()).hexdigest()
        subs = data["subscriptions"]
        if remove:
            subs.pop(sid, None)
            return {}
        if name == GAP and (source := subs.get(args.get("subscription_id"))):
            if (source["args"]["vault"] != args["vault"]
                    or source.get("name", "note.changed") not in args["source_events"]):
                raise InvalidFilter("subscription_id must match the chosen vault and source_events. "
                                    "History gap subscriptions cannot monitor each other.")
        previous = subs.get(sid)
        if not previous and len(subs) >= LIMIT:
            raise ValueError
        owner = data["owner"]
        expected = None if previous is None else (previous.get("instance"), previous.get("renewal", 0))
    secret = delivery.get("secret")
    signing_key(secret)
    ttl = params.get("ttlMs")
    if ttl is not None and (type(ttl) is not int or ttl < 1000):
        raise ValueError
    # Validate access and baseline on the source. Never trust a caller-provided
    # source cursor. A refresh must not skip edits or discard pending sends.
    lifetime = min(ttl // 1000, LIFETIME) if ttl else LIFETIME
    checkpoint = baseline(name, args, lifetime=lifetime)
    old = previous.get("secret") if previous else None
    verified = previous.get("verified", 0) if previous else 0
    if old != secret or verified + 300 <= time.time():
        post(dict(id=sid, url=url, secret=secret),
             {"type": "verification", "challenge": secrets.token_urlsafe(32)})
        verified = time.time()
    # Never hold the encrypted store's write lock during reader or webhook
    # I/O. Reload the queue so concurrent deliveries survive a renewal.
    with store() as data:
        if data.get("owner") != owner:
            raise ValueError
        subs = data["subscriptions"]
        sub = subs.get(sid)
        actual = None if sub is None else (sub.get("instance"), sub.get("renewal", 0))
        if actual != expected or (not sub and len(subs) >= LIMIT):
            raise InvalidFilter("Subscription changed during verification. Check subscriptions before retrying.")
        if sub is None:
            sub = dict(id=sid, instance=secrets.token_hex(16), name=name, url=url, args=args,
                       cursor=checkpoint, queue=[], gaps=0, delivered=0, failed=0, more=False)
        now = time.time()
        expires = now + lifetime
        if old and old != secret:
            sub.update(previous_secret=old, rotation_until=now + 300)
        sub.update(secret=secret, expires=expires, verified=verified, renewal=sub.get("renewal", 0) + 1)
        subs[sid] = sub
    return {"id": sid, "refreshBefore": iso(expires), "cursor": None, "truncated": False}


def rpc(method, params):
    try:
        return {"result": subscribe(params, method == "events/unsubscribe")}
    except CallbackError as error:
        return {"error": {"code": -32015, "message": "Callback verification failed",
                          "data": {"reason": str(error)}}}
    except InvalidFilter as error:
        return {"error": {"code": -32602, "message": str(error)}}
    except SearchOverflow:
        return {"error": {"code": -32602, "message": "Too many matches. Narrow the search by folder, tag or property."}}
    except ReaderUnavailable:
        return {"error": {"code": -32603, "message": "Check the vault and reader freshness."}}
    except ValueError:
        return {"error": {"code": -32602, "message": "Invalid vault event subscription or limit reached."}}


def report(data):
    if not data:
        print("Note events disabled.")
        return
    subs = list(data["subscriptions"].values())
    print("Note events enabled | discovered:", data.get("discovered", False),
          "| subscriptions:", len(subs), "| revoked:", data.get("revoked", 0))
    print("Pending:", sum(len(s["queue"]) for s in subs),
          "| delivered:", sum(s["delivered"] for s in subs),
          "| history gaps:", sum(s["gaps"] for s in subs),
          "| dropped:", sum(s["failed"] for s in subs))
    print("Relay started:", data.get("attached", "never"))
    print("Worker:", data.get("status", "idle") if subs else "idle", "| last check:", data.get("checked", "none"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["enable", "status", "disable"])
    action = parser.parse_args().action
    DATABASE.parent.mkdir(parents=True, exist_ok=True)
    try:
        with store() as data:
            if action == "enable" and not data:
                data.update(owner=secrets.token_hex(16), subscriptions={})
            elif action == "disable":
                data.clear()
            report(data)
    except (sqlite3.Error, OSError, ValueError):
        sys.exit("Cannot access note event state. Use the tunnel worker's Windows account.")


if __name__ == "__main__":
    main()
