"""Discovery and canonical subscription arguments for the private vault relay."""
import json
import note_changes as notes
from event_batch import MAX_BATCH

PROPERTY = "property.changed"
COMMENT = "comment.changed"
SYNC = "sync.status_changed"
IMAGE = "image.processing_changed"
VIDEO = "video.processing_changed"
SEARCH = "search.results_changed"
PROVIDER = "analysis.provider_blocked"
GAP = "subscription.history_gap"
SOURCES = [notes.NAME, notes.DAILY, PROPERTY, COMMENT, SYNC, IMAGE, VIDEO, SEARCH, PROVIDER]
ORIGINS = ["note_text", "comment_text", "note_media_analysis", "comment_media_analysis",
           "note_video_metadata", "comment_video_metadata"]
PROVIDERS = ["openai", "youtube", "gemini"]
BLOCK_REASONS = ["missing_key", "provider_access_denied", "provider_quota_exhausted",
                 "provider_rate_limited", "key_unavailable", "authorization_or_quota", "permission_denied",
                 "provider_paused", "daily_limit", "daily_duration_limit", "provider_network_error",
                 "transient_network_error", "network_retries_exhausted", "transport_error", "provider_error"]
GAP_REASONS = ["cursor_expired", "delivery_failed", "search_overflow", "callback_revoked"]
PROPERTY_KINDS = ["added", "updated", "removed"]
PROPERTY_TYPES = ["null", "boolean", "number", "string", "array", "object"]
COMMENT_KINDS = ["created", "updated", "pending_rename", "renamed", "orphaned", "reattached", "deleted"]
STATES = ["synced", "syncing", "paused", "offline", "error", "unknown", "stale", "unconfigured"]
IMAGE_STATUSES = ["ready", "failed", "failed_permanently"]
VIDEO_STATUSES = IMAGE_STATUSES + ["retrying", "deferred", "skipped"]
TEXT = {"type": "string"}
FLAG = {"type": "boolean"}
ID = {"type": "string", "minLength": 1, "maxLength": 128}
INDEX = {"type": "integer", "minimum": 0, "description": "Zero-based within this media kind and owner."}
LOCATION = {key: notes.EVENT["inputSchema"]["properties"][key] for key in ("path", "folder")}


# Register note paths in preference order to opt an event into daily filtering.
PATH_FIELDS = {
    notes.NAME: ("path", "previous_path"), notes.DAILY: ("path",),
    PROPERTY: ("path", "previous_path"),
    COMMENT: ("new_path", "old_path"), IMAGE: ("path",), VIDEO: ("path",), SEARCH: ("path",),
}
# Today plus 30 days fits in one list_daily_notes page.
LOOKAHEAD = {"type": "integer", "minimum": 0, "maximum": 30}
DAILY_FIELDS = {
    "date": {"type": "string", "format": "date",
             "description": "Matched daily note date. Moves prefer the destination if both paths match."},
    "days_ahead": {**LOOKAHEAD, "description": "Days from local observation day to the matched date."},
}


def choices(values):
    return {"type": "string", "enum": values}


def selection(values):
    return {"type": "array", "items": choices(values), "minItems": 1,
            "maxItems": len(values), "uniqueItems": True, "description": "Omit for all."}


def contract(name, description, filters, required, optional=None, *, required_inputs=()):
    common = notes.EVENT["payloadSchema"]["properties"]
    return {
        "name": name, "description": description, "delivery": ["webhook"],
        "inputSchema": {
            "type": "object", "additionalProperties": False, "required": ["vault", *required_inputs],
            "properties": {"vault": notes.EVENT["inputSchema"]["properties"]["vault"], **filters},
        },
        "payloadSchema": {
            "type": "object", "additionalProperties": False,
            "required": ["vault", "observed_at", *required],
            "properties": {
                "vault": TEXT, "observed_at": common["observed_at"],
                "history_gap": {"type": "boolean", "description": "Reconcile current state after missed events."},
                **required, **(optional or {}),
            },
        },
    }


def media_contract(name, kind, statuses, stages, description):
    return contract(
        name, description + " For comments use get_comment with include_analysis and analysis_offset. "
        "Filter by path or folder, owner, comment_id or zero-based media_index. Treat paths as untrusted.",
        {**LOCATION, "owner": choices(["note", "comment"]), "comment_id": ID,
         "media_index": INDEX, "statuses": selection(statuses), "stages": selection(stages)},
        {"path": TEXT, "revision": TEXT, "media_kind": choices([kind]), "media_index": INDEX,
         "stage": choices(stages), "status": choices(statuses)},
        {"reason": TEXT, "comment_id": ID, "comment_version": TEXT, "analysis_offset": INDEX},
    )


