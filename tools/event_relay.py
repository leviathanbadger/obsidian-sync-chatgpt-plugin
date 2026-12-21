"""Add the time-limited synthetic event at the outer stdio boundary only."""
import json
import sqlite3
import subprocess
import sys
from threading import Lock, Thread

import event_probe as probe


def active():
    try:
        return probe.enabled()
    except (OSError, ValueError, sqlite3.Error):
        return False


def local(request):
    method = request.get("method")
    params = request.get("params", {})
    if (isinstance(method, str) and method.startswith("events/")) or (
        method == "tools/call" and isinstance(params, dict) and params.get("name") == probe.TOOL
    ):
        try:
            return probe.rpc(method, params)
        except Exception:
            return {"error": {"code": -32603, "message": "Probe unavailable"}}
    return None


def augment(method, response):
    result = response.get("result")
    if not isinstance(result, dict) or not active():
        return
    if method == "initialize":
        result.setdefault("capabilities", {})["events"] = {}
        with probe.state() as data:
            if data:
                data["initialized"] = True
    elif method == "tools/list" and not result.get("nextCursor"):
        result["tools"].append(probe.READ)


def encode(message):
    return json.dumps(message, separators=(",", ":")).encode() + b"\n"


def relay(command, env):
    # Keep Docker's duplex protocol, including notifications, concurrent tool
    # calls and errors. Never log frames or send subscription secrets to Docker.
    pending = {}
    output = Lock()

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
                    pending[message["id"]] = message["method"]
                process.stdin.write(raw)
                process.stdin.flush()
        finally:
            process.stdin.close()

    with subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        Thread(target=input_loop, daemon=True).start()
        for raw in process.stdout:
            if pending:
                response = json.loads(raw)
                if "method" not in response and "id" in response:
                    method = pending.pop(response["id"], None)
                    if method:
                        augment(method, response)
                        raw = encode(response)
            send(raw)
        return process.wait()
