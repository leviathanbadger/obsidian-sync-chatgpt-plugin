"""Sync Secrets, build and deploy the reader and optional writer to Docker Desktop, then start its loopback forward."""
import argparse
import base64
import hashlib
from io import BytesIO
import json
from pathlib import Path
import shutil
import subprocess
import sys
from urllib.request import urlopen
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import planner
import secrets

ROOT = Path(__file__).resolve().parents[1]
CHART = ROOT / "charts/obsidian-mcp"
VALUES = ROOT / "values.local.yaml"
SECRETS = ROOT / "secrets.yaml"
KUBE = ["kubectl", "--context", "docker-desktop", "--namespace", "mcp"]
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


def kubectl(*args, payload=None, error):
    # Neither malformed YAML nor API error responses are safe to print.
    try:
        result = subprocess.run([*KUBE, *args], input=payload, capture_output=True)
    except FileNotFoundError:
        sys.exit("Install kubectl to deploy to Docker Desktop.")
    if result.returncode:
        sys.exit(error)
    return result.stdout.strip()


def documents(payload, source):
    # Use kubectl's YAML decoding, including document separators and quoting.
    # JSONPath emits one compact JSON object per resource.
    error = f"Cannot parse {source}. Check the YAML and docker-desktop context."
    output = kubectl("create", "--dry-run=client", "-f", "-", "-o", "jsonpath={@}{'\\n'}",
                     payload=payload, error=error)
    try:
        return [json.loads(line) for line in output.splitlines()]
    except ValueError:
        sys.exit(error)


def secret_data(doc, number):
    # Server-side apply tracks data fields. Convert write-only stringData first.
    error = f"Check data and stringData in secrets.yaml document {number}. Remove unused examples."
    try:
        fields = {k: base64.b64decode(v, validate=True) for k, v in doc.get("data", {}).items()}
        fields.update({k: v.encode("utf-8") for k, v in doc.get("stringData", {}).items()})
    except (AttributeError, TypeError, ValueError):
        sys.exit(error)
    if not fields:
        sys.exit(error)
    for key, value in fields.items():
        if value.strip() == b"REPLACE_ME":
            sys.exit(error)
        if key in {"apiKey", "remoteVaultId", "authToken", "password", "email"} and not value.strip():
            sys.exit(error)
    return {k: base64.b64encode(v).decode("ascii") for k, v in fields.items()}


def local_secrets():
    if SECRETS.is_symlink():
        sys.exit("Expected a regular secrets.yaml file.")
    try:
        payload = SECRETS.read_bytes()
    except FileNotFoundError:
        return {}
    except OSError:
        sys.exit("Cannot read secrets.yaml.")
    entries = {}
    for number, doc in enumerate(documents(payload, "secrets.yaml"), 1):
        meta = doc.get("metadata", {})
        name = meta.get("name")
        if (doc.get("apiVersion") != "v1" or doc.get("kind") != "Secret"
                or doc.get("type", "Opaque") != "Opaque"
                or meta.get("namespace") != "mcp" or not name or name in entries):
            sys.exit("Expected unique Opaque Secret documents in namespace mcp in secrets.yaml.")
        entries[name] = secret_data(doc, number)
    return entries


def check_mounts(volumes, entries):
    authors = {v["name"].removeprefix("author-") for v in volumes
               if v["name"].startswith("author-") and "persistentVolumeClaim" in v}
    for volume in volumes:
        secret = volume.get("secret")
        if not secret or secret.get("optional"):
            continue
        name, label = secret["secretName"], volume["name"]
        required = {item["key"] for item in secret.get("items", [])}
        if label.startswith("credentials-"):
            required.add("remoteVaultId")
            if label.removeprefix("credentials-") in authors:
                required.add("authToken")
        if name in entries:
            keys = {k for k, value in entries[name].items() if value}
            if label.startswith("credentials-") and "authToken" not in keys:
                required.update({"email", "password"})
        else:
            # Externally provisioned Secrets can stay outside secrets.yaml.
            # Existing Headless replicas may already have a saved session.
            output = kubectl("get", "secret", name, "--ignore-not-found", "-o",
                             "go-template={{range $k,$v := .data}}{{if $v}}{{$k}} {{end}}{{end}}",
                             error=f"Cannot check the {label} Secret in docker-desktop/mcp.")
            keys = set(output.decode().split())
        if not keys or required - keys:
            sys.exit(f"Missing or incomplete Secret for volume {label}. "
                     "Check secrets.yaml against the configured Secret name and required keys.")