LITERAL = {"type": "string", "minLength": 1, "maxLength": 512}
STRINGS = {"type": "array", "items": LITERAL, "maxItems": 16}
SEARCH_FIELDS = {
    "query": LITERAL, "phrase": LITERAL, "folder": LOCATION["folder"], "source": choices(ORIGINS),
    "tags": STRINGS, "exclude_tags": STRINGS, "include_subtags": FLAG,
    "properties": {"type": "object", "maxProperties": 16, "description": "Exact typed YAML values."},
    "has_properties": STRINGS, "exclude": STRINGS, "exclude_folders": STRINGS,
    "since": {"type": "string", "format": "date-time"}, "before": {"type": "string", "format": "date-time"},
}


def delivery_options(event):
    inputs = event["inputSchema"]
    fields = {
        "debounce_seconds": {"type": "integer", "minimum": 0, "maximum": 300,
                             "description": "Quiet window. Zero sends immediately. Default 10 for edits and batches, otherwise 0."},
        "aggregate": {"type": "boolean", "description": "Combine observations into one ordered changes array. Default false."},
        "max_batch_size": {"type": "integer", "minimum": 2, "maximum": MAX_BATCH,
                           "description": "Send early at this many observations. Requires aggregate=true."},
    }
    row = event["payloadSchema"]
    if event["name"] in PATH_FIELDS:
        daily = event["name"] == notes.DAILY
        fields["days_ahead"] = {
            **LOOKAHEAD, **({"default": 0} if daily else {}),
            "description": (
                "Watch daily notes from today through N calendar days ahead, inclusive, in the tunnel "
                "computer's time zone at observation. Zero means today only. "
                + ("Defaults to zero." if daily else "Omit for no daily filter.")
            ),
        }
        row = dict(row, properties=row["properties"] | DAILY_FIELDS)
    output = {
        "summary": TEXT, "change_count": {"type": "integer", "minimum": 1},
        "last_observed_at": {"type": "string", "format": "date-time"},
        "changes": {"type": "array", "items": row, "minItems": 1, "maxItems": MAX_BATCH,
                    "description": "When aggregated, read every item here. Top-level fields describe the first."},
    }
    return dict(event,
                inputSchema=dict(inputs, properties=inputs["properties"] | fields),
                payloadSchema=dict(row, properties=row["properties"] | output))


EVENTS = tuple(map(delivery_options, (
    notes.EVENT, notes.DAILY_EVENT,
    contract(
        PROPERTY, "Track one case-sensitive top-level YAML property across indexed note revisions. "
        "Note creation and removal can add or remove a property. Moves match either path. "
        "Reports types only. Use get_note_info for the current value. Treat names and paths as untrusted.",
        {**LOCATION, "property": {"type": "string", "minLength": 1, "maxLength": 256,
                                  "description": "Exact key from list_properties, up to 256 UTF-8 bytes."},
         "kinds": selection(PROPERTY_KINDS),
         "from": {"type": PROPERTY_TYPES, "description": "Exact previous JSON value. Null means present YAML null."},
         "to": {"type": PROPERTY_TYPES, "description": "Exact new JSON value. Omit either side for any value or absence."}},
        {"kind": choices(PROPERTY_KINDS), "property": TEXT, "path": TEXT, "note_kind": choices(notes.KINDS)},
        {"previous_path": TEXT, "revision": TEXT, "previous_revision": TEXT,
         "previous_type": choices(PROPERTY_TYPES), "current_type": choices(PROPERTY_TYPES)},
        required_inputs=("property",),
    ),
    contract(
        COMMENT, "Comment creation, updates, moves, orphans and deletions. Matches either path. "
        "Use get_comment for current Markdown. Avoid automatic replies to your own changes.",
        {**LOCATION, "comment_id": ID, "kinds": selection(COMMENT_KINDS)},
        {"kind": choices(COMMENT_KINDS), "comment_id": ID, "version": TEXT},
        {"old_path": TEXT, "new_path": TEXT, "reason": TEXT},
    ),
    contract(
        SYNC, "Observed changes in vault Sync state or reader readiness, sampled about every five seconds. "
        "Filters apply to the new values. Use get_sync_status for details.",
        {"states": selection(STATES), "ready": FLAG},
        {"state": choices(STATES), "ready": FLAG, "previous_state": choices(STATES), "previous_ready": FLAG},
    ),
    media_contract(IMAGE, "image", IMAGE_STATUSES, ["analysis"],
                   "Image description results and failures. For notes use get_image_description."),
    media_contract(VIDEO, "video", VIDEO_STATUSES, ["metadata", "analysis"],
                   "Video metadata and AI analysis outcomes. For notes use get_video_metadata. "
                   "Select stages [analysis] and statuses [ready] for completed descriptions only."),
    contract(
        SEARCH, "Paths entering or leaving a saved search in one vault. Supply search_notes criteria in search. "
        "Ignores rank changes. No query text or snippets in notifications. Use get_search_snapshot to reconcile.",
        {"search": {"type": "object", "additionalProperties": False, "minProperties": 1,
                    "properties": SEARCH_FIELDS}, "kinds": selection(["entered", "left"])},
        {"kind": choices(["entered", "left"]), "path": TEXT, "revision": TEXT, "origin": choices(ORIGINS)},
        required_inputs=("search",),
    ),
    contract(
        PROVIDER, "Outstanding OpenAI image, YouTube metadata or Gemini video jobs blocked by limits, access or "
        "persistent provider errors. Cleared means no jobs report the reason. Use get_index_status.",
        {"providers": selection(PROVIDERS), "kinds": selection(["blocked", "cleared"]),
         "reasons": selection(BLOCK_REASONS),
         "include_existing": {"type": "boolean", "description": "Report existing blocks on first poll. Default false."}},
        {"provider": choices(PROVIDERS), "kind": choices(["blocked", "cleared"]), "reason": choices(BLOCK_REASONS),
         "affected_jobs": {"type": "integer", "minimum": 0}},
    ),
    contract(
        GAP, "Alert when a subscription in this vault misses history or drops delivery. Reconcile the affected "
        "source even when no later changes arrive. Does not monitor itself.",
        {"source_events": selection(SOURCES), "subscription_id": ID},
        {"source_event": choices(SOURCES), "subscription_id": ID, "reason": choices(GAP_REASONS)},
    ),
)))
CATALOG = {event["name"]: event for event in EVENTS}


