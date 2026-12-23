"""Private tunnel adapter. Only fixed planner RPCs cross the exec boundary."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from threading import BoundedSemaphore, Thread, Timer

ROUTES = Path(__file__).resolve().parents[1] / "target/tunnel-probe/writer-routes.json"
DEPLOYMENT = "deployment/obsidian-mcp"
NAMES = {
    "get_edit_policy", "list_edit_queue", "get_note_properties", "list_edit_blocks",
    "check_edit_conflicts", "preview_edits", "apply_edits", "get_edit_status", "cancel_edits",
}
BY_ID = {"apply_edits", "get_edit_status", "cancel_edits"}
MAX_REPLY = 8 * 1024 * 1024


def validate(routes):
    if not isinstance(routes, dict):
        raise ValueError("Invalid planner routes")
    seen = set()
    for container, binding in routes.items():
        if (not re.fullmatch(r"planner-(0|[1-9][0-9]{0,3})", container)
                or not isinstance(binding, str)
                or not re.fullmatch(r"sha256:[0-9a-f]{64}:(manual|automatic|conditional)", binding)
                or binding.rsplit(":", 1)[0] in seen):
            raise ValueError("Invalid or ambiguous planner binding")
        seen.add(binding.rsplit(":", 1)[0])
    return routes


def install(containers, image):
    """Called after successful rollout. Record planner indexes, bindings and schema capabilities."""
    routes = {}
    patch_planners = []
    for container in containers:
        for entry in container.get("env", []):
            if entry["name"] == "OBSIDIAN_WRITER_TUNNEL":
                if container["name"] in routes:
                    raise ValueError("Duplicate planner binding")
                routes[container["name"]] = entry["value"]
                if any(e["name"] == "OBSIDIAN_WRITER_PATCHES" and e.get("value") == "true"
                       for e in container["env"]):
                    patch_planners.append(container["name"])
    if not validate(routes):
        ROUTES.unlink(missing_ok=True)
        return
    ROUTES.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=ROUTES.parent, delete=False) as temp:
        # Changing only allowPatches must also invalidate cached discovery.
        manifest = {"routes": routes, "image": image, "patch_planners": sorted(patch_planners)}
        temp.write(json.dumps(manifest, sort_keys=True).encode())
    os.replace(temp.name, ROUTES)
    print(f"Enabled {len(routes)} tunnel planner(s), "
          f"{sum(b.endswith(':automatic') for b in routes.values())} automatic, {sum(b.endswith(':conditional') for b in routes.values())} conditional.")


def manifest():
    try:
        data = ROUTES.read_bytes()
        saved = json.loads(data)
        routes = validate(saved["routes"])
        # tools/list is shared. Discover from a planner with the full schema
        # when available. Calls still require an exact vault binding.
        patches = saved.get("patch_planners", [])
        ordered = sorted(routes, key=lambda name: name not in patches)
        return {name: routes[name] for name in ordered}, hashlib.sha256(data).hexdigest()
    except (OSError, ValueError, KeyError, TypeError):
        return {}, ""


def command(container, binding):
    validate({container: binding})
    return ["kubectl", "--context", "docker-desktop", "--namespace", "mcp",
            "exec", "-i", DEPLOYMENT, "-c", container, "--", "obsidian-writer-mcp",
            "serve-tunnel", "/etc/obsidian-mcp/config.yaml", binding]


def exchange(container, binding, call=None):
    # One session per call. Never retry a submission, even on transport failure.
    env = {k: os.environ[k] for k in (
        "SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "TEMP", "TMP",
    ) if k in os.environ}
    with subprocess.Popen(command(container, binding), env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as proc:
        def rpc(method, params, number=None):
            request = dict(jsonrpc="2.0", method=method, params=params)
            if number:
                request["id"] = number
            frame = json.dumps(request, ensure_ascii=False, allow_nan=False).encode()
            if len(frame) > 512 * 1024:
                raise ValueError("Request too large")
            proc.stdin.write(frame + b"\n")
            proc.stdin.flush()
            if not number:
                return
            line = proc.stdout.readline(MAX_REPLY + 1)
            if len(line) > MAX_REPLY or not line.endswith(b"\n"):
                raise ValueError("Incomplete planner response")
            reply = json.loads(line)
            if reply.get("jsonrpc") != "2.0" or reply.get("id") != number:
                raise ValueError("Unexpected planner reply")
            return {"error": reply["error"]} if "error" in reply else {"result": reply["result"]}

        timeout = 900 if call and call["name"] == "apply_edits" else (45 if call else 12)
        timer = Timer(timeout, proc.kill)
        timer.daemon = True
        timer.start()
        try:
            hello = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                       "clientInfo": {"name": "writer-bridge", "version": "1"}}, 1)
            if "result" not in hello:
                raise ValueError("Planner unavailable")
            rpc("notifications/initialized", {})
            return rpc("tools/call" if call else "tools/list", call or {}, 2)
        finally:
            timer.cancel()
            try:
                proc.stdin.close()
                proc.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                proc.kill()


def catalog(tools):
    """Retain the real writer's schemas. The reader already owns list_blocks."""
    result = {}
    for tool in tools:
        name = tool["name"]
        if name == "list_blocks":
            name = "list_edit_blocks"
        elif name == "list_edit_blocks" or name not in NAMES:
            continue
        if name in result:
            raise ValueError("Duplicate writer tool")
        item = json.loads(json.dumps(tool).replace("list_blocks", "list_edit_blocks"))
        if name in BY_ID:
            schema = item["inputSchema"]
            schema["properties"]["vault"] = {"type": "string", "description": "Original proposal vault."}
            schema["required"].append("vault")
        if name == "get_edit_status":
            item["description"] = ("Poll this tool with the original vault and proposal ID for the latest "
                                   "diff, conflicts, approval_history, screening and transfer status. Published still needs "
                                   "verification. Uncertain requires operator attention. Never retry a save.")
        if "vault" not in item["inputSchema"]["required"]:
            raise ValueError("Unscoped planner tool")
        result[name] = item
    if result.keys() != NAMES:
        raise ValueError("Incomplete planner catalog")
    return list(result.values())


