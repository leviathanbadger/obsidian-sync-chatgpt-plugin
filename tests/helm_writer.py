"""Opt-in Docker Desktop integration with two simulated Headless clients only."""
from contextlib import ExitStack
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
import uuid
from tempfile import TemporaryDirectory
from unittest.mock import patch

from helm_sidecars import KUBE, deploy, start_origin, fixture_png
import writer_bridge


PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC"
VIDEO = "abc_123-456"


def cache_key(*parts):
    digest = hashlib.sha256()
    for part in parts:
        digest.update(len(part).to_bytes(8, "big"))
        digest.update(part)
    return "obsidian:result:v1:" + digest.hexdigest()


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
               "deployment/" + release, "-c", role if role == "redis" else role + "-0", "--", *args]
        result = subprocess.run(cmd, input=data, text=True, capture_output=True, timeout=45)
        assert (result.returncode != 0) == fail, (role, result.stderr[:300])
        return result.stdout.strip()

    with ExitStack() as cleanup:
        for kind, name, spec in [
            *(("Secret", release + "-" + name, {"stringData": {"apiKey": "fixture-only"}})
              for name in ("gemini", "youtube", "openai")),
            ("Secret", release, {"stringData": {"authToken": "session-First",
                "remoteVaultId": "remote-First", "encryptionPassword": "key-First"}}),
            ("PersistentVolumeClaim", release + "-cache", {"spec": {"accessModes": ["ReadWriteOnce"],
               "resources": {"requests": {"storage": "64Mi"}}}}),
        ]:
            doc = {"apiVersion": "v1", "kind": kind, "metadata": {"name": name}, **spec}
            subprocess.run([*KUBE, "create", "-f", "-"], input=json.dumps(doc), text=True, check=True)
            cleanup.callback(subprocess.run, [*KUBE, "delete", kind, name, "--timeout=90s"], check=True)
        address = start_origin(release + "-origin", puller, cleanup)
        values = {"image": reader, "writerImage": author, "headlessImage": puller,
                  **{name: {"secretName": release + "-" + name} for name in ("gemini", "youtube", "openai")},
                  "redis": {"enabled": True, "existingClaim": release + "-cache", "maxMemoryMiB": 32},
                  "invalidateImageCacheOnSettingsChange": False,
                  "vaults": [{"name": "First",
                  "remoteImages": [{"origin": "http://images.test:8080", "privateAddress": address}],
                  "imageAnalysis": {"provider": "openai", "maxImagesPerNote": 1},
                  "videoMetadata": ["youtube"],
                  "videoAnalysis": {"provider": "gemini", "model": "gemini-fixture", "prompt": "fixture"},
                  "headless": {"secretName": release, "storage": "64Mi"},
                  "writes": {"enabled": True, "storage": "64Mi",
                             "mediaReview": {"images": True, "videos": True, "allowRemoteImages": True},
                             "allowedProperties": ["status"],
                             "verificationWaitSeconds": 0, "destinations": ["Plan.md"],
                             "moderation": {"enabled": True, "videoDescriptions": True},
                             "approval": {"mode":"conditional", "simulate":True,
                                          "conditional":{"default":"automatic","rules":[]},
                                          "refreshIntervalSeconds": 0, "maxPending": 2}}}]}
        def retained_replicas():
            # Run after Helm uninstall. Clean only the two claims of this unique fixture.
            claims = json.loads(subprocess.check_output([
                *KUBE, "get", "pvc", "-l", "app.kubernetes.io/instance=" + release, "-o", "json"
            ]))["items"]
            roles = set()
            for claim in claims:
                meta = claim["metadata"]
                match = re.fullmatch(re.escape(release) + r"-(reader|author)-[a-f0-9]{20}", meta["name"])
                assert match and meta["annotations"]["meta.helm.sh/release-name"] == release
                roles.add(match[1])
                subprocess.run([*KUBE, "delete", "pvc", meta["name"], "--timeout=90s"], check=True)
            assert roles == {"reader", "author"}
            print("Both generated private claims survived uninstall and were cleaned up.")

        cleanup.callback(retained_replicas)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        subprocess.run([*KUBE, "rollout", "status", "deployment/" + release, "--timeout=110s"], check=True)
        for folder in ["/credentials", "/run/obsidian-openai", "/run/obsidian-gemini", "/run/obsidian-cache"]:
            execute("planner", "test", "!", "-e", folder)
        for folder in ["/private", "/vaults", "/credentials"]:
            execute("reviewer", "test", "!", "-e", folder)
        execute("planner", "test", "-S", "/run/obsidian-review/media.sock")
        execute("author", "test", "!", "-e", "/run/obsidian-review/media.sock")

        # Exercise the real private socket, Redis keys and provider cache paths
        # without real credentials or paid calls.
        def seed(key, value):
            assert execute("redis", "redis-cli", "-s", "/run/obsidian-cache/redis.sock",
                           "SET", key, "ready:" + value) == "OK"

        seed(cache_key(b"image-content", b"First", base64.b64decode(PNG)), "Synthetic image analysis")
        metadata = dict(title="Sample", description="", channel="Fixture", channel_id="example",
                        published_at="", duration="PT30S", tags=[], public_recording=True)
        seed(cache_key(b"compute", b"First", b"video-metadata:v1", b"youtube", VIDEO.encode()),
             json.dumps(metadata))
        seed(cache_key(b"gemini-video:v2", b"First", b"youtube", b"gemini-fixture", b"AUTO", b"fixture",
                       (8192).to_bytes(4, "big"), (30).to_bytes(4, "big"), VIDEO.encode()),
             json.dumps({"description": "Synthetic video analysis"}))
        options = {"enabled": True, "provider":"openai","model":"omni-moderation-latest",
                   "categories":[], "images":False,"videoDescriptions":True,
                   "insertedText":False,"classifier":None}
        fingerprint = b"sha256:" + hashlib.sha256(json.dumps(options, separators=(",", ":")).encode()).hexdigest().encode()
        seed(cache_key(b"moderation:v1", b"First", fingerprint, b'"Synthetic video analysis"'), '["violence"]')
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
        media = dict(request, idempotency_key="media", operations=[
            {"op": "insert_block", "id": "media", "destination": {"kind": "root"},
             "block": {"kind": "paragraph", "text": f"![map](data:image/png;base64,{PNG}) ![](https://youtu.be/{VIDEO})"}}])
        review_id = execute("planner", writer, "queue", policy, data=json.dumps(media))
        review = execute("author", "script", "-qec", f"{writer} review {policy} {review_id}",
                         "/dev/null", data="DENY\n")
        assert "Moderation checked 1 inputs" in review and "violence" in review
        assert "Synthetic video analysis" in review and "Synthetic image analysis" in review, review[:1500]
        print("Verified private socket and both analysis results before human review.")

        seed(cache_key(b"image-content", b"First", fixture_png()), "Verified remote bytes")
        for name in ["redirect", "fake", "ok"]:
            remote = dict(request, idempotency_key="remote-" + name, operations=[
                {"op": "insert_block", "id": "remote", "destination": {"kind": "root"},
                 "block": {"kind": "paragraph", "text": f"![photo](http://images.test:8080/{name}.png)"}}])
            rid = execute("planner", writer, "queue", policy, data=json.dumps(remote), fail=name != "ok")
            if name == "ok":
                result = execute("author", "script", "-qec", f"{writer} review {policy} {rid}",
                                 "/dev/null", data="DENY\n")
                assert "Verified remote bytes" in result and "private network" in result and "128 x 128" in result
        print("Verified remote byte review, private host warning and rejection of redirects and fake images.")

        # An unavailable video must still reach the human with a warning.
        missing = "abc_123-457"
        seed(cache_key(b"compute", b"First", b"video-metadata:v1", b"youtube", missing.encode()), "null")
        unavailable = dict(request, idempotency_key="warning", operations=[
            {"op": "insert_block", "id": "missing", "destination": {"kind": "root"},
             "block": {"kind": "paragraph", "text": f"https://youtu.be/{missing}"}}])
        warning_id = execute("planner", writer, "queue", policy, data=json.dumps(unavailable))
        summary, = json.loads(execute("author", writer, "pending", policy))["pending"]
        assert summary["media_warning"] and summary["status"] == "awaiting_approval"
        warning = execute("author", "script", "-qec", f"{writer} review {policy} {warning_id}",
                          "/dev/null", data="DENY\n")
        assert "WARNING" in warning and "video_unavailable" in warning
        print("Unavailable video surfaced in queue and human review.")
        # Run the actual private stdio transport against this fixture only.
        folder = Path(cleanup.enter_context(TemporaryDirectory()))
        cleanup.enter_context(patch.object(writer_bridge, "ROUTES", folder / "routes.json"))
        cleanup.enter_context(patch.object(writer_bridge, "DEPLOYMENT", "deployment/" + release))
        deployment = json.loads(subprocess.check_output([*KUBE, "get", "deployment", release, "-o", "json"]))
        writer_bridge.install(deployment["spec"]["template"]["spec"]["containers"], author)
        bridge = writer_bridge.Bridge()
        binding = bridge.routes["planner-0"]
        execute("planner", writer, "serve-tunnel", policy, binding.replace(":conditional", ":automatic"),
                data="", fail=True)
        execute("author", writer, "serve-tunnel", policy, binding, data="", fail=True)
        page = {"tools": [{"name": "list_blocks"}]}
        bridge.augment(page)
        assert {t["name"] for t in page["tools"]} == writer_bridge.NAMES | {"list_blocks"}

        def call(tool, **kwargs):
            response = bridge.call(tool, {"vault": "First", **kwargs})
            assert "result" in response and not response["result"].get("isError"), response
            return response["result"]["structuredContent"]

        assert call("get_edit_policy")["approval_mode"] == "conditional"
        assert call("list_edit_blocks", path="Plan.md")["revision"] == revision
        assert call("get_note_properties", path="Plan.md")["properties"] == {}
        assert not call("check_edit_conflicts", **request)["conflicts"]
        selection = r'jsonpath={range .spec.template.spec.containers[*]}{.name}{"\t"}{.env[?(@.name=="VAULT")].value}{"\n"}{end}'
        names = subprocess.check_output([*KUBE, "get", "deployment", release, "-o", selection], text=True)
        assert "author-0\tFirst" in names.splitlines()

        def desktop(kind, **params):
            query = json.dumps({"vault": "First", "action": {"kind": kind, **params}})
            return json.loads(execute("author", writer, "desktop-review", policy, data=query))

        execute("planner", writer, "desktop-review", policy, data="{}", fail=True)
        execute("author", writer, "desktop-review", policy,
                data='{"vault":"Wrong","action":{"kind":"list"}}', fail=True)
        preview = call("preview_edits", **request)
        assert preview["approval_preview"]["simulation"] and preview["approval_preview"]["would_auto_approve"]
        for tool in page["tools"]:
            if tool["name"] in ("preview_edits", "check_edit_conflicts"):
                assert "patch" not in json.dumps(tool["inputSchema"])
        proposal = preview["proposal_id"]
        queued = call("apply_edits", proposal_id=proposal)
        assert queued["status"] == "awaiting_approval"
        assert queued["approval_history"][-1]["simulation"] and queued["approval_history"][-1]["would_auto_approve"]
        assert call("list_edit_queue")["pending"][0]["proposal_id"] == proposal
        assert call("get_edit_status", proposal_id=proposal)["status"] == "awaiting_approval"
        assert execute("author", "cat", "/tmp/remote") == "## Tasks"
        print("Verified bound planner discovery, preview and manual submission via the tunnel adapter.")
        assert re.fullmatch(r"[0-9a-f]{64}\.[0-9a-f-]{36}", proposal)
        execute("author", writer, "refresh", policy)
        assert json.loads(execute("author", writer, "pending", policy))["pending"][0]["proposal_id"] == proposal
        queue = desktop("list")["result"]["pending"]
        assert len(queue) == 1 and queue[0]["proposal_id"] == proposal
        detail = desktop("inspect", proposal_id=proposal)["result"]
        assert detail["path"] == "Plan.md" and "status: done" in detail["receipt"]["preview"]["inserted"]
        version = detail["receipt"]["preview_version"]
        decision = dict(proposal_id=proposal, status="awaiting_approval", decision="approve")
        assert "error" in desktop("decide", **decision, preview_version=version + 1)
        assert execute("author", "cat", "/tmp/remote") == "## Tasks"
        response = desktop("decide", **decision, preview_version=version)
        assert "result" in response, response.get("error")
        result = response["result"]
        assert result["transfer"]["state"] == "published"
        assert not desktop("list")["result"]["pending"]
        print("Desktop approval rejected stale versions and published the exact reviewed change.")
        assert execute("author", "cat", "/tmp/remote") == "---\nstatus: done\n---\n## Tasks"
        # The simulated puller has a different export. Never infer confirmation.
        execute("author", writer, "verify-sync", policy, proposal, fail=True)
        execute("author", writer, "refresh", policy, fail=True)
        print("Separate planner and author, exact approval and pending verification passed.")


if __name__ == "__main__":
    main()
