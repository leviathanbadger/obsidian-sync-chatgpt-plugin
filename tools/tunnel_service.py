"""Manage the Windows service for the existing Docker MCP Toolkit tunnel."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import hashlib
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from urllib.parse import urlsplit

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))  # The scheduled task uses isolated Python (-I).
import forward
from run_tunnel_probe import client_environment, client_flags
import tunnel_key
import writer_bridge

FOLDER = TOOLS.parent / "target" / "tunnel-probe"
CLIENT = FOLDER / "client-0.0.23" / "tunnel-client.exe"
PROFILE = "chatgpt-toolkit"
HEALTH = FOLDER / "toolkit-health.url"
STATUS = FOLDER / "service-status.json"
RESTART = FOLDER / "restart.request"
QUIET = dict(stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
             creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
INTERVAL = 15


def bind_process_tree():
    """Task Scheduler can forcibly stop the worker. Never orphan the poller or Gateway."""
    class BasicLimits(c.Structure):
        _fields_ = [("times", c.c_int64 * 2), ("flags", w.DWORD),
                    ("working_set", c.c_size_t * 2), ("active", w.DWORD),
                    ("affinity", c.c_size_t), ("classes", w.DWORD * 2)]

    class ExtendedLimits(c.Structure):
        _fields_ = [("basic", BasicLimits), ("io", c.c_uint64 * 6),
                    ("memory", c.c_size_t * 4)]

    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = w.HANDLE
    job = w.HANDLE(kernel.CreateJobObjectW(None, None))
    limits = ExtendedLimits()
    limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not (job.value and kernel.SetInformationJobObject(job, 9, c.byref(limits), c.sizeof(limits))
            and kernel.AssignProcessToJobObject(job, w.HANDLE(-1))):
        raise c.WinError(c.get_last_error())
    # Deliberately retain the non-inheritable handle until this process exits.


def request(port, method, path, body=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request(method, path, body, {
            "Accept": "application/json, text/event-stream", "Content-Type": "application/json",
            "MCP-Protocol-Version": "2025-11-25",
        })
        response = connection.getresponse()
        if response.status != 200:
            raise ValueError("Endpoint unavailable")
        return response.read(2**20)
    finally:
        connection.close()


COMMENT_MUTATIONS = {"create_comment", "update_comment", "delete_comment", "reattach_comment"}


def reader_tools():
    # The local reader supports stateless JSON discovery. No vault contents are read.
    try:
        data = request(8765, "POST", "/mcp", json.dumps({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {},
        }))
        result = json.loads(data)["result"]
        tools = result["tools"]
        if not isinstance(tools, list) or not tools or result.get("nextCursor"):
            return None
        by_name = {tool["name"]: tool for tool in tools}
        if len(by_name) != len(tools) or not all(
            isinstance(name, str) and name and isinstance(tool.get("inputSchema"), dict)
            and tool.get("annotations", {}).get("readOnlyHint") is (name not in COMMENT_MUTATIONS)
            for name, tool in by_name.items()
        ):
            return None
        return by_name
    except (OSError, http.client.HTTPException, KeyError, ValueError, TypeError, AttributeError):
        return None


def reader_schema():
    tools = reader_tools()
    if tools:
        _, version = writer_bridge.manifest()
        return hashlib.sha256(json.dumps([tools, version], sort_keys=True).encode()).hexdigest()
    return None


def ready():
    try:
        url = urlsplit(HEALTH.read_text().strip())
        if url.scheme != "http" or url.hostname != "127.0.0.1" or not url.port:
            return False
        request(url.port, "GET", "/readyz")
        return True
    except (OSError, http.client.HTTPException, ValueError):
        return False


def report(state):
    temporary = STATUS.with_suffix(".tmp")
    temporary.write_text(json.dumps({"state": state, "updated": int(time.time()),
                                     "worker": os.getpid()}))
    temporary.replace(STATUS)


def verified_forward():
    # Refuse to connect the wildcard Gateway to an unrelated local web server.
    check = r"""
    $ErrorActionPreference = 'Stop'
    $listener = Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort 8765 -State Listen
    $owner = Get-CimInstance Win32_Process -Filter "ProcessId=$($listener.OwningProcess)"
    if ($owner.ExecutablePath -ne (Get-Command kubectl.exe).Source -or
        !$owner.CommandLine.EndsWith(' COMMAND_ARGS')) { exit 1 }
    """.replace("COMMAND_ARGS", " ".join(forward.COMMAND[1:]))
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    return subprocess.run([shell, "-NoProfile", "-NonInteractive", "-Command", check],
                          timeout=20, **QUIET).returncode == 0


def launch(key):
    env = client_environment()
    env["CONTROL_PLANE_API_KEY"] = key
    flags = client_flags(FOLDER, PROFILE)
    if subprocess.run([CLIENT, "doctor", *flags], env=env, timeout=90, **QUIET).returncode:
        return None
    HEALTH.unlink(missing_ok=True)
    return subprocess.Popen([CLIENT, "run", *flags, "--health.url-file", HEALTH,
                             "--log.level", "warn"], env=env, **QUIET)


def worker():
    bind_process_tree()
    client = None
    baseline = candidate = key = None
    missing = unhealthy = 0
    verified = False
    RESTART.unlink(missing_ok=True)
    while True:
        current = tunnel_key.load_key()
        if RESTART.exists() or (client and current != key):
            return "restarting"
        if client and client.poll() is not None:
            return "client exited"
        if not current:
            report("waiting for runtime key")
            time.sleep(INTERVAL)
            continue
        if not forward.listening():
            verified = False
            missing += 1
            if missing >= 2:
                report("starting loopback forward")
                subprocess.run([sys.executable, "-I", "-B", TOOLS / "forward.py", "start"],
                               timeout=45, **QUIET)
                missing = 0
        else:
            missing = 0

        schema = reader_schema()
        if not schema:
            verified = False
        elif not verified or (baseline and schema != baseline and schema != candidate):
            verified = verified_forward()
            if not verified:
                if client:
                    return "unexpected loopback listener"
                report("unexpected loopback listener")
                time.sleep(INTERVAL)
                continue

        if not client and not schema:
            report("waiting for reader")
        elif not client:
            report("checking tunnel")
            client = launch(current)
            if client is None:
                report("doctor failed")
                time.sleep(60)
                continue
            baseline, key = schema, current
            report("connecting")
        else:
            if schema and schema != baseline and schema == candidate:
                return "tool definitions changed"
            candidate = schema
            healthy = ready()
            unhealthy = 0 if healthy else unhealthy + 1
            if unhealthy >= 6:
                return "tunnel unready"
            state = "ready" if healthy else "connecting"
            report(state if schema else "waiting for reader")
        time.sleep(INTERVAL)


def service_setup(action):
    if action == "install" and not (CLIENT.is_file() and (FOLDER / (PROFILE + ".yaml")).is_file()):
        sys.exit("Set up the verified tunnel client and Toolkit profile first.")
    compiler = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
    setup = FOLDER / "ObsidianMcpTunnel.exe"
    FOLDER.mkdir(parents=True, exist_ok=True)
    subprocess.run([compiler, "/nologo", "/target:winexe", "/out:" + str(setup),
                    "/r:System.ServiceProcess.dll", "/r:Microsoft.CSharp.dll",
                    TOOLS / "TunnelService.cs"], check=True)
    args = [action]
    if action == "install":
        args.extend([Path(sys.executable).with_name("pythonw.exe"), Path(__file__).resolve()])
    # UAC only for installing/removing the service. The worker always runs limited.
    powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    cmd = ("$ErrorActionPreference='Stop'; $p=Start-Process -FilePath $env:MCP_SETUP "
           "-ArgumentList $env:MCP_ARGS -WorkingDirectory $env:SystemRoot "
           "-WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode")
    result = subprocess.run([powershell, "-NoProfile", "-Command", cmd], cwd=compiler.parent,
                            env=dict(os.environ, MCP_SETUP=str(setup),
                                     MCP_ARGS=subprocess.list2cmdline(args)))
    if result.returncode:
        sys.exit(f"Service setup failed (0x{result.returncode:08x}).")
    print("Service installed and started." if action == "install" else "Service removed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["install", "remove", "status", "restart", "worker"])
    action = parser.parse_args().action
    if action in ("install", "remove"):
        service_setup(action)
    elif action == "worker":
        try:
            report(worker())
        except (OSError, ValueError, subprocess.SubprocessError):
            report("worker failed")
            raise SystemExit(1)
    elif action == "restart":
        if not STATUS.exists():
            sys.exit("No worker status yet. Check the ObsidianMcpTunnel service.")
        RESTART.touch()
        print("Requested a reload on the next worker check.")
    else:
        if not STATUS.exists():
            sys.exit("No worker status yet.")
        data = json.loads(STATUS.read_text())
        age = max(0, int(time.time()) - data["updated"])
        state = data["state"] if age < 60 else "stale"
        print(f"Worker {state} (last update {age}s ago). Tunnel ready: {ready()}")
        routes, _ = writer_bridge.manifest()
        if routes:
            print(f"Configured tunnel planners: {len(routes)} "
                  f"({sum(b.endswith(':automatic') for b in routes.values())} automatic, {sum(b.endswith(':conditional') for b in routes.values())} conditional)")
        import gateway_schema
        gateway_schema.report(reader_tools)


if __name__ == "__main__":
    main()
