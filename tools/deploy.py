"""Validate and deploy configured Helm releases to Docker Desktop."""
import argparse
import base64
from dataclasses import dataclass
import hashlib
from io import BytesIO
import json
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.request import urlopen
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import planner

ROOT = Path(__file__).resolve().parents[1]
CHART = ROOT / "charts/obsidian-mcp"
VALUES = ROOT / "values.local.yaml"
MEDIA_VALUES = ROOT / "media.values.local.yaml"
MONITORING_VALUES = ROOT / "monitoring.values.local.yaml"
MEDIA = "media-service"
OBSIDIAN = "obsidian-mcp"
MONITORING = "monitoring"
ORDER = (MEDIA, OBSIDIAN, MONITORING)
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


def sync_secrets(volumes, *, check_only=False):
    entries = local_secrets()
    if REDIS + "-access" in entries:
        sys.exit("Redis access is managed by Helm. Remove its entry from secrets.yaml.")
    if ACCESS in entries:
        sys.exit("Writer access is managed separately. Remove its entry from secrets.yaml.")
    check_mounts(volumes, entries)
    if check_only or not entries:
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
REDIS = OBSIDIAN + "-redis"
READER = "obsidian-reader-mcp"
WRITER = "obsidian-writer-mcp"
LEGACY = OBSIDIAN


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
    return planner.feed_key(token)


def volumes_for(name):
    raw = kubectl("get", "deployment", name, "--ignore-not-found", "-o",
                  "jsonpath={.spec.template.spec.volumes}", error="Cannot inspect volume bindings.")
    return json.loads(raw or b"[]")


def stop_legacy(volumes):
    previous = volumes_for(LEGACY)
    name = LEGACY
    if not previous:
        name = READER
        previous = volumes_for(READER)
        if not any(v["name"] == "redis-data" for v in previous):
            return False
        # Only Redis changes owners. Reader claims may already have been migrated.
        previous = [v for v in previous if v["name"] == "redis-data"]

    def bindings(items):
        return {(v["name"].split("-")[0], v["persistentVolumeClaim"]["claimName"])
                for v in items if "persistentVolumeClaim" in v}

    if bindings(previous) - bindings(volumes):
        sys.exit("Retained volumes would be disconnected or repurposed. Pin existing claims before migrating.")
    owner = kubectl("get", "deployment", name, "-o",
                    'go-template={{index .metadata.annotations "meta.helm.sh/release-name"}}',
                    error="Cannot verify Helm release ownership.")
    if owner != LEGACY.encode():
        sys.exit("Cannot migrate a Deployment outside the obsidian-mcp Helm release.")
    kubectl("scale", "deployment/"+name, "--replicas=0", error="Cannot stop legacy deployment.")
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
    # A concurrent build can replace :local between build and inspect.
    # Tag only the image returned by this invocation of Docker.
    with TemporaryDirectory() as temp:
        output = Path(temp) / "image-id"
        subprocess.run([*DOCKER, "build", "-t", tag, "--iidfile", output, *options, path], check=True)
        digest = output.read_text(encoding="ascii").strip()
    # Unique tags change the pod template only when the image changes.
    image = name + ":" + digest.removeprefix("sha256:")[:16]
    subprocess.run([*DOCKER, "tag", digest, image], check=True)
    return image


def export_media(values):
    """Render only provider settings and Secret references. Never write a profile copy to disk."""
    result = subprocess.run([helm(), "template", "obsidian-mcp", CHART,
                             "-f", "-", "--set", "mediaService.export=true",
                             "--show-only", "templates/media-export.yaml"],
                            input=values, capture_output=True)
    if result.returncode:
        sys.exit("Cannot render media profiles. Check the Obsidian chart values.")
    doc, = documents(result.stdout, "media profiles")
    return json.loads(doc["data"]["values.json"])


@dataclass
class Release:
    name: str
    chart: Path
    files: list
    payload: bytes | None
    manifest: bytes
    pods: dict

    @property
    def volumes(self):
        return [v for pod in self.pods.values() for v in pod["volumes"]]

    def upgrade(self, options=(), *, rollback=True):
        subprocess.run([
            helm(), "upgrade", "--install", self.name, self.chart, "--kube-context", "docker-desktop",
            "--namespace", "mcp", "--create-namespace", *self.files, *options, "--wait",
            "--timeout", "10m", *(["--rollback-on-failure"] if rollback else []),
        ], input=self.payload, check=True)


