"""Deploy only the shared media API. Existing provider Secrets must be provisioned first."""
import argparse
import json
import subprocess
import sys

import deploy

CHART = deploy.ROOT / "charts/media-service"
OVERRIDES = deploy.ROOT / "media.values.local.yaml"


def export(values):
    """Render only provider settings and Secret references. Never write a profile copy to disk."""
    result = subprocess.run([deploy.helm(), "template", "obsidian-mcp", deploy.CHART,
                             "-f", "-", "--set", "mediaService.export=true",
                             "--show-only", "templates/media-export.yaml"],
                            input=values, capture_output=True)
    if result.returncode:
        sys.exit("Cannot render media profiles. Check the Obsidian chart values.")
    doc, = deploy.documents(result.stdout, "media profiles")
    return json.loads(doc["data"]["values.json"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--standalone", action="store_true",
                        help="Use only media.values.local.yaml, without Obsidian profiles")
    args = parser.parse_args()
    if args.standalone and not OVERRIDES.is_file():
        sys.exit("Prepare media.values.local.yaml.")
    if not args.standalone and not deploy.VALUES.is_file():
        sys.exit("Prepare values.local.yaml or use --standalone.")
    profiles = {} if args.standalone else export(deploy.VALUES.read_bytes())
    payload = json.dumps(profiles).encode()
    files = ["-f", "-"]
    if OVERRIDES.is_file():
        files.extend(["-f", OVERRIDES])
    cli = deploy.helm()
    result = subprocess.run([cli, "template", "media-service", CHART, *files],
                            input=payload, capture_output=True)
    if result.returncode:
        sys.exit("Invalid media service values. Check profiles and provider Secret names.")
    docs = deploy.documents(result.stdout, "media service manifests")
    pod = next(doc for doc in docs if doc["kind"] == "Deployment")["spec"]["template"]["spec"]
    deploy.check_mounts(pod["volumes"], {})
    image = deploy.build("media-service", deploy.ROOT, "--target", "media")
    subprocess.run([cli, "upgrade", "--install", "media-service", CHART,
                    "--kube-context", "docker-desktop", "--namespace", "mcp", "--create-namespace",
                    *files, "--set-string", f"image={image}", "--wait", "--timeout", "10m",
                    "--rollback-on-failure"], input=payload, check=True)


if __name__ == "__main__":
    main()
