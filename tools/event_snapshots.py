"""Membership and provider transitions observed from bounded reader snapshots."""
import time

from event_contracts import ORIGINS, PROVIDER, SEARCH
from event_paths import filter_paths
from event_store import iso
import note_changes as notes

# A single failed network attempt shouldn't wake a Dot.
TRANSIENT = {"provider_network_error", "transient_network_error", "transport_error", "provider_error"}
GRACE_SECONDS = 60


def membership(args, token=None):
    page = notes.read("get_search_snapshot", vault=args["vault"], search=args["search"],
                      **({"if_snapshot": token} if token else {}))
    if (not isinstance(page.get("snapshot"), str) or not page["snapshot"]
            or type(page.get("unchanged")) is not bool or type(page.get("overflow")) is not bool
            or not isinstance(page.get("matches"), list) or len(page["matches"]) > 1024):
        raise notes.ReaderUnavailable
    if page["unchanged"]:
        if token != page["snapshot"] or page["matches"] or page["overflow"]:
            raise notes.ReaderUnavailable
        return None
    members = {}
    for hit in page["matches"]:
        path = hit.get("path")
        if (not isinstance(path, str) or not path or path in members
                or hit.get("origin") not in ORIGINS or not isinstance(hit.get("revision"), str)):
            raise notes.ReaderUnavailable
        members[path] = [hit["revision"], hit["origin"]]
    return dict(snapshot=page["snapshot"], members=members, overflow=page["overflow"])


class SearchOverflow(ValueError):
    pass


def search_baseline(args):
    snapshot = membership(args)
    if snapshot["overflow"]:
        raise SearchOverflow
    return snapshot


def search_changes(sub):
    args, old = sub["args"], sub["cursor"]
    now = time.time()
    if old.get("waiting"):
        # Drain the frozen difference in order before observing another generation.
        current = dict(old)
        changes = current.pop("waiting")
    else:
        current = membership(args, old["snapshot"])
        if current is None:
            return
        if current["overflow"]:
            sub["cursor"] = current
            if not old["overflow"]:
                return "search_overflow"
            return
        if old["overflow"]:
            # Rebaseline silently. The last complete set may be arbitrarily old.
            sub["cursor"] = current
            return
        before, after = old["members"], current["members"]
        changes = []
        for kind, source, other in (("left", before, after), ("entered", after, before)):
            if kind in args["kinds"]:
                for path in sorted(source.keys() - other.keys()):
                    revision, origin = source[path]
                    changes.append(dict(vault=args["vault"], kind=kind, path=path,
                                        revision=revision, origin=origin, observed_at=iso(now)))
        # Keep full membership across midnight. Only actual transitions are
        # filtered, before freezing any backlog for delivery on later polls.
        changes = list(filter_paths(SEARCH, args, changes))
    notes.enqueue(sub, SEARCH, changes[:notes.PAGE], now)
    sub["more"] = len(changes) > notes.PAGE
    if sub["more"]:
        current["waiting"] = changes[notes.PAGE:]
    sub["cursor"] = current


def affected(args, previous=None):
    result = notes.read("get_index_status", vault=args["vault"])
    blocks = result.get("provider_blocks")
    if result.get("vault") != args["vault"] or result.get("stale") is not False or not isinstance(blocks, dict):
        raise notes.ReaderUnavailable
    counts = {}
    for provider in args["providers"]:
        if not isinstance(blocks.get(provider), dict):
            raise notes.ReaderUnavailable
        for reason, count in blocks[provider].items():
            if reason not in args["reasons"]:
                continue
            if type(count) is not int or count < 1:
                raise notes.ReaderUnavailable
            counts[provider + "/" + reason] = count
    if not args.get("health_only"):
        return counts

    # Keep the opening reason as the incident key until every matching
    # error clears. A non-transient error may end a pending grace period.
    incidents = {}
    for provider in args["providers"]:
        prefix = provider + "/"
        keys = [k for k in counts if k.startswith(prefix)]
        if not keys:
            continue
        key = min(keys, key=lambda k: (k.split("/")[1] in TRANSIENT, k))
        for prior, entry in (previous or {}).items():
            if prior.startswith(prefix) and (entry["reported"] or key.split("/")[1] in TRANSIENT):
                key = prior
                break
        incidents[key] = sum(counts[k] for k in keys)
    return incidents


def provider_baseline(args):
    counts = affected(args)
    if args.get("include_existing"):
        return {}
    return {key: {"reported": True, "since": time.time()} for key in counts}


def provider_changes(sub):
    args, old = sub["args"], sub["cursor"]
    counts = affected(args, old)
    current, changes = {}, []
    now = time.time()
    for key in sorted(old.keys() | counts.keys()):
        provider, reason = key.split("/")
        previous = old.get(key, {"reported": False, "since": now})
        if key in counts:
            current[key] = previous
            if previous["reported"] or reason in TRANSIENT and now - previous["since"] < GRACE_SECONDS:
                continue
            current[key] = dict(previous, reported=True)
            kind = "blocked"
        elif previous["reported"]:
            kind = "cleared"
        else:
            continue
        if kind in args["kinds"]:
            changes.append(dict(vault=args["vault"], kind=kind, provider=provider,
                                reason=reason, affected_jobs=counts.get(key, 0), observed_at=iso(now)))
    notes.enqueue(sub, PROVIDER, changes, now)
    sub["cursor"] = current
