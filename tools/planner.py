"""Public capabilities only. No credentials or vault identifiers on disk."""
from pathlib import Path
import os

MARKER = Path(__file__).resolve().parents[1] / "target/tunnel-probe/planner-version"
NAMES = {
    "get_edit_policy", "list_edit_queue", "get_note_properties", "list_edit_blocks",
    "check_edit_conflicts", "preview_edits", "apply_edits", "get_edit_status", "cancel_edits",
}

def version():
    try:
        return MARKER.read_text(encoding="ascii").strip()
    except FileNotFoundError:
        return ""


def install(version):
    if not version:
        MARKER.unlink(missing_ok=True)
        return
    MARKER.parent.mkdir(parents=True, exist_ok=True)
    tmp = MARKER.with_suffix(".new")
    tmp.write_text(version, encoding="ascii")
    os.replace(tmp, MARKER)