def prepare(name, *, standalone=False, snapshots=None):
    """Render exactly the layers used for upgrade. Keep derived profiles off disk."""
    chart = ROOT / "charts" / name
    values = {OBSIDIAN: VALUES, MEDIA: MEDIA_VALUES, MONITORING: MONITORING_VALUES}[name]
    # Lint, template and upgrade consume identical in-memory bytes even if
    # the operator edits a local file during a build. The media export must
    # also use the exact reader settings that passed storage/Secret checks.
    if snapshots is None:
        snapshots = {}

    def snapshot(path):
        if path not in snapshots:
            snapshots[path] = path.read_bytes() if path.is_file() else None
        return snapshots[path]

    payload = snapshot(values)
    if payload is None and (name == OBSIDIAN or standalone):
        sys.exit(f"Prepare {values.name} before deploying {name}.")
    if name == MEDIA and not standalone:
        reader = snapshot(VALUES)
        if reader is None:
            sys.exit("Prepare values.local.yaml or use deploy_media.py --standalone.")
        # Helm merges YAML documents in order, like successive -f flags.
        profiles = json.dumps(export_media(reader)).encode()
        payload = b"---\n" + profiles + b"\n---\n" + (payload or b"").removeprefix(b"\xef\xbb\xbf")
    files = ["-f", "-"] if payload is not None else []
    cli = helm()
    subprocess.run([cli, "lint", "--strict", chart, *files], input=payload, check=True)
    manifest = subprocess.check_output([cli, "template", name, chart, "-n", "mcp", *files],
                                       input=payload, stderr=subprocess.DEVNULL)
    pods = {doc["metadata"]["name"]: doc["spec"]["template"]["spec"]
            for doc in documents(manifest, name) if doc["kind"] == "Deployment"}
    expected = {OBSIDIAN: READER, MEDIA: MEDIA, MONITORING: "monitoring-prometheus"}[name]
    if expected not in pods:
        sys.exit(f"Missing expected Deployment for {name}.")
    return Release(name, chart, files, payload, manifest, pods)


def selected(only):
    if only:
        return [only]
    # Existing Obsidian-only installations do not implicitly opt into more services.
    enabled = {OBSIDIAN}
    if MEDIA_VALUES.is_file():
        enabled.add(MEDIA)
    if MONITORING_VALUES.is_file():
        enabled.add(MONITORING)
    return [name for name in ORDER if name in enabled]


def check_storage(releases):
    claims = {}
    for release in releases:
        for workload, pod in release.pods.items():
            for volume in pod["volumes"]:
                if "persistentVolumeClaim" not in volume:
                    continue
                claim = volume["persistentVolumeClaim"]["claimName"]
                if claim in claims:
                    sys.exit("Each deployment requires dedicated persistent volumes.")
                # Writer and Redis have independent selectors in the Obsidian release.
                instance = workload if workload in (WRITER, REDIS) else release.name
                claims[claim] = (instance, volume["name"].split("-")[0])
        if release.name == MONITORING:
            replicas = kubectl("get", "deployment", "obsidian-prometheus", "--ignore-not-found",
                               "-o", "jsonpath={.spec.replicas}", error="Cannot check legacy monitoring.")
            if replicas and replicas != b"0":
                sys.exit("Stop the legacy Prometheus deployment and migrate its storage first. "
                         "See charts/monitoring/README.md.")

    if not claims:
        return
    # An --only upgrade still has to respect the other workloads. A node
    # can mount the same ReadWriteOnce claim in more than one pod.
    owners = kubectl("get", "pods", "-o",
                     'go-template={{range .items}}{{$owner := "unowned"}}{{with .metadata.labels}}'
                     '{{$owner = index . "app.kubernetes.io/instance"}}{{end}}'
                     '{{range .spec.volumes}}{{if .persistentVolumeClaim}}'
                     '{{printf "%v %s %s\\n" $owner .name .persistentVolumeClaim.claimName}}'
                     '{{end}}{{end}}{{end}}', error="Cannot verify live claim use.")
    for line in owners.decode().splitlines():
        instance, volume, claim = line.rsplit(" ", 2)
        if claim not in claims:
            continue
        role = volume.split("-")[0]
        # The legacy combined Deployment also hosted the author PVCs.
        if (instance, role) == (OBSIDIAN, "author"):
            instance = WRITER
        if (instance, volume) == (OBSIDIAN, "redis-data"):
            # stop_legacy confirms ownership and waits for shutdown before the handoff.
            instance = REDIS
        if claims[claim] != (instance, role):
            sys.exit("A requested volume is mounted by another workload or role. "
                     "Stop the previous owner and verify storage before upgrading.")


