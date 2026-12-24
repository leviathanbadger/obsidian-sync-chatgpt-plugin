"""Discovery and canonical subscription arguments for the private vault relay."""
from datetime import datetime
import json
import re
import unicodedata
import note_changes as notes
from event_batch import MAX_BATCH

ATTACHMENT = "attachment.status_changed"
ATTACHMENT_PATTERN = r"^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$"
ATTACHMENT_STATUSES = ["reviewing", "ready", "needs_review", "extended", "expiring", "expired", "discarded"]
EDIT = "edit.status_changed"
ATTENTION = ["awaiting_approval", "conflicted", "recovery_required", "uncertain", "original_intact"]
EDIT_DEFAULT = ATTENTION + ["verified", "denied", "cancelled", "expired", "reconciled", "unchanged",
                            "superseded", "saved_locally"]
EDIT_STATUSES = EDIT_DEFAULT + ["preview", "approved", "rebased", "saving", "publishing", "published"]
REFERENCE_PATTERN = r"^[A-Za-z0-9._-]{1,80}$"
PROPOSAL_PATTERN = r"^[a-f0-9]{64}[.][a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$"
TASK = "task.changed"
PROPERTY = "property.changed"
COMMENT = "comment.changed"
SYNC = "sync.status_changed"
IMAGE = "image.processing_changed"
VIDEO = "video.processing_changed"
SEARCH = "search.results_changed"
PROVIDER = "analysis.provider_blocked"
GAP = "subscription.history_gap"
SOURCES = [notes.NAME, notes.DAILY, PROPERTY, TASK, COMMENT, SYNC, IMAGE, VIDEO, SEARCH, PROVIDER, EDIT, ATTACHMENT]
ORIGINS = ["note_text", "comment_text", "note_media_analysis", "comment_media_analysis",
           "note_video_metadata", "comment_video_metadata"]
# Keep each set aligned with the outcomes emitted by the reader's queues.
PROVIDER_REASONS = {
    "openai": {"missing_key", "provider_access_denied", "provider_rate_limited", "provider_quota_exhausted",
               "provider_network_error", "provider_error"},
    "youtube": {"provider_paused", "authorization_or_quota", "key_unavailable", "transport_error", "provider_error"},
    "gemini": {"provider_paused", "authorization_or_quota", "key_unavailable", "daily_limit",
               "daily_duration_limit", "network_retries_exhausted", "transient_network_error",
               "transport_error", "provider_error", "permission_denied"},
}
PROVIDERS = list(PROVIDER_REASONS)
BLOCK_REASONS = sorted(set().union(*PROVIDER_REASONS.values()))
BUDGET_REASONS = {"daily_limit", "daily_duration_limit"}
MEDIA_FAILURES = {"failed", "failed_permanently"}
SYNC_HEALTH_CHANGES = ["readiness_lost", "readiness_restored", "sync_failed", "sync_recovered"]
GAP_REASONS = ["cursor_expired", "delivery_failed", "search_overflow", "callback_revoked"]
TASK_KINDS = ["added", "updated", "completed", "reopened", "moved", "removed"]
TASK_STATUSES = ["open", "completed", "custom"]
PROPERTY_KINDS = ["added", "updated", "removed"]
PROPERTY_TYPES = ["null", "boolean", "number", "string", "array", "object"]
COMMENT_KINDS = ["created", "updated", "pending_rename", "renamed", "orphaned", "reattached", "deleted"]
STATES = ["synced", "syncing", "paused", "offline", "error", "unknown", "stale", "unconfigured"]
IMAGE_STATUSES = ["ready", "failed", "failed_permanently"]
VIDEO_OUTCOMES = {
    "metadata": {"ready", "failed", "skipped"},
    "analysis": {"ready", "failed_permanently", "retrying", "deferred", "skipped"},
}
VIDEO_STATUSES = sorted(set().union(*VIDEO_OUTCOMES.values()))
TEXT = {"type": "string"}
FLAG = {"type": "boolean"}
ID = {"type": "string", "minLength": 1, "maxLength": 128}
INDEX = {"type": "integer", "minimum": 0, "description": "Zero-based within this media kind and owner."}
LOCATION = {key: notes.EVENT["inputSchema"]["properties"][key] for key in ("path", "folder")}


