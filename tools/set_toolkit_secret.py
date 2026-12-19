"""Store only the dedicated Docker Desktop service account in Docker MCP."""
import json
from pathlib import Path
import subprocess
import sys


def main():
    config = Path.home() / ".kube" / "config-chatgpt-mcp"
    kubectl = ["kubectl", f"--kubeconfig={config}", "--request-timeout=10s"]

    def read(*args):
        return subprocess.check_output([*kubectl, *args], stderr=subprocess.DEVNULL)

    # Require a single token-based identity before making an authenticated request.
    def snapshot():
        return json.loads(read("config", "view", "--raw", "-o", "json"))

    data = snapshot()
    user, = data["users"]
    context, = data["contexts"]
    cluster, = data["clusters"]
    name = "chatgpt-mcp"
    if not (
        data["current-context"] == context["name"] == user["name"] == name
        and context["context"]["user"] == name
        and context["context"]["cluster"] == cluster["name"] == "docker-desktop"
        and set(user["user"]) == {"token"}
        and isinstance(user["user"]["token"], str) and user["user"]["token"].strip()
        and set(cluster["cluster"]) == {"server", "certificate-authority-data"}
        and cluster["cluster"]["server"] == "https://kubernetes.docker.internal:6443"
    ):
        sys.exit("Expected only the restricted Docker Desktop context.")
    identity = read("auth", "whoami", "-o", "jsonpath={.status.userInfo.username}")
    if identity != b"system:serviceaccount:default:chatgpt-mcp":
        sys.exit("Unexpected Kubernetes identity.")
    # kubectl reads the file independently for each invocation. During a
    # rotation, whoami might have checked a different token than the one saved.
    if snapshot() != data:
        sys.exit("The dedicated kubeconfig changed during verification. Retry after rotation.")

    # Single-line JSON is valid YAML and survives Docker's environment handling.
    subprocess.run(
        ["docker", "mcp", "secret", "set", "kubernetes.chatgpt"],
        input=json.dumps(data, separators=(",", ":")).encode(),
        capture_output=True, check=True,
    )
    print("Updated the Kubernetes service account in Docker MCP's secret store.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, TypeError):
        sys.exit("Could not verify or store the dedicated kubeconfig. Sensitive output suppressed.")
