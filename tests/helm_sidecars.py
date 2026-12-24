"""Deploy two isolated synthetic Headless clients in mcp without any real secrets."""
from contextlib import ExitStack
import base64
import hashlib
import json
import re
import struct
import zlib
from pathlib import Path
import subprocess
import sys
import time
import uuid

import smoke

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import deploy

KUBE = ["kubectl", "--context", "docker-desktop", "-n", "mcp"]


def verify_startup(release):
    selector = "app.kubernetes.io/instance=" + release
    deadline = time.monotonic() + 60
    while True:
        items = json.loads(smoke.kube("get", "pods", "-l", selector, "-o", "json"))["items"]
        if items:
            status = items[0]["status"]
            workers = status.get("initContainerStatuses", [])
            if workers and "running" in workers[0]["state"]:
                break
        assert time.monotonic() < deadline, "First worker did not start"
        time.sleep(0.5)
    target = "pod/" + items[0]["metadata"]["name"]
    # Hold the first pull through more than one startup probe.
    time.sleep(7)
    status = json.loads(smoke.kube("get", target, "-o", "json"))["status"]
    assert not status["initContainerStatuses"][0]["started"]
    assert "waiting" in status["containerStatuses"][0]["state"]
    assert any(c["type"] == "Ready" and c["status"] == "False" for c in status["conditions"])
    print("Incomplete initial pull kept the pod unready and the reader stopped.", flush=True)
    subprocess.run([*KUBE, "exec", target, "-c", "headless-0", "--", "touch", "/tmp/continue"], check=True)
    subprocess.run([*KUBE, "wait", "--for=condition=Ready", target, "--timeout=90s"], check=True)
    return target


def verify_health(test, call, port, pod, metrics_port):
    worker = [*KUBE, "exec", pod, "-c", "headless-0", "--"]

    def wait_for(predicate, seconds):
        deadline = time.monotonic() + seconds
        while not predicate():
            assert time.monotonic() < deadline, "Health transition timed out"
            time.sleep(0.5)

    def first():
        return call("get_sync_status", vault="First")["structuredContent"]

    def blocked():
        test.check_health(port, ready=False)
        path = "Notes/Example.md"
        for tool, args in [
            ("list_directory", {}), ("read_file", {"path": path}),
            ("read_files", {"paths": [path]}), ("read_daily_note", {"date": "2024-02-29"}),
            ("get_note_info", {"path": path}), ("search_notes", {"query": "Synthetic"}),
            ("find_notes", {"query": "Example"}), ("list_recent_notes", {}),
            ("list_tags", {}), ("list_properties", {}), ("list_tasks", {}), ("list_changes", {}),
            ("resolve_link", {"link": "[[Example]]"}), ("get_links", {"path": path}),
            ("get_backlinks", {"path": path}), ("get_note_context", {"path": path}),
            ("search_notes", {"folder": "Notes", "phrase": "Synthetic"}),
            ("list_daily_notes", {"start_date": "2024-02-28", "end_date": "2024-03-01"}),
            ("read_daily_notes", {"start_date": "2024-02-28", "end_date": "2024-03-01"}),
            ("get_video_metadata", {"path": path, "video_index": 0}),
            ("get_image_description", {"path": path, "image_index": 0}),
            ("get_image_metadata", {"path": "Notes/Test.png"}),
            ("read_image", {"path": "Notes/Test.png"}), ("get_outline", {"path": path}), ("read_section", {"path": path, "start_line": 1}),
        ]:
            result = call(tool, vault="First", **args)
            assert result["isError"] and "temporarily unavailable" in str(result["content"])
        assert call("search_notes", query="Synthetic")["isError"]
        assert call("search_notes", query="Synthetic", vault="Second")["structuredContent"]["results"]
        assert call("read_file", path=path, vault="Second")["structuredContent"]["content"]
        assert call("resolve_link", vault="Second", link="[[Example]]")["structuredContent"]["path"] == path
        assert call("get_note_context", vault="Second", path=path)["structuredContent"]["excerpt"]
        assert call("get_index_status", vault="First")["structuredContent"]
        metrics = smoke.scrape(metrics_port)
        assert 'obsidian_mcp_vault_ready{vault="1"} 0' in metrics
        assert 'obsidian_mcp_vault_ready{vault="2"} 1' in metrics
        assert 'obsidian_mcp_tool_calls_total{result="error",tool="read_file",vault="1"}' in metrics
        assert 'obsidian_mcp_tool_calls_total{result="success",tool="read_file",vault="2"}' in metrics
        assert not any(s in metrics for s in ["First", "Second", "Notes/Example", "Synthetic"])

    test.check_health(port)
    assert first()["ready"]
    subprocess.run([*worker, "rm", "/tmp/continue"], check=True)
    wait_for(lambda: first()["state"] == "syncing", 45)
    assert first()["ready"]
    test.check_health(port)
    assert call("read_file", vault="First", path="Notes/Example.md")["structuredContent"]["content"]
    print("Routine pull kept the confirmed export available.", flush=True)
    subprocess.run([*worker, "touch", "/tmp/offline"], check=True)
    # A same-size edit leaves both file count and length intact.
    subprocess.run([*worker, "node", "-e",
                    "require('fs').writeFileSync('/export/Notes/Example.md','Incorrect First')"], check=True)
    wait_for(lambda: not first()["ready"], 12)
    assert first()["state"] == "syncing"
    blocked()
    subprocess.run([*worker, "touch", "/tmp/continue"], check=True)
    wait_for(lambda: first()["state"] == "error", 45)
    subprocess.run([*worker, "rm", "/tmp/offline"], check=True)
    subprocess.run([*KUBE, "wait", "--for=condition=Ready=false", pod, "--timeout=15s"], check=True)
    blocked()

    def sidecar_unready():
        status = json.loads(smoke.kube("get", pod, "-o", "json"))["status"]
        return not next(c for c in status["initContainerStatuses"] if c["name"] == "headless-0")["ready"]

    # The reader and sidecar are probed on independent schedules.
    wait_for(sidecar_unready, 15)
    print("Index mismatch and failed pull blocked reads while diagnostics and healthy scopes worked.", flush=True)
    subprocess.run([*KUBE, "wait", "--for=condition=Ready", pod, "--timeout=110s"], check=True)
    test.check_health(port)
    assert first()["ready"]
    status = json.loads(smoke.kube("get", pod, "-o", "json"))["status"]
    assert all(c["restartCount"] == 0 for c in status["initContainerStatuses"] + status["containerStatuses"])
    assert call("read_file", vault="First", path="Notes/Example.md")["structuredContent"]["content"] == "Synthetic First"
    print("Recovered after retry with zero restarts.")