# Register note paths in preference order to opt an event into daily filtering.
PATH_FIELDS = {
    notes.NAME: ("path", "previous_path"), notes.DAILY: ("path",),
    EDIT: ("path",), PROPERTY: ("path", "previous_path"), TASK: ("path", "previous_path"),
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


def health_only(description):
    return {**FLAG, "default": False, "description": description}


def media_contract(name, kind, statuses, stages, description):
    return contract(
        name, description + " For comments use get_comment with include_analysis and analysis_offset. "
        "Filter by path or folder, owner, comment_id or zero-based media_index. Treat paths as untrusted.",
        {**LOCATION, "owner": choices(["note", "comment"]), "comment_id": ID,
         "media_index": INDEX, "statuses": selection(statuses), "stages": selection(stages),
         "health_only": health_only("Only failed or failed_permanently results per item. "
                                    "Use analysis.provider_blocked for one alert per affected provider.")},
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
                + ("Defaults to zero." if daily else "Omit for no daily filter. Location filters must overlap the vault's daily paths during the subscription.")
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


LINE = {"type": "integer", "minimum": 1}
DEPTH = {"type": "integer", "minimum": 0, "description": "Checkbox nesting depth. Zero selects roots."}
MARKER = {"type": "string", "minLength": 1, "maxLength": 1, "description": "Exact checkbox character, including a space for open."}


EVENTS = tuple(map(delivery_options, (
    notes.EVENT, notes.DAILY_EVENT,
    contract(
        ATTACHMENT, "Watch staged image review and retention. Subscribe before stage_attachment with a "
        "client_reference for fast results. Expiring means at most one hour remains. Check get_staged_attachment "
        "for current state. Labels are untrusted. No vault paths, download URLs, bytes or captions.",
        {"attachment_id": {**TEXT, "pattern": ATTACHMENT_PATTERN},
         "client_reference": {**TEXT, "pattern": REFERENCE_PATTERN},
         "statuses": selection(ATTACHMENT_STATUSES)},
        {"attachment_id": TEXT, "status": choices(ATTACHMENT_STATUSES), "expires_at_unix": {"type": "integer"}},
        {"client_reference": TEXT},
    ),
    contract(
        EDIT, "Watch writer proposal decisions, conflicts and publication outcomes. Subscribe before preview_edits "
        "with a client_reference to follow a workflow. References are untrusted, never proof of identity. "
        "Use get_edit_status for current state. Never replay an uncertain publication.",
        {**LOCATION,
         "proposal_id": {**TEXT, "pattern": PROPOSAL_PATTERN, "description": "Exact full proposal ID."},
         "client_reference": {**TEXT, "pattern": REFERENCE_PATTERN,
                              "description": "Exact case-sensitive, self-reported preview label."},
         "statuses": {**selection(EDIT_STATUSES), "default": EDIT_DEFAULT,
                      "description": "Defaults to review, conflicts and outcomes. Opt into intermediate progress explicitly."},
         "attention_only": {**FLAG, "description": "Only " + ", ".join(ATTENTION) + ". Omit statuses."}},
        {"path": TEXT, "proposal_id": TEXT, "status": choices(EDIT_STATUSES),
         "preview_version": {"type": "integer"}, "rebased": FLAG,
         "operations": {"type": "object", "additionalProperties": {"type": "integer", "minimum": 1},
                        "description": "Effective operation counts, not proof of a save."}},
        {"client_reference": TEXT, "previous_status": choices(EDIT_STATUSES),
         "paths": {"type": "array", "items": TEXT, "minItems": 2, "maxItems": 8,
                   "description": "All destinations of one multi-note proposal. path is the first matching destination."}},
    ),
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
        TASK, "Checkbox changes in indexed Markdown, including nested tasks. Matches either heading or note path on moves. "
        "Status, marker and depth select the resulting task or the former task for removal. No task text. "
        "Sibling reordering alone is silent. Renaming and reordering together can appear as removed and added. "
        "Cross-note moves also count as removal and addition. Reconcile with list_tasks.",
        {**LOCATION, "kinds": selection(TASK_KINDS), "status": choices(TASK_STATUSES), "marker": MARKER,
         "depth": DEPTH, "heading_path": {"type": "array", "items": LITERAL, "minItems": 1, "maxItems": 6,
             "description": "One exact title anywhere or a case-sensitive root-to-section path from get_outline."},
         "include_subheadings": {**FLAG, "description": "Default true. Requires heading_path."}},
        {"kind": choices(TASK_KINDS), "path": TEXT, "line": LINE, "end_line": LINE, "depth": DEPTH,
         "marker": MARKER, "status": choices(TASK_STATUSES)},
        {"previous_path": TEXT, "revision": TEXT, "previous_revision": TEXT, "heading_line": LINE,
         "parent_line": LINE, "previous_line": LINE, "previous_heading_line": LINE, "previous_depth": DEPTH,
         "previous_parent_line": LINE, "previous_marker": MARKER, "previous_status": choices(TASK_STATUSES)},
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
        "Use health_only=true for monitoring without routine synced/syncing cycles. "
        "Filters apply to the new values. Use get_sync_status for details.",
        {"states": selection(STATES), "ready": FLAG,
         "health_only": health_only("Only readiness changes, Sync failures and recovery. "
                                    "A retry is not recovery until synced.")},
        {"state": choices(STATES), "ready": FLAG, "previous_state": choices(STATES), "previous_ready": FLAG},
        {"health_changes": {"type": "array", "items": choices(SYNC_HEALTH_CHANGES), "uniqueItems": True,
                            "minItems": 1, "maxItems": 2, "description": "Transitions for health_only subscriptions."}},
    ),
    media_contract(IMAGE, "image", IMAGE_STATUSES, ["analysis"],
                   "Image description results and failures. For notes use get_image_description."),
    media_contract(VIDEO, "video", VIDEO_STATUSES, list(VIDEO_OUTCOMES),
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
         "health_only": health_only("One blocked/cleared pair per provider across matching errors. "
                                    "Excludes configured daily budgets. Reason identifies the opening error."),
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


class InvalidFilter(ValueError):
    """Only fixed, user-facing messages may be returned by the relay."""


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


def normalized_tag(tag):
    # Mirror the reader's leading # removal, decomposition and lowercase comparison.
    return "".join(c.lower() for c in unicodedata.normalize("NFD", tag.removeprefix("#"))
                   if not unicodedata.combining(c))


def search_time(value):
    try:
        stamp = datetime.fromisoformat(value.replace("z", "Z"))
        if stamp.tzinfo is None:
            raise ValueError
    except ValueError:
        raise InvalidFilter("Use search.since and search.before timestamps with a UTC offset or Z.") from None
    # Preserve sub-microsecond ordering accepted by the reader.
    fraction = re.search(r"[.,](\d+)", value)
    return stamp, (fraction[1][6:9] if fraction else "").ljust(3, "0")


def check_search(search):
    times = {key: search_time(search[key]) for key in ("since", "before") if key in search}
    if len(times) == 2 and times["since"] >= times["before"]:
        raise InvalidFilter("search.since must precede search.before.")
    if "source" in search and not ("query" in search or "phrase" in search):
        raise InvalidFilter("search.source requires search.query or search.phrase.")
    if not any(value for key, value in search.items() if key != "include_subtags"):
        raise InvalidFilter("Provide a search query or at least one nonempty search filter.")
    folder = search.get("folder")
    if folder and any(folder == f or folder.startswith(f + "/") for f in search.get("exclude_folders", [])):
        raise InvalidFilter("search.exclude_folders excludes the entire search.folder.")
    if any(term in search.get("phrase", "") for term in search.get("exclude", [])):
        raise InvalidFilter("search.exclude rules out the required search.phrase.")
    excluded = [normalized_tag(tag) for tag in search.get("exclude_tags", [])]
    for tag in map(normalized_tag, search.get("tags", [])):
        if tag in excluded or (search.get("include_subtags", True) and any(tag.startswith(e + "/") for e in excluded)):
            raise InvalidFilter("search.exclude_tags rules out a required tag. Check include_subtags.")


def validate_task(args):
    if "heading_path" in args:
        path = args["heading_path"]
        if (not isinstance(path, list) or not 1 <= len(path) <= 6
                or any(not isinstance(s, str) or not s.strip() or len(s) > 512 for s in path)):
            raise InvalidFilter("Use heading_path with one to six nonblank titles of at most 512 characters.")
    if "include_subheadings" in args and ("heading_path" not in args or type(args["include_subheadings"]) is not bool):
        raise InvalidFilter("include_subheadings requires a boolean and a heading_path.")
    if "depth" in args and (type(args["depth"]) is not int or args["depth"] < 0):
        raise InvalidFilter("Use a nonnegative integer depth, starting at zero for root tasks.")
    if "status" in args and args["status"] not in TASK_STATUSES:
        raise InvalidFilter("Use status open, completed or custom.")
    if "marker" in args:
        marker = args["marker"]
        if not isinstance(marker, str) or len(marker) != 1 or unicodedata.category(marker) in ("Cc", "Cs"):
            raise InvalidFilter("Use a single checkbox marker.")
        status = "open" if marker == " " else "completed" if marker in "xX" else "custom"
        if args.get("status", status) != status:
            raise InvalidFilter("The task marker must agree with status.")
        return status
    return args.get("status")


def check_combinations(name, args):
    if name == SEARCH:
        check_search(args["search"])
    elif name == TASK:
        status = validate_task(args)
        outcomes = {"completed": "completed", "reopened": "open"}
        if status and all(outcomes.get(k, status) != status for k in args["kinds"]):
            raise InvalidFilter("Selected task kinds cannot produce that status or marker.")
    elif name == PROPERTY:
        possible = set(args["kinds"])
        if "from" in args:
            possible.discard("added")
        if "to" in args:
            possible.discard("removed")
        if not possible:
            raise InvalidFilter("No selected property kind can match. An addition has no from value "
                                "and a removal has no to value.")
        # JSON comparison preserves true vs 1 and distinguishes null from absence.
        if ("from" in args and "to" in args
                and json.dumps(args["from"], sort_keys=True) == json.dumps(args["to"], sort_keys=True)):
            raise InvalidFilter("Property from and to must differ to produce a change.")
    elif name == VIDEO:
        if not any(VIDEO_OUTCOMES[s].intersection(args["statuses"]) for s in args["stages"]):
            raise InvalidFilter("No selected video stage emits the requested statuses. Metadata supports "
                                "ready, failed and skipped. Analysis uses failed_permanently for failures.")
    elif name == PROVIDER:
        if not any(PROVIDER_REASONS[p].intersection(args["reasons"]) for p in args["providers"]):
            raise InvalidFilter("No selected provider reports the requested reasons. Omit reasons or change providers.")


def validate_note_pattern(pattern):
    try:
        notes.validate_path(pattern, pattern=True)
    except ValueError as error:
        raise InvalidFilter("Use a vault-relative note path or glob with / separators and no hidden segments.") from error
    if any("**" in part and part != "**" for part in pattern.split("/")):
        raise InvalidFilter("Use ** as a whole path segment, for example Plans/**/*.md.")
    # The fixed suffix after the final star must be compatible with a Markdown
    # filename. A star can supply the rest, including the entire filename.
    name = pattern.rsplit("/", 1)[-1].lower()
    suffix = name.rsplit("*", 1)[-1]
    if (("*" not in name and len(name) <= len(".md"))
            or any(c not in ("?", expected) for c, expected in zip(reversed(suffix), reversed(".md")))):
        raise InvalidFilter("The path must be able to match a Markdown note, for example Plans/*.md.")


def filters(args, name, *, remove=False):
    if not isinstance(name, str) or name not in CATALOG:
        raise ValueError("Unknown event")
    fields = CATALOG[name]["inputSchema"]["properties"]
    if (not isinstance(args, dict) or set(args) - fields.keys()
            or not isinstance(args.get("vault"), str) or not args["vault"].strip()
            or len(args["vault"].encode()) > 512):
        raise InvalidFilter("Supply a vault and only filters supported by this event.")
    if "folder" in args and "path" in args:
        raise InvalidFilter("Choose either path or folder.")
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
    for key in ("aggregate", "include_existing", "health_only", "attention_only"):
        if key in args and type(args[key]) is not bool:
            raise ValueError("Invalid flag")
    for key in ("debounce_seconds", "max_batch_size", "days_ahead"):
        if key in args and (type(args[key]) is not int
                            or not fields[key]["minimum"] <= args[key] <= fields[key]["maximum"]):
            raise InvalidFilter(f"Use an integer between {fields[key]['minimum']} and {fields[key]['maximum']} for {key}.")
    if "max_batch_size" in args and not args.get("aggregate"):
        raise InvalidFilter("max_batch_size requires aggregate=true.")
    if "subscription_id" in args and (not isinstance(args["subscription_id"], str)
                                      or not 1 <= len(args["subscription_id"]) <= ID["maxLength"]):
        raise ValueError("Invalid subscription ID")
    result = dict(args)
    if name in (EDIT, ATTACHMENT):
        for key in ("proposal_id" if name == EDIT else "attachment_id", "client_reference"):
            if key in args and (not isinstance(args[key], str) or not re.fullmatch(fields[key]["pattern"], args[key])):
                raise InvalidFilter(f"Invalid {key}. Use the full ID or a 1-80 character ASCII reference.")
    if name == EDIT:
        if result.pop("attention_only", False):
            if "statuses" in args:
                raise InvalidFilter("Choose either attention_only or explicit statuses.")
            result["statuses"] = sorted(ATTENTION)
        else:
            result.setdefault("statuses", sorted(EDIT_DEFAULT))
    if name == notes.DAILY:
        result.setdefault("days_ahead", 0)
    if "path" in args:
        validate_note_pattern(args["path"])
    if "folder" in args:
        if isinstance(args["folder"], str) and any(c in args["folder"] for c in "*?"):
            raise InvalidFilter("Use path for globs. Supply a literal folder name for folder.")
        notes.validate_path(args["folder"], folder=True)
    if "comment_id" in args:
        cid = args["comment_id"]
        if args.get("owner") == "note":
            raise InvalidFilter("comment_id requires owner=comment or an omitted owner.")
        if not isinstance(cid, str) or not cid.strip() or len(cid) > ID["maxLength"]:
            raise ValueError("Invalid comment selection")
    if "owner" in args and args["owner"] not in fields["owner"]["enum"]:
        raise ValueError("Invalid media owner")
    if "ready" in args and type(args["ready"]) is not bool:
        raise ValueError("Invalid readiness flag")
    if "media_index" in args and (type(args["media_index"]) is not int or args["media_index"] < 0):
        raise ValueError("Invalid media index")
    for key, field in fields.items():
        if field["type"] == "array" and key != "heading_path":
            allowed = field["items"]["enum"]
            values = result.get(key, allowed)
            if (not isinstance(values, list) or not 1 <= len(values) <= len(allowed)
                    or any(v not in allowed for v in values) or len(set(values)) != len(values)):
                raise ValueError("Invalid selection")
            result[key] = sorted(values)
    # Keep old subscription IDs stable. Filter the canonical selections so
    # stage/provider compatibility checks see the actual allowed outcomes.
    if not result.get("health_only"):
        result.pop("health_only", None)
    elif name in (IMAGE, VIDEO):
        result["statuses"] = sorted(MEDIA_FAILURES.intersection(result["statuses"]))
        if not result["statuses"]:
            raise InvalidFilter("health_only requires failed or failed_permanently media statuses.")
    elif name == PROVIDER:
        result["reasons"] = sorted(set(result["reasons"]) - BUDGET_REASONS)
        if not result["reasons"]:
            raise InvalidFilter("health_only excludes daily_limit and daily_duration_limit.")
    if remove and name == TASK:
        validate_task(result)
    if not remove:
        check_combinations(name, result)
    return result
