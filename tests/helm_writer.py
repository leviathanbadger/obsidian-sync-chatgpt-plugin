"""Opt-in Docker Desktop integration with two simulated Headless clients only."""
from contextlib import ExitStack
import json
from pathlib import Path
import re
import subprocess
import uuid

from helm_sidecars import KUBE, deploy


def main():
    release = "writer-fixture-" + uuid.uuid4().hex[:10]
    helm = [deploy.helm(), "--kube-context", "docker-desktop", "-n", "mcp"]
    reader = deploy.build("obsidian-mcp", deploy.ROOT)
    headless = deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    puller = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")
    subprocess.run([*deploy.DOCKER, "build", "--target", "writer", "--build-arg",
                    f"HEADLESS_IMAGE={headless}", "-t", "obsidian-mcp-writer:sync-test", deploy.ROOT], check=True)
    author = deploy.build("obsidian-writer-fixture", Path(__file__).parent / "writer-headless")
    policy = "/etc/obsidian-mcp/config.yaml"
    writer = "obsidian-writer"

    def execute(role, *args, data=None, fail=False):
        cmd = [*KUBE, "exec", *(["-i"] if data is not None else []),
               "deployment/" + release, "-c", role + "-0", "--", *args]
        result = subprocess.run(cmd, input=data, text=True, capture_output=True, timeout=45)
        assert (result.returncode != 0) == fail, (role, result.stderr[:300])
        return result.stdout.strip()

    with ExitStack() as cleanup:
        for kind, name, spec in [
            ("Secret", release, {"stringData": {"authToken": "session-First",
                "remoteVaultId": "remote-First", "encryptionPassword": "key-First"}}),
            *(("PersistentVolumeClaim", release + suffix, {"spec": {"accessModes": ["ReadWriteOnce"],
               "resources": {"requests": {"storage": "64Mi"}}}}) for suffix in ["-reader", "-author"]),
        ]:
            doc = {"apiVersion": "v1", "kind": kind, "metadata": {"name": name}, **spec}
            subprocess.run([*KUBE, "create", "-f", "-"], input=json.dumps(doc), text=True, check=True)
            cleanup.callback(subprocess.run, [*KUBE, "delete", kind, name, "--timeout=90s"], check=True)
        values = {"image": reader, "writerImage": author, "headlessImage": puller,
                  "redis": {"enabled": False}, "vaults": [{"name": "First",
                  "headless": {"secretName": release, "claimName": release + "-reader"},
                  "writes": {"enabled": True, "claimName": release + "-author",
                             "allowedProperties": ["status"],
                             "verificationWaitSeconds": 0, "destinations": ["Plan.md"],
                             "approval": {"refreshIntervalSeconds": 0, "maxPending": 2}}}]}
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        subprocess.run([*KUBE, "rollout", "status", "deployment/" + release, "--timeout=110s"], check=True)
        execute("planner", "test", "!", "-e", "/credentials")
        execute("planner", "test", "!", "-w", "/private/replica")
        execute("planner", writer, "refresh", policy, fail=True)
        execute("author", "node", "-e", "require('fs').writeFileSync('/tmp/remote','## Tasks\\n')")
        execute("author", writer, "refresh", policy)
        revision = execute("planner", writer, "revision", policy, "Plan.md")
        request = {"vault": "First", "destination": {"path": "Plan.md", "revision": revision},
                   "idempotency_key": "test", "operations": [
                       {"op": "set_property", "id": "state", "key": "status", "value": "done"}]}
        denied = dict(request, idempotency_key="blocked", operations=[
            {"op": "add_tag", "id": "tag", "tag": "pending"}])
        execute("planner", writer, "queue", policy, data=json.dumps(denied), fail=True)
        proposal = execute("planner", writer, "queue", policy, data=json.dumps(request))
        assert re.fullmatch(r"[0-9a-f]{64}\.[0-9a-f-]{36}", proposal)
        execute("author", writer, "refresh", policy)
        assert json.loads(execute("author", writer, "pending", policy))["pending"][0]["proposal_id"] == proposal
        result = execute("author", "script", "-qec", f"{writer} review {policy} {proposal}",
                         "/dev/null", data="APPROVE\n")
        assert "Published" in result
        assert execute("author", "cat", "/tmp/remote") == "---\nstatus: done\n---\n## Tasks"
        # The simulated puller has a different export. Never infer confirmation.
        execute("author", writer, "verify-sync", policy, proposal, fail=True)
        execute("author", writer, "refresh", policy, fail=True)
        print("Separate planner and author, exact approval and pending verification passed.")


if __name__ == "__main__":
    main()