def validate_chart(cli, vaults):
    def render(entries, *, kube_version=None, **values):
        version = ["--kube-version", kube_version] if kube_version else []
        return subprocess.run(
            [cli, "template", "fixture", deploy.CHART, *version, "-f", "-"], encoding="utf-8",
            input=json.dumps({"vaults": entries, **values}), capture_output=True,
        ).returncode

    def replica_manifest(entries, release="fixture"):
        return subprocess.check_output(
            [cli, "template", release, deploy.CHART, "-f", "-"], encoding="utf-8",
            input=json.dumps({"vaults": entries, "redis": {"enabled": False}}))

    def storage_names(manifest):
        names = re.findall(r'^  name: "([^"]+-(?:reader|author)-[0-9a-f]{20})"$', manifest, re.M)
        assert len(names) == len(set(names)) == manifest.count("kind: PersistentVolumeClaim")
        assert len(names) == manifest.count("helm.sh/resource-policy: keep")
        assert all(len(name) <= 63 and manifest.count(f'claimName: "{name}"') == 1 for name in names)
        return set(names)

    managed = {"name": "A Test Vault", "headless": {"secretName": "test-sync"},
               "writes": {"enabled": True, "destinations": ["Plan.md"]}}
    other = {"name": "Other", "headless": {"secretName": "other-sync", "storage": "512Mi"},
             "writes": {"enabled": False}}
    manifest = replica_manifest([managed, other])
    names = storage_names(manifest)
    assert len(names) == 3 and all(f'storage: "{s}"' in manifest for s in ["2Gi", "4Gi", "512Mi"])
    assert not any("test" in name or "other" in name for name in names)
    assert names == storage_names(replica_manifest([other, managed]))
    assert names.isdisjoint(storage_names(replica_manifest([managed, other], "x" * 53)))
    reader, = storage_names(replica_manifest([dict(managed, writes={"enabled": False})]))
    assert reader in names
    assert render([dict(managed, writes=dict(managed["writes"], claimName=reader))]) != 0
    assert render([managed], redis={"existingClaim": reader}) != 0
    for role in ("writes", "headless"):
        override = dict(managed, **{role: dict(managed[role], claimName="external-claim")})
        mixed = replica_manifest([override])
        assert len(storage_names(mixed)) == 1 and 'claimName: "external-claim"' in mixed
        for bad in [{"storage": "0Gi"}, {"storage": 2}, {"claimName": ""},
                    {"storage": "2Gi", "claimName": "external-claim"}]:
            assert render([dict(managed, **{role: {**managed[role], **bad}})]) != 0
    sized = replica_manifest([dict(managed, writes=dict(managed["writes"], storage="5Gi"))])
    assert 'storage: "5Gi"' in sized and '"storage":' not in sized
    assert not storage_names(replica_manifest(vaults))
    desktop = [{"name": "Example", "hostPath": "/tmp/example"}]
    assert not storage_names(replica_manifest(desktop))
    origin = {"origin": "https://images.example.org"}
    remote = [dict(desktop[0], remoteImages=[origin])]
    assert render(remote, redis={"enabled": False}, kube_version="1.28.0") == 0
    for invalid in [[], [origin, origin], [{"origin": "file:///tmp/a"}],
                    [{"origin": "http://user@example.org"}], [dict(origin, privateAddress="127.0.0.1")]]:
        assert render([dict(desktop[0], remoteImages=invalid)]) != 0
    for headless, entries in ((False, desktop), (True, vaults)):
        for redis in (False, True):
            options = {"redis": {"enabled": redis}}
            rejected = render(entries, kube_version="1.28.0", **options) != 0
            assert rejected == (headless or redis), (headless, redis)
            assert render(entries, kube_version="1.29.0", **options) == 0

    first, second = vaults
    assert render(vaults) == 0
    writes = {"enabled": True, "claimName": "private-author", "destinations": ["Plans.md"]}
    def writer_manifest(policy):
        return subprocess.check_output(
            [cli, "template", "fixture", deploy.CHART, "-f", "-"], text=True,
            input=json.dumps({"vaults": [dict(first, writes=policy), second]}))
    disabled = writer_manifest({"enabled": False})
    assert "name: author-0" not in disabled and "OBSIDIAN_WRITER_TUNNEL" not in disabled
    manifest = writer_manifest(writes)
    assert manifest.count("kind: Deployment") == 3
    assert "VERIFY_EXPORT" in manifest and "VERIFY_URL" in manifest
    assert "VERIFY_EXPORT" not in disabled and "writer-access" not in disabled
    assert '"allowPatches":true' in writer_manifest(dict(writes, allowPatches=True))
    for legacy in (True, False):
        assert render([dict(first, writes=dict(writes, tunnel=legacy))]) != 0
    conditional = {"mode":"conditional", "simulate":True, "reapproveAfterRebase":False,
                   "conditional":{"default":"automatic","rules":[{"operations":["remove_task"],"action":"manual"}]}}
    obsolete = {"default": "manual", "rules": [{"action": "automatic", "moderation": {"flagged": False}}]}
    assert render([dict(first, writes=dict(writes, approval=dict(conditional, conditional=obsolete)))]) != 0
    moderated = writer_manifest(dict(writes,approval=conditional,
                                moderation={"enabled":True,"images":True,"insertedText":True}))
    assert "conditional" in moderated
    assert "reviewer-0" not in moderated and "/run/obsidian-openai" not in moderated
    assert "mediaService:" in moderated and "openaiApiKeyFile:" not in moderated and "imageAnalysis:" not in moderated
    for bad in ({"enabled":True},{"enabled":True,"videoDescriptions":True},{"categories":["made-up"]}):
        assert render([dict(first,writes=dict(writes,moderation=bad))])!=0
    assert '"allowedProperties"' not in manifest
    for names in ([], ["tags", "status", "review"]):
        expected = json.dumps(names, separators=(",", ":"))
        assert '"allowedProperties":' + expected in writer_manifest({**writes, "allowedProperties": names})
    for bad in (["*"], ["tag"], ["stat?s"], ["aliases", "aliases"], "status", [False]):
        assert render([dict(first, writes={**writes, "allowedProperties": bad})]) != 0, bad
    assert "reviewer-0" not in manifest and "obsidian-review" not in manifest
    for bad in [{"allowRemoteImages": True}, {"images": True, "allowRemoteImages": True}, {"videos": True}, {"images": True}, {"images": "yes"}, {"unknown": True}]:
        assert render([dict(first, writes={**writes, "mediaReview": bad})]) != 0
    auto = writer_manifest({**writes, "approval": {"mode": "automatic", "expirationHours": 0,
                           "maxPending": 3, "historyRetentionDays": 7, "refreshIntervalSeconds": 30}})
    assert '"mode":"automatic"' in auto and '"worker"' in auto
    for bad in [{"mode":"conditional"}, {"maxPending":0}, {"historyRetentionDays":-1},
                {"expirationHours": -1}, {"refreshIntervalSeconds":1}, {"autoApprove":True}]:
        assert render([dict(first, writes={**writes, "approval":bad})]) != 0, bad
    assert "writes:" in manifest and "name: author-0" in manifest
    scoped = writer_manifest({**writes, "destinations": ["**/*.md", "Daily/????.md"],
                              "sources": ["Reference/**"], "exclusions": ["Templates/**", "**/Draft*.md"],
                              "excludeTemplates": False})
    assert '"excludeTemplates":false' in scoped and '"**/*.md"' in scoped
    planner = manifest.split("- name: planner", 1)[1].split("      volumes:", 1)[0]
    assert "/credentials" not in planner and "subPath: journal" in planner
    assert "subPath: replica" in planner and "readOnly: true" in planner.split("subPath: replica")[1]
    assert render([dict(desktop[0], writes=writes)]) != 0
    for extra in [{"claimName": first["headless"]["claimName"]}, {"claimName": "fixture-redis"},
                  {"destinations": []}, {"headingLevels": [3, 2]}, {"autoApprove": True},
                  {"verificationWaitSeconds": 121}, {"sources": ["**/.hidden/*.md"]},
                  {"exclusions": ["../a.md"]}, {"excludeTemplates": "false"}] + [
                      {"destinations": [path]} for path in
                      ["../Note.md", ".obsidian/x.md", "/Note.md", "Templates/Note.md", "AUX.md",
                       "a/b/../note.md", "a/**b.md", "a/**/../*.md", "Note.txt"]]:
        assert render([dict(first, writes={**writes, **extra})]) != 0, extra
    videos = [dict(first, videoMetadata=["youtube"]), second]
    assert render(videos) == 0
    assert render(videos, redis={"enabled": False}) == 0
    assert render(videos, youtube={"secretName": second["headless"]["secretName"]}) != 0
    assert render(videos, youtube={"secretName": "obsidian-mcp-openai"}) != 0
    for invalid in [[], ["unknown"], ["youtube", "youtube"]]:
        assert render([dict(first, videoMetadata=invalid)]) != 0
    gemini = {"provider": "gemini", "maxVideoSecondsPerDay": 1800}
    analyzed = [dict(videos[0], videoAnalysis=gemini), second]
    assert render(analyzed) == 0
    for mode in ["auto", "static", "agentic"]:
        configured = dict(videos[0], videoAnalysis={**gemini, "referenceMode": mode})
        manifest = subprocess.check_output(
            [cli, "template", "fixture", deploy.CHART, "-f", "-"], text=True,
            input=json.dumps({"vaults": [configured]}))
        assert f'"referenceMode":"{mode}"' in manifest
    assert render([dict(first, videoAnalysis=gemini)]) != 0
    assert render(analyzed, redis={"enabled": False}) == 0
    for name in ["obsidian-mcp-openai", "obsidian-mcp-youtube", second["headless"]["secretName"]]:
        assert render(analyzed, gemini={"secretName": name}) != 0
    for invalid in [{}, {"provider": "other"}, {"referenceMode": "unknown"},
                    {"maxVideosPerDay": 0}, {"maxOutputTokens": 8193},
                    {"maxVideoSecondsPerDay": 0}, {"maxVideoSecondsPerDay": 7200001},
                    {"maxDurationSeconds": 7201}, {"prompt": "😀" * 2049}, {"model": "gemini-../host"}]:
        assert render([dict(videos[0], videoAnalysis={**gemini, **invalid} if invalid else {})]) != 0
    analysis = {"provider": "openai"}
    enabled = [dict(first, imageAnalysis=analysis), second]
    assert render(enabled) == 0
    for limit in (0, 1, 1024, 1025):
        entry = dict(first, imageAnalysis={**analysis, "maxImagesPerNote": limit})
        assert (render([entry]) == 0) == (1 <= limit <= 1024)
    assert render(enabled, redis={"enabled": False}) == 0
    assert render(enabled, openai={"secretName": first["headless"]["secretName"]}) != 0
    assert render([dict(first, imageAnalysis={**analysis, "model": "example", "maxCompletionTokens": 4096})]) == 0
    for extra in ({"model": ""}, {"apiKey": "forbidden"}, {"temperature": 0.5}, {"provider": "invalid"},
                  {"model": "\u03bb" * 129}, {"prompt": "\u03bb" * 8193}):
        assert render([dict(first, imageAnalysis={**analysis, **extra})]) != 0
    assert render(vaults, redis={"enabled": False}) == 0
    assert render(vaults, redis={"existingClaim": first["headless"]["claimName"]}) != 0
    assert render(vaults, redis={"maxMemoryMiB": 0}) != 0
    numeric = subprocess.check_output(
        [cli, "template", "123", deploy.CHART, "-f", "-"], text=True,
        input=json.dumps({"vaults": desktop, "redis": {"existingClaim": "true"}}),
    )
    assert 'claimName: "true"' in numeric
    assert 'app.kubernetes.io/instance: "123"' in numeric
    assert 'name: "123"' in numeric
    assert numeric.count('kind: Service\n') == 1 and 'containerPort: 9091' not in numeric
    assert render(desktop, metrics={"enabled": "true"}) != 0
    assert render(desktop, metrics={"enabled": True}, redis={"enabled": False}) == 0
    manifest = subprocess.check_output(
        [cli, "template", "fixture", deploy.CHART, "-f", "-"], text=True,
        input=json.dumps({"vaults": [dict(first, name="Cash$$ $(HOME)")]}),
    )
    assert '- "Cash$$ $(HOME)"' in manifest
    assert 'value: "Cash$$$$ $$(HOME)"' in manifest
    for invalid in [
          [], [dict(first, hostPath="/tmp")], [dict(first, name="../unsafe")],
          [dict(first, name=".hidden")], [dict(first, name="a\nb")], [dict(first, name="a\u0085b")],
        [dict(first, name="CON.txt")], [dict(first, name="LPT²")], [dict(first, name="Notes.")],
        [dict(first, name="OBSIDI~1")], [dict(first, name="A?B")],
        [dict(desktop[0], hostPath="/vaults/../etc")],
        [first, dict(second, name=first["name"])],
        [dict(first, password="test")],
    ]:
        assert render(invalid) != 0
    for key in ("secretName", "claimName"):
        duplicate = {**second["headless"], key: first["headless"][key]}
        assert render([first, dict(second, headless=duplicate)]) != 0
    for layout in ({"folder": "../outside"}, {"folder": ".obsidian"}, {"folder": "/absolute"},
                   {"folder": "a\u007fb"}, {"folder": "Daily/AUX"}, {"folder": "Daily /Notes"},
                   {"format": "YYYY-MM"}, {"format": "DD MMM YYYY"}, {"template": "private"}):
        assert render([dict(first, headless={**first["headless"], "dailyNotes": layout})]) != 0


