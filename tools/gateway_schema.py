"""Compare the active relay's last tools/list with the current loopback reader."""
import hashlib
import json
import sqlite3
import time

from event_store import iso
import note_events
import planner

FILE_TOOL = "probe_file_transfer"
TEST_FILE = b"file-transfer-probe-v1\n"


def normalize(value):
    # Docker serializes numeric bounds such as 1.0 as 1. Both describe the
    # same JSON Schema constraint. Preserve booleans and array ordering.
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, list):
        return [normalize(item) for item in value]
    if isinstance(value, dict):
        return {key: normalize(item) for key, item in value.items()}
    return value


def fingerprints(tools):
    # Docker supplies its own annotations. Compare the reader contract preserved
    # by the Gateway and verified in tests/toolkit_gateway.py.
    result = {}
    for tool in tools:
        name = tool["name"]
        if not isinstance(name, str) or not name or name in result:
            raise ValueError("Invalid tool name")
        schema = [tool.get(field) for field in ("description", "inputSchema", "outputSchema")]
        result[name] = hashlib.sha256(json.dumps(normalize(schema), sort_keys=True).encode()).hexdigest()
    return result


def record(result, continuation=False):
    """Best effort after a tools/list response has been flushed to the client."""
    try:
        if not note_events.DATABASE.is_file() or not isinstance(result.get("tools"), list):
            return
        receipt = {"at": iso(time.time()), "count": len(result["tools"])}
        if not continuation and not result.get("nextCursor"):
            receipt["schemas"] = fingerprints(result["tools"])
            for tool in result["tools"]:
                if tool["name"] == FILE_TOOL:
                    receipt["file_params"] = tool.get("_meta", {}).get("openai/fileParams") == ["file"]
                    schema = tool.get("inputSchema", {})
                    receipt["presigned_url"] = (
                        schema.get("properties", {}).get("presigned_url", {}).get("type") == "string"
                        and "file" not in schema.get("required", [])
                    )
        with note_events.store() as data:
            if data:
                data["tools_list"] = receipt
    except (OSError, ValueError, AttributeError, TypeError, KeyError, sqlite3.Error):
        # A diagnostic must never prevent the next MCP request.
        return


def record_transfer(result):
    """Keep only the time, known input mode and comparison with the public test vector."""
    try:
        if not note_events.DATABASE.is_file():
            return
        output = result.get("structuredContent") or {}
        status = "failed"
        if not result.get("isError") and output.get("sha256"):
            status = "other bytes"
            if (output["sha256"] == hashlib.sha256(TEST_FILE).hexdigest()
                    and output.get("bytes") == len(TEST_FILE)):
                status = "matched synthetic file"
        receipt = {"at": iso(time.time()), "status": status}
        if output.get("source") in ("file", "presigned_url"):
            receipt["source"] = output["source"]
        with note_events.store() as data:
            if data:
                data["file_probe"] = receipt
    except (OSError, ValueError, AttributeError, TypeError, KeyError, sqlite3.Error):
        return


def describe(receipt, reader):
    if not receipt:
        return "No tools/list response observed since the event relay started."
    prefix = f"Last tools/list {receipt['at']} | {receipt['count']} tools"
    if "schemas" not in receipt:
        return prefix + " in a partial page. Cannot compare schemas."
    if not reader:
        return prefix + " | reader comparison unavailable"
    expected = fingerprints(reader.values())
    sent = receipt["schemas"]
    missing = sorted(expected.keys() - sent.keys())
    changed = sorted(k for k in expected.keys() & sent.keys() if expected[k] != sent[k])
    matches = len(expected) - len(missing) - len(changed)
    lines = [f"{prefix} | matching reader schemas {matches}/{len(expected)}"]
    if "file_params" in receipt:
        lines.append(f"Transfer probe advertised with native file input: {receipt['file_params']}")
    if "presigned_url" in receipt:
        lines.append(f"Transfer probe advertised with presigned_url: {receipt['presigned_url']}")
    writers = sent.keys() & planner.NAMES
    if writers:
        lines.append(f"Tunnel planner tools advertised: {len(writers)}/{len(planner.NAMES)}")
    if missing:
        lines.append("Missing from Gateway: " + ", ".join(missing))
    if changed:
        lines.append("Different on Gateway: " + ", ".join(changed))
    return "\n".join(lines)


def report(reader_tools):
    try:
        if not note_events.DATABASE.is_file():
            return
        with note_events.store() as data:
            if not data:
                return
            receipt = data.get("tools_list")
            transfer = data.get("file_probe")
        print(describe(receipt, reader_tools() if receipt else None))
        if transfer:
            print(f"Last transfer probe {transfer['at']} | {transfer.get('source', 'unknown')} | {transfer['status']}")
    except (OSError, ValueError, AttributeError, TypeError, KeyError, sqlite3.Error):
        print("Cannot read schema diagnostics. Check the relay account.")
