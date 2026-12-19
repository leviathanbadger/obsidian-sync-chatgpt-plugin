"""Run the official client with the isolated obsidian-echo profile on Windows."""
from getpass import getpass
import os
from pathlib import Path
import subprocess
import sys


def main():
    folder = Path(__file__).resolve().parents[1] / "target" / "tunnel-probe"
    if len(sys.argv) != 2 or not sys.stdin.isatty():
        sys.exit("Run interactively: python tools/run_tunnel_probe.py <path-to-tunnel-client.exe>")
    client = Path(sys.argv[1]).resolve(strict=True)
    if not (folder / "obsidian-echo.yaml").is_file():
        sys.exit("Create the obsidian-echo profile first. See README.md.")
    flags = ["--profile-dir", folder, "--profile", "obsidian-echo",
             "--mcp.stdio-send-initialized-notification"]
    # Exclude ambient tunnel overrides and other credentials from the client.
    env = {name: os.environ[name] for name in
           ("SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "TEMP", "TMP")
           if name in os.environ}
    print("OpenAI Secure MCP Tunnel / obsidian-echo / isolated echo_probe only")
    print("Enter the runtime key for the tunnel's organization. Input stays hidden.")
    env["CONTROL_PLANE_API_KEY"] = getpass("Runtime API key: ").strip()
    if not env["CONTROL_PLANE_API_KEY"] or env["CONTROL_PLANE_API_KEY"].startswith("sk-admin-"):
        sys.exit("A regular runtime key is required.")
    doctor = subprocess.run([client, "doctor", *flags, "--explain"], env=env)
    if doctor.returncode:
        input("Doctor failed. Press Enter to close.")
        return doctor.returncode
    print("Leave this window open during the ChatGPT test. Press Ctrl+C to stop.")
    run = subprocess.run([client, "run", *flags, "--health.url-file", folder / "health.url",
                          "--log.level", "warn"], env=env)
    if run.returncode:
        input("Tunnel stopped. Press Enter to close.")
    return run.returncode


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        pass