def fixture_png():
    # A solid red test pattern, without a descriptive filename or alt text.
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 128, 128, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress((b"\0" + b"\xff\0\0" * 128) * 128))
            + chunk(b"IEND", b""))


def start_origin(name, image, cleanup):
    # A separate synthetic pod, no service or host port and no vault mounts.
    program = (Path(__file__).parent / "image-origin.cjs").read_text(encoding="utf-8")
    pod = {"apiVersion": "v1", "kind": "Pod", "metadata": {"name": name}, "spec": {
        "automountServiceAccountToken": False, "restartPolicy": "Never", "terminationGracePeriodSeconds": 1,
        "containers": [{"name": "origin", "image": image, "imagePullPolicy": "Never",
                        "command": ["node", "-e", program, base64.b64encode(fixture_png()).decode()],
                        "readinessProbe": {"tcpSocket": {"port": 8080}, "periodSeconds": 1},
                        "securityContext": {"runAsUser": 1000, "allowPrivilegeEscalation": False,
                                            "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}}}]
    }}
    subprocess.run([*KUBE, "create", "-f", "-"], input=json.dumps(pod), text=True, check=True)
    cleanup.callback(subprocess.run, [*KUBE, "delete", "pod", name, "--timeout=60s"], check=True)
    smoke.kube("wait", "--for=condition=Ready", "pod/" + name, "--timeout=45s")
    return smoke.kube("get", "pod", name, "-o", "jsonpath={.status.podIP}").strip()


def verify_remote_images(call, origin):
    path = "Notes/Images.md"
    def fetch(index, vault="First", **kwargs):
        return call("read_image", vault=vault, path=path, image_index=index, **kwargs)

    assert fetch(0, vault="Second")["isError"]
    assert fetch(0, revision="stale")["isError"]
    assert call("read_image", vault="First", path="http://images.test:8080/ok")["isError"]
    for args in [dict(path="http://images.test:8080/ok"), dict(path=path,image_index=0,revision="stale")]:
        assert call("get_image_metadata", vault="First", **args)["isError"]
    assert not smoke.kube("logs", origin).strip()
    data = fixture_png()
    metadata = call("get_image_metadata", vault="First",path=path,image_index=0)["structuredContent"]
    assert metadata == dict(format="png",mime_type="image/png",width=128,height=128,
                            size_bytes=len(data),sha256=hashlib.sha256(data).hexdigest())
    for _ in range(2):
        result = fetch(0)
        assert not result.get("isError"), result["content"][0].get("text")
        block, = result["content"]
        assert block["mimeType"] == "image/png" and base64.b64decode(block["data"]) == fixture_png()
        assert len(fetch(0, mode="preview")["content"]) == 2
        for index, reason in enumerate(["404", "302", "valid PNG", "valid PNG", "8 MiB", "8 MiB"], 1):
            error = fetch(index)
            assert error.get("isError") and reason in error["content"][0]["text"], (index, error.get("isError"))
            assert "fixture" not in str(error) and "sensitive" not in str(error)
    assert smoke.kube("logs", origin).splitlines() == ["ok", "missing", "redirect", "fake", "wrong", "big", "stream"]
    print("One request per URL across repeated reads, including failures and redirects.", flush=True)


def main():
    cli = deploy.helm()
    release = "obsidian-fixture-" + uuid.uuid4().hex[:10]
    helm = [cli, "--kube-context", "docker-desktop", "-n", "mcp"]
    vaults = []
    for name in ("First", "Second"):
        resource = release + "-" + name.lower()
        vaults.append({"name": name, "headless": {"secretName": resource, "claimName": resource}})
    # The nested layout must come from the simulated remote without a Helm copy.
    validate_chart(cli, vaults)
    reader = deploy.build("obsidian-mcp", deploy.ROOT)
    deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    worker = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")
    with ExitStack() as cleanup:
        origin = release + "-images"
        address = start_origin(origin, worker, cleanup)
        vaults[0]["remoteImages"] = [{"origin": "http://images.test:8080", "privateAddress": address}]
        for vault in vaults:
            resource = vault["headless"]["claimName"]
            for kind, data in [
                ("Secret", {"stringData": {
                    "authToken": "session-" + vault["name"],
                    "remoteVaultId": "remote-" + vault["name"],
                    "encryptionPassword": "key-" + vault["name"],
                    **({"holdInitial": "true"} if vault["name"] == "First" else {}),
                }}),
                ("PersistentVolumeClaim", {"spec": {
                    "accessModes": ["ReadWriteOnce"],
                    "resources": {"requests": {"storage": "64Mi"}},
                }}),
            ]:
                spec = {"kind": kind, "apiVersion": "v1", "metadata": {"name": resource}, **data}
                subprocess.run([*KUBE, "create", "-f", "-"], input=json.dumps(spec), text=True, check=True)
                cleanup.callback(subprocess.run, [*KUBE, "delete", kind, resource, "--timeout=90s"], check=True)
        values = {"vaults": vaults, "headlessImage": worker, "image": reader, "metrics": {"enabled": True},
                  "redis": {"storage": "128Mi", "maxMemoryMiB": 32}}
        # Helm keeps this claim on uninstall. Delete only this test's disposable cache.
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", release + "-redis",
                                          "--ignore-not-found", "--timeout=90s"], check=True)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        target = verify_startup(release)
        deployment = "deployment/" + release
        pod = json.loads(smoke.kube("get", deployment, "-o", "json"))["spec"]["template"]["spec"]
        mounts = pod["containers"][0]["volumeMounts"]
        assert pod["containers"][0]["securityContext"]["readOnlyRootFilesystem"]
        assert {m["name"] for m in mounts if m.get("readOnly")} == {
            "config", "vault-0", "vault-1", "status", "redis-auth"
        }
        assert [m for m in mounts if not m.get("readOnly")] == [
            {"name": "remote-images", "mountPath": "/run/obsidian-images"}
        ]
        cache, = (v for v in pod["volumes"] if v["name"] == "remote-images")
        assert cache["emptyDir"]["sizeLimit"] == "128Mi"
        assert all(m["name"] != "remote-images" for c in pod["initContainers"] for m in c["volumeMounts"])
        assert not any(c["name"] == "redis" for c in pod["containers"])
        redis_deploy = deployment + "-redis"
        redis, = json.loads(smoke.kube("get", redis_deploy, "-o", "json"))["spec"]["template"]["spec"]["containers"]
        assert "NOAUTH" in smoke.kube("exec", redis_deploy, "--", "redis-cli", "ping")
        assert {m["name"] for m in redis["volumeMounts"]} == {"redis-socket", "redis-data", "redis-auth"}
        assert all(not m["name"].startswith("redis") for c in pod["initContainers"] for m in c["volumeMounts"])
        assert redis["args"][1:3] == ["--port", "6379"]
        assert len(pod["initContainers"]) == 2
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", deployment, ":8765", ":9091"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port = int(forward.stdout.readline().split()[2].split(":")[1])
        metrics_port = int(forward.stdout.readline().split()[2].split(":")[1])
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port)
        test.check_cache(port)
        baseline = call("list_changes", vault="First")["structuredContent"]
        assert baseline["baseline"] and not baseline["changes"]
        assert call("list_changes", vault="Second", cursor=baseline["next_cursor"])["isError"]
        for vault in vaults:
            name = vault["name"]
            def read(tool, **params):
                return call(tool, vault=name, **params)["structuredContent"]
            assert read("get_sync_status")["ready"]
            assert read("list_tasks")["tasks"] == []
            assert call("read_image", vault=name, path="Notes/Test.png")["content"][0]["type"] == "image"
            nested = name == "Second"
            assert read("get_index_status")["eligible_files"] == (4 if nested else 3)
            assert read("read_file", path="Notes/Example.md")["content"] == "Synthetic " + name
            outline = read("get_outline", path="Notes/Example.md")
            assert outline["line_count"] == 1 and not outline["headings"]
            section = read("read_section", path="Notes/Example.md", start_line=1, revision=outline["revision"])
            assert section["content"] == "Synthetic " + name
            root = {e["path"] for e in read("list_directory")["entries"]}
            assert root == ({"Notes", "2024-02-29.md"} | ({"Daily Notes"} if nested else set()))
            path = ("Daily Notes/2024/02/" if nested else "") + "2024-02-29.md"
            daily = read("read_daily_note", date="2024-02-29")
            assert daily == read("read_file", path=path)
            assert daily["content"] == ("Nested Second" if nested else "Root First")
            window = dict(start_date="2024-02-28", end_date="2024-03-01")
            for tool in ["list_daily_notes", "read_daily_notes"]:
                days = read(tool, **window)["days"]
                assert [d["status"] for d in days] == ["missing", "found", "missing"]
                assert days[1]["path"] == path
                if tool == "read_daily_notes":
                    assert days[1]["content"] == daily["content"]
                else:
                    assert "content" not in days[1]
            found, = read("find_notes", query="Example")["notes"]
            assert found["path"] == "Notes/Example.md" and found["revision"] == outline["revision"]
            assert len(read("list_recent_notes")["notes"]) == (4 if nested else 3)
            assert read("list_tags")["tags"] == []
            assert read("list_properties")["properties"] == []
            match, = read("search_notes", folder="Notes", phrase="Synthetic")["results"]
            assert match["path"] == "Notes/Example.md" and match["vault"] == name
            assert call("read_file", vault=name, path=".obsidian/daily-notes.json")["isError"]
        print("Distinct sessions, encryption passwords, daily layouts and read-only exports verified.")
        # Rotate only the second worker while the first undergoes its recovery test.
        # The fake CLI writes a marker only after a pull with the new session.
        rotated = {"apiVersion": "v1", "kind": "Secret", "metadata": {
            "namespace": "mcp", "name": vaults[1]["headless"]["secretName"]},
            "stringData": {"authToken": "rotated-Second", "remoteVaultId": "remote-Second"}}
        subprocess.run([*KUBE, "replace", "-f", "-"], input=json.dumps(rotated), text=True, check=True)
        verify_remote_images(call, origin)
        verify_health(test, call, port, target, metrics_port)
        deadline = time.monotonic() + 100
        while subprocess.run([*KUBE, "exec", target, "-c", "headless-1", "--", "test", "-f",
                              "/tmp/rotated"], stderr=subprocess.DEVNULL).returncode:
            assert time.monotonic() < deadline, "Headless did not adopt the rotated token"
            time.sleep(2)
        status = json.loads(smoke.kube("get", target, "-o", "json"))["status"]
        assert all(c["restartCount"] == 0 for c in status["initContainerStatuses"] + status["containerStatuses"])
        assert call("get_sync_status", vault="Second")["structuredContent"]["ready"]
        print("Headless used the new token on the same pod with zero restarts.")

        def redis_cli(*args):
            return smoke.kube("exec", redis_deploy, "--", "sh", "-ec",
                              'REDISCLI_AUTH=$(cat /run/redis-auth/password) redis-cli "$@"', "sh", *args).strip()

        saved = call("create_comment", vault="First", path="Notes/Example.md", source="fixture",
                     title="Persistence", body="Synthetic annotation")["structuredContent"]
        assert saved["capabilities"]["enabled"]
        assert not saved["capabilities"]["image_analysis"] and not saved["capabilities"]["video_analysis"]
        comment_id = saved["comment"]["id"]
        assert call("get_comment", vault="Second", comment_id=comment_id)["isError"]
        cursors = {tool: call(tool, vault="First")["structuredContent"]["next_cursor"]
                   for tool in ("list_changes", "list_task_changes", "list_media_changes", "list_comment_changes")}
        stored = redis_cli("SET", "fixture", "synthetic-description")
        assert stored == "OK"
        # Real server-side lookup must preserve Redis credentials through an
        # ordinary chart upgrade. Inspect only pod identity and authenticated PING.
        selector = "app.kubernetes.io/instance=" + release + "-redis"
        def redis_uid():
            return smoke.kube("get", "pods", "-l", selector, "-o", "jsonpath={.items[0].metadata.uid}")
        initial_uid = redis_uid()
        subprocess.run([*helm, "upgrade", release, deploy.CHART, "--reuse-values",
                        "--wait", "--timeout=90s"], check=True)
        assert redis_uid() == initial_uid and redis_cli("PING") == "PONG"
        test.doCleanups()
        forward.terminate()
        # Time only this synthetic pod's shutdown, excluding image build and PVC cleanup.
        started = time.monotonic()
        subprocess.run([*KUBE, "scale", deployment, "--replicas=0"], check=True)
        subprocess.run([*KUBE, "wait", "--for=delete", target, "--timeout=20s"], check=True)
        print(f"Reader and workers terminated in {time.monotonic() - started:.2f}s")
        assert redis_cli("GET", "fixture") == "synthetic-description"
        smoke.kube("rollout", "restart", redis_deploy)
        smoke.kube("rollout", "status", redis_deploy, "--timeout=120s")
        assert redis_uid() != initial_uid
        subprocess.run([*KUBE, "scale", deployment, "--replicas=1"], check=True)
        replacement = verify_startup(release)
        assert replacement != target
        with subprocess.Popen([*KUBE, "port-forward", "--address=127.0.0.1", deployment, ":8765"],
                              stdout=subprocess.PIPE, text=True) as restarted:
            try:
                reader = smoke.LocalMcp()
                again = reader.connect_mcp(int(restarted.stdout.readline().split()[2].split(":")[1]))
                restored = again("get_comment", vault="First", comment_id=comment_id)["structuredContent"]
                assert restored == saved
                assert again("delete_comment", vault="First", comment_id=comment_id)["structuredContent"]["deleted"]
                for tool, cursor in cursors.items():
                    replay = again(tool, vault="First", cursor=cursor)["structuredContent"]
                    assert replay["next_cursor"] == cursor or replay["changes"], tool
                assert not again("list_changes", vault="First", cursor=baseline["next_cursor"]).get("isError")
                print("All four change feeds resumed after reader and Redis replacement.")
            finally:
                reader.doCleanups()
                restarted.terminate()
        assert not smoke.kube("exec", replacement, "-c", "reader", "--", "ls", "-A", "/run/obsidian-images").strip()
        print("The replacement reader started with an empty remote image cache.")
        assert redis_cli("GET", "fixture") == "synthetic-description"
        print("Redis preserved the synthetic response across pod replacement.")


if __name__ == "__main__":
    main()
