"""Keep the local Docker Desktop MCP forward alive across pod replacements."""
import argparse
import http.client
from pathlib import Path
import socket
import subprocess
import sys
import time
import uuid

CONTROL = Path(__file__).resolve().parents[1] / "target/obsidian-forward"
COMMAND = [
    "kubectl", "--context", "docker-desktop", "--namespace", "mcp",
    "port-forward", "--address=127.0.0.1", "deployment/obsidian-mcp", "8765:8765",
]


def listening():
    with socket.socket() as sock:
        sock.settimeout(0.5)
        return sock.connect_ex(("127.0.0.1", 8765)) == 0


def reader_live():
    # kubectl binds the local port before the pod accepts HTTP. Readiness
    # can legitimately fail during a Sync outage, when diagnostics still work.
    connection = http.client.HTTPConnection("127.0.0.1", 8765, timeout=1)
    try:
        connection.request("GET", "/livez")
        return connection.getresponse().status == 200
    except (OSError, http.client.HTTPException):
        return False
    finally:
        connection.close()


def active(token):
    try:
        return CONTROL.read_text() == token
    except FileNotFoundError:
        return False


def supervise(token):
    # Replacing/removing the marker stops only our child, never an unrelated listener.
    while active(token):
        # A pythonw supervisor has no console for kubectl to inherit. Suppress
        # console creation on each launch, including reconnects after pod changes.
        with subprocess.Popen(
            COMMAND, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        ) as child:
            try:
                while active(token) and child.poll() is None:
                    time.sleep(0.5)
            finally:
                if child.poll() is None:
                    child.terminate()
        time.sleep(2)


def stop():
    CONTROL.unlink(missing_ok=True)
    for _ in range(20):
        if not listening():
            return
        time.sleep(0.25)
    sys.exit("Port 8765 is still occupied. Check the listener before starting the forward.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["start", "stop", "run"])
    parser.add_argument("--token", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.action == "stop":
        return stop()
    if args.action == "run":
        if not args.token:
            parser.error("Use start to launch the supervisor.")
        return supervise(args.token)
    stop()
    CONTROL.parent.mkdir(parents=True, exist_ok=True)
    # Bind the child to this launch. An older delayed process must never
    # adopt a later launch's marker and create a second reconnect loop.
    token = uuid.uuid4().hex
    CONTROL.write_text(token)
    process = subprocess.Popen(
        [sys.executable, Path(__file__).resolve(), "run", "--token", token],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    deadline = time.monotonic() + 30
    while active(token) and process.poll() is None and time.monotonic() < deadline:
        if reader_live() and active(token):
            print("MCP forwarded on http://127.0.0.1:8765/mcp")
            return
        time.sleep(0.25)
    if active(token):
        stop()
    sys.exit("Forward stopped or failed. Diagnose with " + " ".join(COMMAND))


if __name__ == "__main__":
    main()