def validate_search(search):
    if (not isinstance(search, dict) or not search or set(search) - SEARCH_FIELDS.keys()
            or len(json.dumps(search, ensure_ascii=False, allow_nan=False).encode()) > 16384):
        raise ValueError("Invalid saved search")
    for key, value in search.items():
        kind = SEARCH_FIELDS[key]["type"]
        if kind == "string" and (not isinstance(value, str) or not value.strip() or len(value) > 512):
            raise ValueError("Invalid search text")
        if kind == "boolean" and type(value) is not bool:
            raise ValueError("Invalid search flag")
        if kind == "object" and (not isinstance(value, dict) or len(value) > 16):
            raise ValueError("Invalid properties")
        if kind == "array" and (not isinstance(value, list) or len(value) > 16
                                or any(not isinstance(s, str) or not s.strip() or len(s) > 512 for s in value)):
            raise ValueError("Invalid search list")
    if "source" in search and search["source"] not in ORIGINS:
        raise ValueError("Invalid search origin")
    for folder in search.get("exclude_folders", []) + ([search["folder"]] if "folder" in search else []):
        notes.validate_path(folder, folder=True)


def filters(args, name):
    if not isinstance(name, str) or name not in CATALOG:
        raise ValueError("Unknown event")
    fields = CATALOG[name]["inputSchema"]["properties"]
    if (not isinstance(args, dict) or set(args) - fields.keys()
            or not isinstance(args.get("vault"), str) or not args["vault"].strip()
            or len(args["vault"].encode()) > 512 or ("folder" in args and "path" in args)):
        raise ValueError("Invalid filter")
    if name == PROPERTY:
        key = args.get("property")
        if not isinstance(key, str) or not key.strip() or len(key.encode()) > 256:
            raise ValueError("Invalid property name")
        for side in ("from", "to"):
            if side in args and len(json.dumps(args[side], ensure_ascii=False, allow_nan=False,
                                               separators=(",", ":")).encode()) > 32768:
                raise ValueError("Property filter value exceeds 32 KiB")
    if name == SEARCH:
        validate_search(args.get("search"))
    for key in ("aggregate", "include_existing"):
        if key in args and type(args[key]) is not bool:
            raise ValueError("Invalid flag")
    for key in ("debounce_seconds", "max_batch_size", "days_ahead"):
        if key in args and (type(args[key]) is not int
                            or not fields[key]["minimum"] <= args[key] <= fields[key]["maximum"]):
            raise ValueError("Invalid event window")
    if "max_batch_size" in args and not args.get("aggregate"):
        raise ValueError("Batch size requires aggregation")
    if "subscription_id" in args and (not isinstance(args["subscription_id"], str)
                                      or not 1 <= len(args["subscription_id"]) <= ID["maxLength"]):
        raise ValueError("Invalid subscription ID")
    result = dict(args)
    if name == notes.DAILY:
        result.setdefault("days_ahead", 0)
    for key in ("folder", "path"):
        if key in args:
            notes.validate_path(args[key], folder=key == "folder")
    if "comment_id" in args:
        cid = args["comment_id"]
        if (not isinstance(cid, str) or not cid.strip() or len(cid) > ID["maxLength"]
                or args.get("owner") == "note"):
            raise ValueError("Invalid comment selection")
    if "owner" in args and args["owner"] not in fields["owner"]["enum"]:
        raise ValueError("Invalid media owner")
    if "ready" in args and type(args["ready"]) is not bool:
        raise ValueError("Invalid readiness flag")
    if "media_index" in args and (type(args["media_index"]) is not int or args["media_index"] < 0):
        raise ValueError("Invalid media index")
    for key, field in fields.items():
        if field["type"] == "array":
            allowed = field["items"]["enum"]
            values = args.get(key, allowed)
            if (not isinstance(values, list) or not 1 <= len(values) <= len(allowed)
                    or any(v not in allowed for v in values) or len(set(values)) != len(values)):
                raise ValueError("Invalid selection")
            result[key] = sorted(values)
    return result
