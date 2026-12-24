"""Planner discovery and the Windows relay's encrypted read-only feed credential."""
import hashlib
import os
from pathlib import Path

import event_store

MARKER = Path(__file__).resolve().parents[1] / "target/tunnel-probe/planner-version"
NAMES = {
    "get_edit_policy", "list_edit_queue", "list_edit_changes", "get_note_properties", "list_edit_blocks",
    "stage_attachment", "get_staged_attachment", "list_staged_attachments",
    "extend_staged_attachment", "discard_staged_attachment", "list_attachment_changes",
    "check_edit_conflicts", "preview_edits", "apply_edits", "get_edit_status", "cancel_edits",
}


def version():
    try:
        return MARKER.read_text(encoding="ascii").strip()
    except FileNotFoundError:
        return ""


def feed_key(token):
    return hashlib.sha256(b"obsidian-edit-feed-v1\0" + token).hexdigest().encode("ascii")


def feed_file():
    return MARKER.with_suffix(".feed.dpapi")


def feed_enabled():
    return bool(version()) and feed_file().is_file()


def feed_token():
    if not feed_enabled():
        raise OSError("Edit events are not configured")
    return event_store.protect(feed_file().read_bytes(), decrypt=True).decode("ascii")


def install(version, credential=None):
    if version and credential and os.name == "nt":
        tmp = feed_file().with_suffix(".new")
        tmp.parent.mkdir(parents=True, exist_ok=True)
        tmp.write_bytes(event_store.protect(credential))
        os.replace(tmp, feed_file())
    else:
        feed_file().unlink(missing_ok=True)
    if not version:
        MARKER.unlink(missing_ok=True)
        return
    MARKER.parent.mkdir(parents=True, exist_ok=True)
    tmp = MARKER.with_suffix(".new")
    tmp.write_text(version, encoding="ascii")
    os.replace(tmp, MARKER)
