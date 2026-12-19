"""Build and deploy the reader to Docker Desktop, then start its loopback forward."""
import argparse
import hashlib
from io import BytesIO
from pathlib import Path
import shutil
import subprocess
import sys
from urllib.request import urlopen
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
CHART = ROOT / "charts/obsidian-mcp"
VALUES = ROOT / "values.local.yaml"
DOCKER = ["docker", "--context", "desktop-linux"]
HELM = ROOT / "target/helm/windows-amd64/helm.exe"


def helm():
    if HELM.is_file():
        return HELM
    if path := shutil.which("helm"):
        return path
    # Official Windows amd64 checksum from github.com/helm/helm/releases/tag/v4.1.4
    if sys.platform != "win32":
        sys.exit("Install Helm 4 first.")
    with urlopen("https://get.helm.sh/helm-v4.1.4-windows-amd64.zip", timeout=60) as response:
        archive = response.read()
    if hashlib.sha256(archive).hexdigest() != "bd60f567f667631a2c9b698dfabe5e3cd52eaaf4264163c0a9cae566db8560e8":
        sys.exit("Unexpected Helm archive checksum")
    with ZipFile(BytesIO(archive)) as package:
        package.extract("windows-amd64/helm.exe", HELM.parents[1])
    return HELM


def build(name, path):
    tag = name + ":local"
    subprocess.run([*DOCKER, "build", "-t", tag, path], check=True)
    digest = subprocess.check_output(
        [*DOCKER, "image", "inspect", "--format", "{{.Id}}", tag], text=True
    ).strip()
    # Unique tags change the pod template only when the image changes.
    image = name + ":" + digest.removeprefix("sha256:")[:16]
    subprocess.run([*DOCKER, "tag", digest, image], check=True)
    return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-forward", action="store_true", help="Leave port 8765 alone")
    args = parser.parse_args()
    if not VALUES.is_file():
        sys.exit("Copy charts/obsidian-mcp/values.yaml to values.local.yaml and configure the vaults.")
    cli = helm()
    subprocess.run([cli, "lint", "--strict", CHART, "-f", VALUES], check=True)
    manifest = subprocess.check_output([cli, "template", "obsidian-mcp", CHART,
                                        "-n", "mcp", "-f", VALUES])
    extra = []
    if b"\n      initContainers:" in manifest:
        worker = build("obsidian-mcp-headless", ROOT / "tools/headless")
        extra = ["--set-string", f"headlessImage={worker}"]
    image = build("obsidian-mcp", ROOT)
    subprocess.run([
        cli, "upgrade", "--install", "obsidian-mcp", CHART,
        "--kube-context", "docker-desktop", "--namespace", "mcp", "--create-namespace",
        "-f", VALUES, "--set-string", f"image={image}", *extra,
        "--wait", "--timeout", "10m", "--rollback-on-failure",
    ], check=True)
    if not args.no_forward:
        subprocess.run([sys.executable, ROOT / "tools/forward.py", "start"], check=True)


if __name__ == "__main__":
    main()