def sync_secrets(volumes):
    entries = local_secrets()
    if ACCESS in entries:
        sys.exit("Writer access is managed separately. Remove its entry from secrets.yaml.")
    check_mounts(volumes, entries)
    if not entries:
        return
    if not kubectl("get", "namespace", "mcp", "--ignore-not-found", "-o", "name",
                   error="Cannot check namespace mcp on docker-desktop."):
        kubectl("create", "namespace", "mcp", error="Cannot create namespace mcp.")

    # Own only credential fields, never arbitrary metadata or other resource kinds.
    items = [{"apiVersion": "v1", "kind": "Secret", "type": "Opaque",
              "metadata": {"name": name, "namespace": "mcp"}, "data": data}
             for name, data in entries.items()]
    payload = json.dumps({"apiVersion": "v1", "kind": "List", "items": items}).encode()
    args = ["apply", "--server-side", "--field-manager=obsidian-mcp-deploy",
            "--force-conflicts", "-f", "-"]
    kubectl(*args, "--dry-run=server", payload=payload,
            error="Secret validation failed. Check secrets.yaml and permissions in docker-desktop/mcp.")
    kubectl(*args, payload=payload, error="Secret sync failed. Check mcp permissions and retry.")
    print(f"Synced {len(items)} Secrets in mcp.")


ACCESS = "obsidian-mcp-writer-access"
READER = "obsidian-reader-mcp"
WRITER = "obsidian-writer-mcp"
LEGACY = "obsidian-mcp"


def configure_access():
    """Only the planner token goes to Docker. Neither secret enters Helm values."""
    existing = kubectl("get", "secret", ACCESS, "--ignore-not-found", "-o", "json",
                       error="Cannot check planner access.")
    if not existing:
        data = {key: secrets.token_hex(32) for key in ("verification", "token")}
        secret = {"apiVersion":"v1", "kind":"Secret", "metadata":{"name":ACCESS},
                  "type":"Opaque", "stringData":data}
        kubectl("create", "-f", "-", payload=json.dumps(secret).encode(),
                error="Cannot provision writer access. Check namespace mcp.")
        token = data["token"].encode()
    else:
        try:
            fields = json.loads(existing)["data"]
            token, key = (base64.b64decode(fields[k], validate=True) for k in ("token", "verification"))
            if token == key or any(len(v)!=64 or not all(c in b"0123456789abcdef" for c in v)
                                   for v in (token,key)):
                raise ValueError
        except (KeyError, ValueError, TypeError):
            sys.exit("Invalid writer access Secret.")
    if subprocess.run(["docker", "mcp", "secret", "set", "obsidian-writer-mcp.token"],
                      input=token, capture_output=True).returncode:
        sys.exit("Cannot configure the planner token in Docker Desktop.")


def volumes_for(name):
    raw = kubectl("get", "deployment", name, "--ignore-not-found", "-o",
                  "jsonpath={.spec.template.spec.volumes}", error="Cannot inspect volume bindings.")
    return json.loads(raw or b"[]")


def stop_legacy(volumes):
    previous = volumes_for(LEGACY)
    if not previous:
        return False

    def bindings(items):
        return {(v["name"].split("-")[0], v["persistentVolumeClaim"]["claimName"])
                for v in items if "persistentVolumeClaim" in v}

    if bindings(previous) - bindings(volumes):
        sys.exit("Retained volumes would be disconnected or repurposed. Pin existing claims before migrating.")
    owner = kubectl("get", "deployment", LEGACY, "-o",
                    'go-template={{index .metadata.annotations "meta.helm.sh/release-name"}}',
                    error="Cannot verify Helm release ownership.")
    if owner != LEGACY.encode():
        sys.exit("Cannot migrate a Deployment outside the obsidian-mcp Helm release.")
    kubectl("scale", "deployment/"+LEGACY, "--replicas=0", error="Cannot stop legacy deployment.")
    kubectl("wait", "--for=delete", "pod", "-l", "app.kubernetes.io/instance="+LEGACY,
            "--timeout=180s", error="Cannot confirm old replica shutdown.")
    return True