def error(message, code=-32602):
    return {"error": {"code": code, "message": message}}


class Bridge:
    def __init__(self):
        self.routes, self.version = manifest()
        self.slots = BoundedSemaphore(4)
        self.tools = None

    def augment(self, page):
        if not self.routes or page.get("nextCursor") or self.version != manifest()[1]:
            return
        if any(t["name"] in NAMES for t in page["tools"]):
            raise ValueError("Writer tool name collision")
        if self.tools is None:
            try:
                container, binding = next(iter(self.routes.items()))
                self.tools = catalog(exchange(container, binding)["result"]["tools"])
            except Exception:
                # Preserve reader discovery during rollouts. Never log MCP frames.
                print("Tunnel planner discovery unavailable.", file=sys.stderr)
                return
        page["tools"].extend(self.tools)

    def call(self, name, args):
        if not isinstance(name, str) or name not in NAMES:
            return error("Unknown planner tool.")
        if not isinstance(args, dict) or not isinstance(args.get("vault"), str):
            return error("An enabled writer vault is required.")
        if self.version != manifest()[1]:
            return error("Planner routes changed. Refresh discovery.", -32603)
        prefix = "sha256:" + hashlib.sha256(args["vault"].encode()).hexdigest() + ":"
        for container, binding in self.routes.items():
            if binding.startswith(prefix):
                arguments = dict(args)
                if name in BY_ID:
                    del arguments["vault"]
                return exchange(container, binding, {
                    "name": "list_blocks" if name == "list_edit_blocks" else name, "arguments": arguments,
                })
        return error("No tunnel planner enabled for this vault.")

    def dispatch(self, message, send):
        params = message.get("params")
        if message.get("method") != "tools/call" or not isinstance(params, dict):
            return False
        name = params.get("name")
        if not isinstance(name, str) or name not in NAMES:
            return False
        ident = message.get("id")
        if type(ident) not in (int, str) or message.get("jsonrpc") != "2.0":
            return True  # Never submit a notification.

        def reply(body):
            send(dict(jsonrpc="2.0", id=ident, **body))

        def run():
            try:
                answer = self.call(name, params.get("arguments"))
            except Exception:
                answer = error("Planner unavailable. Outcome unknown. Check get_edit_status "
                               "before taking further action.", -32603)
            finally:
                self.slots.release()
            reply(answer)

        if self.slots.acquire(blocking=False):
            Thread(target=run, daemon=True).start()
        else:
            reply(error("Tunnel planner busy. Request not sent.", -32603))
        return True
