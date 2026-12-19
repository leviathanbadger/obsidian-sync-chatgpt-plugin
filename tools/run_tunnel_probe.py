"""Run the echo probe or Docker MCP Toolkit using a privately entered key."""
import argparse
from getpass import getpass
import os
from pathlib import Path
import subprocess
import sys


def client_environment():
    # Exclude ambient tunnel overrides and unrelated credentials.
    return {name: os.environ[name] for name in
            ("SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "TEMP", "TMP")
            if name in os.environ}


def client_flags(folder, profile):
    return ["--profile-dir", folder, "--profile", profile,
            "--mcp.stdio-send-initialized-notification"]


def main():
    folder = Path(__file__).resolve().parents[1] / "target" / "tunnel-probe"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path)
    parser.add_argument("--toolkit", action="store_true", help="Use the ChatGPT Toolkit profile")
    args = parser.parse_args()
    if not sys.stdin.isatty():
        sys.exit("Use an interactive terminal for the private key prompt.")
    client = args.client.resolve(strict=True)
    profile = "chatgpt-toolkit" if args.toolkit else "obsidian-echo"
    health = "toolkit-health.url" if args.toolkit else "health.url"
    if not (folder / f"{profile}.yaml").is_file():
        sys.exit(f"Create the {profile} profile first. See README.md.")
    flags = client_flags(folder, profile)
    env = client_environment()
    print(f"OpenAI Secure MCP Tunnel / {profile}")
    if args.toolkit:
        print("Docker MCP Toolkit: Obsidian reads, Kubernetes inspection and Deployment scaling.")
    else:
        print("Isolated echo_probe only.")
    print("Enter the runtime key for the tunnel's organization. Input stays hidden.")
    env["CONTROL_PLANE_API_KEY"] = getpass("Runtime API key: ").strip()
    if not env["CONTROL_PLANE_API_KEY"] or env["CONTROL_PLANE_API_KEY"].startswith("sk-admin-"):
        sys.exit("A regular runtime key is required.")
    doctor = subprocess.run([client, "doctor", *flags, "--explain"], env=env)
    if doctor.returncode:
        input("Doctor failed. Press Enter to close.")
        return doctor.returncode
    print("Leave this window open during the ChatGPT test. Press Ctrl+C to stop.")
    run = subprocess.run([client, "run", *flags, "--health.url-file", folder / health,
                          "--log.level", "warn"], env=env)
    if run.returncode:
        input("Tunnel stopped. Press Enter to close.")
    return run.returncode


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        pass
