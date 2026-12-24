"""Opt-in Docker Desktop integration with two simulated Headless clients only."""
from contextlib import ExitStack
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
import uuid
import hmac

from helm_sidecars import KUBE, deploy, start_origin, fixture_png
import planner
import deploy_media
import migrate_media_cache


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
    api = release + "-api"
    image = deploy.build("media-fixture", deploy.ROOT, "--target", "media")
    reader = deploy.build("obsidian-mcp", deploy.ROOT)
    headless = deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    puller = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")
    subprocess.run([*deploy.DOCKER, "build", "--target", "writer", "--build-arg",
                    f"HEADLESS_IMAGE={headless}", "-t", "obsidian-mcp-writer:sync-test", deploy.ROOT], check=True)
    author = deploy.build("obsidian-writer-fixture", Path(__file__).parent / "writer-headless")
    policy = "/etc/obsidian-mcp/config.yaml"
    writer = "obsidian-writer-mcp"

    def execute(role, *args, data=None, fail=False):
        deployment = {"api":api, "redis":release+"-redis", "planner":release+"-writer","author":release+"-writer"}.get(role, release)
        if role == "redis" and args[0] == "redis-cli":
            args = (*migrate_media_cache.REDIS_CLI, *args[1:])
        if role == "planner":
            args = ("env", "VAULT=First", *args)
        cmd = [*KUBE, "exec", *(["-i"] if data is not None else []),
               "deployment/" + deployment, "-c",
               role if role in ("api", "redis", "reader", "planner") else role + "-0", "--", *args]
        result = subprocess.run(cmd, input=data, encoding='utf-8', capture_output=True, timeout=45)
        assert (result.returncode != 0) == fail, (role, result.stderr[:300])
        return result.stdout.strip()

    with ExitStack() as cleanup:
        for kind, name, spec in [
            *(("Secret", release + "-" + name, {"stringData": {"apiKey": "fixture-only"}})
              for name in ("gemini", "youtube", "openai")),
            ("Secret", release+"-writer-access", {"stringData": {"token":"a"*64,"verification":"b"*64}}),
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
                  "writes": {"enabled": True, "storage": "64Mi", "attachmentStaging": True,
                             "mediaReview": {"images": True, "videos": True, "allowRemoteImages": True},
                             "allowedProperties": ["status"],
                             "verificationWaitSeconds": 0, "destinations": ["Plan.md"],
                             "exclusions": ["Art/Restricted.PNG"],
                             "moderation": {"enabled": True, "videoDescriptions": True},
                             "approval": {"mode":"conditional", "simulate":True,
                                          "conditional":{"default":"automatic","rules":[]},
                                          "refreshIntervalSeconds": 0, "maxPending": 2}}}]}
        values["mediaService"] = {"endpoint": "http://" + api + ":8080"}
        exported = deploy_media.export(json.dumps(values).encode())
        profile, = exported["profiles"]
        assert "remoteImages" not in str(exported) and "headless" not in str(exported)
        exported["profiles"]["gallery"] = {"image": {"provider": "openai"}}
        # All providers are blocked on cache misses, including fixture mistakes.
        exported["limits"] = dict(images=0, videos=0, metadata=0, moderation=0, classifiers=0)
        exported.update(image=image, storage="64Mi")
        subprocess.run([*helm, "install", api, deploy_media.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(exported), text=True, check=True)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", api + "-data", "--timeout=90s"], check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", api, "--wait"], check=True)
        subprocess.run([*KUBE, "rollout", "status", "deployment/" + api, "--timeout=100s"], check=True)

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
        subprocess.run([*KUBE, "rollout", "status", "deployment/"+release+"-writer", "--timeout=110s"], check=True)

        def post(role, url, body, headers):
            script = """
            const req=JSON.parse(require('fs').readFileSync(0,'utf8'));
            fetch(req.url,{method:'POST',body:req.body,headers:req.headers})
              .then(async r=>console.log(JSON.stringify([r.status,await r.text()])));
            """
            return json.loads(execute(role, "node", "-e", script,
                data=json.dumps(dict(url=url,body=body,headers=headers))))

        def verify(path="Notes/Example.md", since=0, key=b"b"*64):
            body=json.dumps(dict(vault="First", path=path, nonce="0"*64, since=since,
                revision="sha256:"+hashlib.sha256(b"Synthetic First").hexdigest()))
            def sign(prefix):
                return base64.b64encode(hmac.digest(key,(prefix+body).encode(),"sha256")).decode()
            status,response=post("author", f"http://{release}-verification:9092/v1/verify",
                                 body, {"x-verification":sign("request:")})
            if status==200:
                assert response==sign("confirmed:")
            return status

        assert verify(key=b"x"*64)==401
        assert verify(since=9999999999)==409
        assert verify(path="../Notes/Example.md")==409
        assert verify()==200
        execute("author","test","!","-e","/run/planner")
        for folder in ["/run/verify", "/credentials", "/run/obsidian-openai", "/run/obsidian-gemini", "/run/obsidian-cache"]:
            execute("planner", "test", "!", "-e", folder)
        for folder in ["/private", "/vaults", "/credentials"]:
            execute("api", "test", "!", "-e", folder)
        for role in ("reader", "planner", "author"):
            for path in ("/keys", "/run/obsidian-review", "/run/obsidian-openai"):
                execute(role, "test", "!", "-e", path)

        def http(route, data=None):
            args = ["wget", "-qO-"]
            if data is not None:
                args += ["--header=Content-Type: application/json", "--post-data=" + json.dumps(data)]
            return execute("redis", *args, f"http://{api}:8080/" + route)

        assert "/v1/images/analyze:" in http("openapi.yaml")
        assert set(json.loads(http("v1/profiles"))) == {profile, "gallery"}
        picture = dict(profile="gallery", max_wait_seconds=5,
                       input=dict(type="image", mime="image/png", base64=PNG))
        result = json.loads(http("v1/images/metadata", picture))
        assert result["result"]["image"]["width"] == 1
        assert json.loads(http("v1/jobs/" + result["id"])) == result
        assert json.loads(http("v1/images/analyze", picture))["result"]["reason"] == "daily_limit"
        assert "media_" in http("metrics")
        print("Generic gallery client inspected bytes, retrieved a job and hit its zero budget.")

        # Migrate legacy media only. Do not copy pending jobs or unrelated records.
        def seed(key, value):
            assert execute("redis", "redis-cli", "-s", "/run/obsidian-cache/redis.sock",
                           "SET", key, "ready:" + value) == "OK"
            assert migrate_media_cache.migrate(True, release+"-redis", api)[1] == 1

        execute("redis", "redis-cli", "-s", "/run/obsidian-cache/redis.sock",
                "MSET", "comment:test", "private", cache_key(b"busy"), "pending:lease")
        assert migrate_media_cache.migrate(False, release+"-redis", api) == (0, 0)
        mock = "daily:" + cache_key(b"legacy-count")
        old = ("redis", "redis-cli", "-s", "/run/obsidian-cache/redis.sock")
        execute(*old, "SET", mock, "3", "EX", "300")
        expiry = execute(*old, "PEXPIRETIME", mock)
        assert migrate_media_cache.migrate(False, release+"-redis", api) == (1, 0)
        assert migrate_media_cache.migrate(True, release+"-redis", api) == (1, 1)
        assert migrate_media_cache.migrate(True, release+"-redis", api) == (1, 0)
        new = "/socket/redis.sock"
        assert migrate_media_cache.redis(api, new, "PEXPIRETIME", mock).decode() == expiry
        assert migrate_media_cache.redis(api, new, "GET", mock) == b"3"
        assert migrate_media_cache.redis(api, new, "EXISTS", "comment:test") == b"0"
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
        execute("planner", "test", "!", "-w", "/workspaces/0/replica")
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
        print("Verified migrated analysis results over HTTP before human review.")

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
        def rpc(method, params, token="a"*64):
            return post("planner","http://127.0.0.1:8766/mcp",
                        json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)),
                        {"authorization":"Bearer "+token, "content-type":"application/json",
                         "accept":"application/json, text/event-stream"})

        assert rpc("tools/list", {}, "wrong")[0]==401
        status, raw=rpc("tools/list", {})
        assert status==200, raw
        page=json.loads(raw)["result"]
        assert {t["name"] for t in page["tools"]} == planner.NAMES
        assert all("vault" in t["inputSchema"]["required"] for t in page["tools"])
        for name,vault in [("get_edit_policy","Unknown"),("preview_undo","First"),
                           ("list_blocks","First"),("rebase_edits","First")]:
            result=json.loads(rpc("tools/call",dict(name=name,arguments={"vault":vault}))[1])
            assert "error" in result or result["result"]["isError"]

        def call(tool, **kwargs):
            response=json.loads(rpc("tools/call",dict(name=tool,arguments={"vault":"First",**kwargs}))[1])
            assert "result" in response and not response["result"].get("isError"), response
            return response["result"]["structuredContent"]

        policy_info = call("get_edit_policy")
        assert policy_info["attachment_staging"]
        assert call("list_staged_attachments")["attachments"] == []
        assert policy_info["approval_mode"] == "conditional"
        assert any(line.startswith("copy_task(") for line in policy_info["operation_guide"])
        assert not any(line.startswith("patch(") for line in policy_info["operation_guide"])
        assert call("list_edit_blocks", path="Plan.md")["revision"] == revision
        assert call("get_note_properties", path="Plan.md")["properties"] == {}
        assert not call("check_edit_conflicts", **request)["conflicts"]
        selection = r'jsonpath={range .spec.template.spec.containers[*]}{.name}{"\t"}{.env[?(@.name=="VAULT")].value}{"\n"}{end}'
        names = subprocess.check_output([*KUBE, "get", "deployment", release+"-writer", "-o", selection], text=True)
        assert "author-0\tFirst" in names.splitlines()

        def desktop(kind, **params):
            query = json.dumps({"vault": "First", "action": {"kind": kind, **params}})
            return json.loads(execute("author", writer, "desktop-review", policy, data=query))

        execute("planner", writer, "desktop-review", policy, data="{}", fail=True)
        execute("author", writer, "desktop-review", policy,
                data='{"vault":"Wrong","action":{"kind":"list"}}', fail=True)
        feed_token = planner.feed_key(b"a"*64).decode()

        def feed(token=feed_token, route="edit-changes", **kwargs):
            return post("planner", "http://127.0.0.1:8766/" + route,
                        json.dumps({"vault": "First", **kwargs}),
                        {"authorization": "Bearer " + token, "content-type": "application/json"})

        assert rpc("tools/list", {}, feed_token)[0] == 401
        assert feed("wrong")[0] == 401 and feed(vault="Unknown")[0] == 403
        assert feed(cursor="expired")[0] == 409
        assert feed("wrong", route="attachment-changes")[0] == 401
        attachment_baseline = call("list_attachment_changes")
        assert json.loads(feed(route="attachment-changes")[1]) == attachment_baseline
        assert feed(cursor=attachment_baseline["next_cursor"])[0] == 409
        baseline = call("list_edit_changes")
        assert baseline["baseline"] and json.loads(feed()[1]) == baseline
        preview = call("preview_edits", client_reference="workflow-1", **request)
        assert preview["client_reference"] == "workflow-1"
        assert preview["approval_preview"]["simulation"] and preview["approval_preview"]["would_auto_approve"]
        for tool in page["tools"]:
            if tool["name"] in ("preview_edits", "check_edit_conflicts"):
                assert "client_reference" in tool["inputSchema"]["properties"]
                assert "patch" not in json.dumps(tool["inputSchema"])
                item = tool["inputSchema"]["properties"]["operations"]["items"]
                assert item["type"] == "object" and "oneOf" not in item
                assert "destination" not in tool["inputSchema"]["required"]
                assert all(item["properties"][field]["type"] == "string" for field in ("path", "revision"))
                assert "copy_task" in item["properties"]["op"]["enum"]
                assert item["properties"]["target"]["properties"]["block_ref"]["type"] == "string"
        proposal = preview["proposal_id"]
        queued = call("apply_edits", proposal_id=proposal)
        assert queued["status"] == "awaiting_approval"
        assert queued["approval_history"][-1]["simulation"] and queued["approval_history"][-1]["would_auto_approve"]
        assert call("list_edit_queue")["pending"][0]["proposal_id"] == proposal
        assert call("get_edit_status", proposal_id=proposal)["status"] == "awaiting_approval"
        assert execute("author", "cat", "/tmp/remote") == "## Tasks"
        print("Verified bound planner discovery, preview and manual submission via authenticated HTTP.")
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
        changes = call("list_edit_changes", cursor=baseline["next_cursor"])
        assert json.loads(feed(cursor=baseline["next_cursor"])[1]) == changes
        rows = changes["changes"]
        assert all(row["proposal_id"] == proposal and row["client_reference"] == "workflow-1" for row in rows)
        assert [row["status"] for row in rows] == ["preview", "awaiting_approval", "saving", "publishing", "published"]
        print("Read-only edit feed matches MCP across planner and author transitions.")
        print("Desktop approval rejected stale versions and published the exact reviewed change.")
        assert execute("author", "cat", "/tmp/remote") == "---\nstatus: done\n---\n## Tasks"
        # The simulated puller has a different export. Never infer confirmation.
        execute("author", writer, "verify-sync", policy, proposal, fail=True)
        execute("author", writer, "refresh", policy, fail=True)
        print("Separate planner and author, exact approval and pending verification passed.")


if __name__ == "__main__":
    main()
