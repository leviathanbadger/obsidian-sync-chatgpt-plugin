"""Launch the Docker Desktop Gateway over stdio for the OpenAI tunnel."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import winreg


TOOLS = {
    "obsidian-mcp": ("*",),
    "kubernetes": (
        "explain_resource", "kubectl_describe", "kubectl_get", "kubectl_rollout",
        "kubectl_scale", "list_api_resources", "ping",
    ),
}

FILE_PROBE = Path(__file__).resolve().parents[1] / "target/tunnel-probe/file-probe.enabled"


def main():
    # Keep the control-plane key and unrelated shell credentials out of Docker.
    env = {k: os.environ[k] for k in (
        "SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH",
        "TEMP", "TMP", "ProgramData", "ProgramFiles", "COMSPEC",
    ) if k in os.environ}
    # A tunnel child can receive a minimal Windows environment. Docker needs
    # these folders for CLI plugin discovery and Desktop settings respectively.
    base = r"SOFTWARE\Microsoft\Windows\CurrentVersion"
    for key, subkey, value in (
        ("ProgramFiles", base, "ProgramFilesDir"),
        ("ProgramData", base + r"\Explorer\Shell Folders", "Common AppData"),
    ):
        if key not in env:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, subkey) as registry:
                env[key] = winreg.QueryValueEx(registry, value)[0]
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import planner
    tools = dict(TOOLS)
    if planner.version():
        tools["obsidian-writer-mcp"] = sorted(planner.NAMES)
    if FILE_PROBE.is_file():
        tools["file-transfer-probe"] = ("probe_file_transfer",)
    allowed = ",".join(f"{server}:{name}" for server, names in tools.items() for name in names)
    with tempfile.TemporaryDirectory(prefix="chatgpt-docker-") as folder:
        # Docker adds management tools independently of --tools. Disable them
        # in this CLI process without editing the user's global Docker settings.
        Path(folder, "config.json").write_text(json.dumps({
            "features": {"dynamic-tools": "disabled"},
        }), encoding="utf-8")
        env.update(
            DOCKER_CONFIG=folder,
            DOCKER_HOST="npipe:////./pipe/dockerDesktopLinuxEngine",
            DOCKER_MCP_ALLOW_INSECURE_REMOTE_URLS="1",  # loopback Obsidian HTTP
        )
        command = [
            "docker", "mcp", "gateway", "run", "--profile", "chatgpt-tunnel",
            "--watch=false", "--log-calls=false", "--tools", allowed,
        ]
        # Only subscriptions are local. All planner RPCs go through Gateway.
        import event_relay
        if event_relay.active():
            return event_relay.relay(command, env)
        return subprocess.call(command, env=env)


if __name__ == "__main__":
    raise SystemExit(main())
