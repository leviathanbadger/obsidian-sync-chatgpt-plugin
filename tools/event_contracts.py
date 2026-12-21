"""Discovery and canonical subscription arguments for the private vault relay."""
import note_changes as notes

COMMENT = "comment.changed"
SYNC = "sync.status_changed"
IMAGE = "image.processing_changed"
VIDEO = "video.processing_changed"
COMMENT_KINDS = ["created", "updated", "pending_rename", "renamed", "orphaned", "reattached", "deleted"]
STATES = ["synced", "syncing", "paused", "offline", "error", "unknown", "stale", "unconfigured"]
IMAGE_STATUSES = ["ready", "failed", "failed_permanently"]
VIDEO_STATUSES = IMAGE_STATUSES + ["retrying", "deferred", "skipped"]
TEXT = {"type": "string"}
FLAG = {"type": "boolean"}
ID = {"type": "string", "minLength": 1, "maxLength": 128}
INDEX = {"type": "integer", "minimum": 0, "description": "Zero-based within this media kind and owner."}
LOCATION = {key: notes.EVENT["inputSchema"]["properties"][key] for key in ("path", "folder")}


def choices(values):
    return {"type": "string", "enum": values}


def selection(values):
    return {"type": "array", "items": choices(values), "minItems": 1,
            "maxItems": len(values), "uniqueItems": True, "description": "Omit for all."}


def contract(name, description, filters, required, optional=None):
    common = notes.EVENT["payloadSchema"]["properties"]
    return {
        "name": name, "description": description, "delivery": ["webhook"],
        "inputSchema": {
            "type": "object", "additionalProperties": False, "required": ["vault"],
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


EVENTS = (
    notes.EVENT, notes.TODAY_EVENT,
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
)
CATALOG = {event["name"]: event for event in EVENTS}


def filters(args, name):
    if not isinstance(name, str) or name not in CATALOG:
        raise ValueError("Unknown event")
    fields = CATALOG[name]["inputSchema"]["properties"]
    if (not isinstance(args, dict) or set(args) - fields.keys()
            or not isinstance(args.get("vault"), str) or not args["vault"].strip()
            or len(args["vault"].encode()) > 512 or ("folder" in args and "path" in args)):
        raise ValueError("Invalid filter")
    result = dict(args)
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
