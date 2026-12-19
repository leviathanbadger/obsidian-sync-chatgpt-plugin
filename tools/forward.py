"""Keep the local Docker Desktop MCP forward alive across pod replacements."""
import argparse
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


def supervise(token):
    # Replacing/removing the marker stops only our child, never an unrelated listener.
    def active():
        return CONTROL.exists() and CONTROL.read_text() == token

    while active():
        with subprocess.Popen(COMMAND) as child:
            try:
                while active() and child.poll() is None:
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
    args = parser.parse_args()
    if args.action == "stop":
        return stop()
    if args.action == "run":
        return supervise(CONTROL.read_text())
    stop()
    CONTROL.parent.mkdir(parents=True, exist_ok=True)
    CONTROL.write_text(uuid.uuid4().hex)
    process = subprocess.Popen(
        [sys.executable, Path(__file__).resolve(), "run"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    for _ in range(120):
        if process.poll() is not None:
            break
        if listening():
            print("MCP forwarded on http://127.0.0.1:8765/mcp")
            return
        time.sleep(0.25)
    stop()
    sys.exit("Forward failed. Diagnose with " + " ".join(COMMAND))


if __name__ == "__main__":
    main()
