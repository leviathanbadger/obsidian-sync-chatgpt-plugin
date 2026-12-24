"""Bounded quiet windows, immutable retries and metadata-only webhook summaries."""
from collections import Counter
import json
import secrets

COUNTS = ("bytes", "lines", "headings", "tasks", "links", "tags", "images", "videos")
MAX_BATCH = 20
MAX_BYTES = 32 * 1024


def action(row):
    if "attachment_id" in row:
        return "staged image " + row["status"].replace("_", " ")
    if "proposal_id" in row:
        return "edit " + row["status"].replace("_", " ")
    if "health_changes" in row:
        return ", ".join(label.replace("_", " ") for label in row["health_changes"]) + f" ({row['state']})"
    if "previous_state" in row:
        return f"Sync {row['previous_state']} to {row['state']}, ready {row['previous_ready']} to {row['ready']}"
    if "provider" in row:
        return f"{row['provider']} {row['kind']} ({row['reason']})"
    if "stage" in row:
        return f"{row['media_kind']} {row['stage']} {row['status']}"
    if "source_event" in row:
        return f"{row['source_event']} history gap ({row['reason']})"
    if "marker" in row:
        return "task " + row["kind"]
    if "property" in row:
        return "property " + row["kind"]
    if "origin" in row:
        return f"{row['kind']} search ({row['origin']})"
    if "comment_id" in row:
        return "comment " + row["kind"]
    return ("daily note " if "date" in row else "note ") + row["kind"]


def describe_delta(rows):
    totals = {key: sum(row.get("delta", {}).get(key, 0) for row in rows) for key in COUNTS}
    details = ", ".join(f"{key} {value:+d}" for key, value in totals.items() if value)
    return f" (net {details})" if details else ""


def payload(rows, aggregate):
    # Keep first-item fields for compatibility. Aggregates carry every item in order.
    counts = Counter(action(r) for r in rows)
    paths = {r.get("path") or r.get("new_path") or r.get("old_path") for r in rows}
    paths.discard(None)
    summary = ", ".join(f"{n} × {label}" if n > 1 else label for label, n in counts.items())
    if len(paths) > 1:
        summary += f" across {len(paths)} paths"
    summary += describe_delta(rows)
    result = dict(rows[0], summary=summary, change_count=len(rows),
                  last_observed_at=rows[-1]["observed_at"])
    if aggregate:
        result["changes"] = rows
    return result


def enqueue(sub, name, observations, now, *, edit_quiet=10):
    queue = sub["queue"]
    args = sub["args"]
    aggregate = args.get("aggregate", False)
    limit = args.get("max_batch_size", MAX_BATCH)
    for row in observations:
        edit = name in ("note.changed", "daily_note.changed") and row["kind"] == "modified"
        quiet = args.get("debounce_seconds", edit_quiet if edit or aggregate else 0)
        tail = queue[-1] if queue else None
        if tail and not sub.get("gap") and not tail["attempts"]:
            last = tail["event"]["data"]
            # Zero means collect the current poll only. Never extend an expired window.
            open_window = tail["due"] > now or (quiet == 0 and tail["first"] == now)
            deadline = min(now + quiet, tail["first"] + max(60, quiet * 2))
            if aggregate and open_window and len(last["changes"]) < limit:
                combined = payload([*last["changes"], row], True)
                if len(json.dumps(combined, separators=(",", ":"))) <= MAX_BYTES:
                    if last.get("history_gap"):
                        combined["history_gap"] = True
                    tail["event"].update(data=combined, timestamp=row["observed_at"])
                    tail["due"] = now if combined["change_count"] == limit else deadline
                    continue
                tail["due"] = now
            elif (not aggregate and edit and quiet and open_window
                  and last["kind"] == "modified" and last["path"] == row["path"]
                  and last.get("date") == row.get("date") and last.get("days_ahead") == row.get("days_ahead")
                  and last["revision"] == row["previous_revision"]):
                count = last.get("change_count", 1) + 1
                if "delta" in last and "delta" in row:
                    last["delta"] = {k: last["delta"].get(k, 0) + row["delta"].get(k, 0) for k in COUNTS}
                else:
                    last.pop("delta", None)
                last.update(revision=row["revision"], observed_at=row["observed_at"],
                            last_observed_at=row["observed_at"], change_count=count,
                            summary=f"{count} consecutive edits to one note" + describe_delta([last]))
                tail["event"]["timestamp"] = row["observed_at"]
                tail["due"] = deadline
                continue
            elif not aggregate and "debounce_seconds" in args and open_window:
                # Preserve all distinct changes, releasing them together after quiet.
                for pending in reversed(queue):
                    if pending["attempts"] or pending["due"] <= now:
                        break
                    pending["due"] = min(now + quiet, pending["first"] + max(60, quiet * 2))
        data = payload([row], aggregate)
        if sub.pop("gap", False):
            data["history_gap"] = True
        event = {"eventId": "evt_" + secrets.token_hex(16), "name": name,
                 "timestamp": row["observed_at"], "data": data, "cursor": None}
        queue.append(dict(event=event, attempts=0, first=now, due=now + quiet))