def displaced_readers(volumes):
    """Count old private replicas absent from every new mount, even after reordering."""
    previous = volumes_for(READER) or volumes_for(LEGACY)
    readers = {v["persistentVolumeClaim"]["claimName"] for v in previous
               if v["name"].startswith("private-") and "persistentVolumeClaim" in v}
    mounted = {v["persistentVolumeClaim"]["claimName"] for v in volumes if "persistentVolumeClaim" in v}
    return len(readers - mounted)


def build(name, path, *options):
    tag = name + ":local"
    if name == READER:
        # Keep the original local tag for Compose and synthetic fixtures.
        options = (*options, "-t", "obsidian-mcp:local")
    subprocess.run([*DOCKER, "build", "-t", tag, *options, path], check=True)
    digest = subprocess.check_output(
        [*DOCKER, "image", "inspect", "--format", "{{.Id}}", tag], text=True
    ).strip()
    # Unique tags change the pod template only when the image changes.
    image = name + ":" + digest.removeprefix("sha256:")[:16]
    subprocess.run([*DOCKER, "tag", digest, image], check=True)
    return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-forward", action="store_true", help="Let the tunnel worker manage the loopback forwards")
    parser.add_argument("--secrets-only", action="store_true",
                        help="Sync secrets.yaml without building, upgrading Helm or restarting the forward")
    args = parser.parse_args()
    if args.secrets_only:
        if not SECRETS.is_file():
            sys.exit("Prepare secrets.yaml before rotating credentials.")
        # Check the running release, even if local values contain pending changes.
        volumes = volumes_for(READER) or volumes_for(LEGACY)
        if not volumes:
            sys.exit("Cannot read the running release. Use a full deploy for first install.")
        sync_secrets(volumes + volumes_for(WRITER))
        return
    if not VALUES.is_file():
        sys.exit("Copy charts/obsidian-mcp/values.yaml to values.local.yaml and configure the vaults.")
    cli = helm()
    subprocess.run([cli, "lint", "--strict", CHART, "-f", VALUES], check=True)
    manifest = subprocess.check_output([cli, "template", "obsidian-mcp", CHART, "-n", "mcp",
                                        "-f", VALUES])
    pods = {doc["metadata"]["name"]: doc["spec"]["template"]["spec"]
            for doc in documents(manifest, "the rendered chart") if doc["kind"] == "Deployment"}
    pod = pods[READER]
    volumes = [v for spec in pods.values() for v in spec["volumes"]]
    sync_secrets([v for v in volumes if v["name"] not in {"verification", "planner-token"}])
    if WRITER in pods:
        configure_access()
    retired = displaced_readers(pod["volumes"])
    writer = None
    extra = []
    if pod.get("initContainers"):
        worker = build("obsidian-mcp-headless", ROOT / "tools/headless")
        extra = ["--set-string", f"headlessImage={worker}"]
        if WRITER in pods:
            writer = build(WRITER, ROOT, "--target", "writer",
                           "--build-arg", f"HEADLESS_IMAGE={worker}")
            extra += ["--set-string", f"writerImage={writer}"]
    image = build(READER, ROOT)
    # During a rename automatic rollback could run two owners of an RWO volume
    # on the same node. Stop the old pod first and fail closed on this upgrade.
    migration = stop_legacy(volumes)
    subprocess.run([
        cli, "upgrade", "--install", "obsidian-mcp", CHART,
        "--kube-context", "docker-desktop", "--namespace", "mcp", "--create-namespace",
        "-f", VALUES, "--set-string", f"image={image}", *extra,
        "--wait", "--timeout", "10m", *([] if migration else ["--rollback-on-failure"]),
    ], check=True)
    if retired:
        print(f"Storage cleanup reminder: {retired} previous Headless reader PVC(s) are no longer mounted. "
              "Verify Sync and indexing, then remove only confirmed obsolete reader claims. "
              "See docs/helm-headless.md#changing-replica-storage.")
    planner.install(hashlib.sha256(manifest + writer.encode()).hexdigest() if writer else None)
    if not args.no_forward:
        subprocess.run([sys.executable, ROOT / "tools/forward.py", "start"], check=True)


if __name__ == "__main__":
    main()