def deploy_obsidian(release):
    pod = release.pods[READER]
    credential = configure_access() if WRITER in release.pods else None
    retired = displaced_readers(pod["volumes"])
    writer = None
    extra = []
    if pod.get("initContainers"):
        worker = build("obsidian-mcp-headless", ROOT / "tools/headless")
        extra = ["--set-string", f"headlessImage={worker}"]
        if WRITER in release.pods:
            writer = build(WRITER, ROOT, "--target", "writer",
                           "--build-arg", f"HEADLESS_IMAGE={worker}")
            extra += ["--set-string", f"writerImage={writer}"]
    image = build(READER, ROOT)
    # During a rename a rollback could run two owners of a single volume.
    migration = stop_legacy(release.volumes)
    release.upgrade(["--set-string", f"image={image}", *extra], rollback=not migration)
    if retired:
        print(f"Retained {retired} previous Headless reader PVC(s). "
              "Verify Sync and indexing before any cleanup. See docs/helm-headless.md.")
    # Offline Helm renders generate a throwaway Redis password. Keep that
    # random Secret and its checksum out of the Gateway schema fingerprint.
    marker = None
    if writer:
        manifest = b"\n".join(doc for doc in release.manifest.split(b"\n---\n")
                              if b"/templates/redis.yaml\n" not in doc)
        marker = hashlib.sha256(manifest + writer.encode()).hexdigest()
    planner.install(marker, credential)


def deploy_releases(names, *, no_forward=False, standalone=False, check=False, external_secrets=False):
    # Validate every selected chart before changing any release or credential.
    snapshots = {}
    releases = [prepare(name, standalone=standalone and name == MEDIA, snapshots=snapshots)
                for name in names]
    check_storage(releases)
    volumes = [v for release in releases for v in release.volumes
               if v["name"] not in {"verification", "planner-token", "redis-auth"}]
    if external_secrets:
        check_mounts(volumes, {})
    elif OBSIDIAN in names or MEDIA in names:
        sync_secrets(volumes, check_only=check)
    print("Validated " + ", ".join(names), flush=True)
    if check:
        return
    for release in releases:
        if release.name == MEDIA:
            image = build(MEDIA, ROOT, "--target", "media")
            release.upgrade(["--set-string", f"image={image}"])
        elif release.name == OBSIDIAN:
            deploy_obsidian(release)
            if not no_forward:
                subprocess.run([sys.executable, ROOT / "tools/forward.py", "start"], check=True)
        elif release.name == MONITORING:
            pod = release.pods["monitoring-prometheus"]
            dashboard = next((c for c in pod["containers"] if c["name"] == "dashboard"), None)
            options = []
            if dashboard and dashboard["image"] == "monitoring-dashboard:local":
                image = build("monitoring-dashboard", ROOT / "apps/dashboard")
                options = ["--set-string", f"dashboard.image={image}"]
            release.upgrade(options)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-forward", action="store_true", help="Let the tunnel worker manage the loopback forwards")
    parser.add_argument("--check", action="store_true", help="Render charts and check mounts without deploying")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--only", choices=ORDER, help="Deploy one release instead of all configured charts")
    mode.add_argument("--secrets-only", action="store_true",
                      help="Sync secrets.yaml against all running workloads without building or upgrading")
    args = parser.parse_args()
    if args.secrets_only:
        if not SECRETS.is_file():
            sys.exit("Prepare secrets.yaml before rotating credentials.")
        volumes = (volumes_for(READER) or volumes_for(LEGACY)) + volumes_for(WRITER) + volumes_for(MEDIA)
        if not volumes:
            sys.exit("No deployed reader, writer or media service. Use a full deploy for first install.")
        sync_secrets(volumes, check_only=args.check)
        return
    deploy_releases(selected(args.only), no_forward=args.no_forward, check=args.check)


if __name__ == "__main__":
    main()
