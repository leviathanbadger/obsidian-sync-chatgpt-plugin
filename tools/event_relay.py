"""Advertise subscribed events at the private tunnel boundary, outside Docker."""
import json
import sqlite3
import subprocess
import sys
from threading import Event, Lock, Thread

import event_probe as probe
import event_delivery
import gateway_schema
import note_events
import tool_trace
from event_contracts import CATALOG


def active():
    try:
        return note_events.enabled() or probe.enabled()
    except (OSError, ValueError, sqlite3.Error):
        return False


def local(request):
    method = request.get("method")
    params = request.get("params", {})
    if (isinstance(method, str) and method.startswith("events/")) or (
        method == "tools/call" and isinstance(params, dict) and params.get("name") == probe.TOOL
    ):
        try:
            if method == "events/list":
                events = note_events.catalog() if note_events.enabled() else []
                if probe.enabled():
                    events += probe.rpc(method, params)["result"]["events"]
                if not events:
                    return {"error": {"code": -32601, "message": "Events disabled"}}
                return {"result": {"events": events}}
            if method in ("events/subscribe", "events/unsubscribe") and isinstance(params, dict):
                if isinstance(params.get("name"), str) and params["name"] in CATALOG:
                    return note_events.rpc(method, params)
            return probe.rpc(method, params)
        except Exception:
            return {"error": {"code": -32603, "message": "Event service unavailable"}}
    return None


def repair_writer_fields(node):
    """Compatibility for writer images that emitted properties:null on scalars."""
    if not isinstance(node, dict):
        return
    if "properties" in node and node["properties"] is None:
        del node["properties"]
    elif isinstance(node.get("properties"), dict):
        for child in node["properties"].values():
            repair_writer_fields(child)
    repair_writer_fields(node.get("items"))


def augment(method, response):
    result = response.get("result")
    if not isinstance(result, dict) or not active():
        return
    if method == "initialize":
        result.setdefault("capabilities", {})["events"] = {}
        if probe.enabled():
            with probe.state() as data:
                if data:
                    data["initialized"] = True
    elif method == "tools/list":
        for tool in result.get("tools", []):
            if tool.get("name") in ("preview_edits", "check_edit_conflicts"):
                repair_writer_fields(tool.get("inputSchema"))
        if not result.get("nextCursor") and probe.enabled():
            result["tools"].append(probe.READ)


def encode(message):
    return json.dumps(message, separators=(",", ":")).encode() + b"\n"


def relay(command, env):
    # Keep Docker's duplex protocol, including notifications, concurrent tool
    # calls and errors. Never log frames or send subscription secrets to Docker.
    pending = {}
    output = Lock()
    trace = tool_trace.load()

    def send(line):
        with output:
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()

    def input_loop():
        try:
            # Docker can exit while the tunnel still holds its input pipe open.
            # A private reader avoids holding CPython's shared stdin lock during
            # interpreter shutdown in that case.
            reader = open(sys.stdin.fileno(), "rb", closefd=False)
            for raw in reader:
                message = json.loads(raw)
                handled = local(message)
                if handled is not None:
                    if "id" in message:
                        send(encode(dict(jsonrpc="2.0", id=message["id"], **handled)))
                    continue
                if message.get("method") in ("initialize", "tools/list") and "id" in message:
                    params = message.get("params")
                    continued = isinstance(params, dict) and bool(params.get("cursor"))
                    pending[message["id"]] = (message["method"], continued)
                elif (message.get("method") == "tools/call" and "id" in message
                      and isinstance(message.get("params"), dict)
                      and message["params"].get("name") == gateway_schema.FILE_TOOL):
                    pending[message["id"]] = (gateway_schema.FILE_TOOL, False)
                if trace and message.get("method") == "tools/call":
                    trace.request(message)
                process.stdin.write(raw)
                process.stdin.flush()
        finally:
            process.stdin.close()

    with subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        stop = Event()
        if note_events.enabled():
            note_events.attached()
            Thread(target=event_delivery.run, args=(stop,), daemon=True).start()
        Thread(target=input_loop, daemon=True).start()
        for raw in process.stdout:
            discovery = None
            transfer = None
            if pending:
                response = json.loads(raw)
                if "method" not in response and "id" in response:
                    request = pending.pop(response["id"], None)
                    if request:
                        method, continued = request
                        augment(method, response)
                        if method == "tools/list":
                            discovery = response.get("result")
                        elif method == gateway_schema.FILE_TOOL:
                            transfer = response.get("result", {})
                        raw = encode(response)
            send(raw)
            if trace and trace.pending:
                trace.response(raw)
            if discovery is not None:
                gateway_schema.record(discovery, continued)
            if transfer is not None:
                gateway_schema.record_transfer(transfer)
        stop.set()
        return process.wait()
