"""Deploy two isolated synthetic Headless clients in mcp without any real secrets."""
from contextlib import ExitStack
import json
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
            ("list_tags", {}), ("list_properties", {}),
            ("resolve_link", {"link": "[[Example]]"}), ("get_links", {"path": path}),
            ("get_backlinks", {"path": path}), ("get_note_context", {"path": path}),
            ("search_notes", {"folder": "Notes", "phrase": "Synthetic"}),
            ("list_daily_notes", {"start_date": "2024-02-28", "end_date": "2024-03-01"}),
            ("read_daily_notes", {"start_date": "2024-02-28", "end_date": "2024-03-01"}),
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
            [cli, "template", "fixture", deploy.CHART, *version, "-f", "-"], text=True,
            input=json.dumps({"vaults": entries, **values}), capture_output=True,
        ).returncode

    desktop = [{"name": "Example", "hostPath": "/tmp/example"}]
    for headless, entries in ((False, desktop), (True, vaults)):
        for redis in (False, True):
            options = {"redis": {"enabled": redis}}
            rejected = render(entries, kube_version="1.28.0", **options) != 0
            assert rejected == (headless or redis), (headless, redis)
            assert render(entries, kube_version="1.29.0", **options) == 0

    first, second = vaults
    assert render(vaults) == 0
    analysis = {"provider": "openai"}
    enabled = [dict(first, imageAnalysis=analysis), second]
    assert render(enabled) == 0
    for limit in (0, 1, 1024, 1025):
        entry = dict(first, imageAnalysis={**analysis, "maxImagesPerNote": limit})
        assert (render([entry]) == 0) == (1 <= limit <= 1024)
    assert render(enabled, redis={"enabled": False}) != 0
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
    assert 'kind: Service\n' not in numeric and 'containerPort: 9091' not in numeric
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
        [first, dict(second, name=first["name"])],
        [dict(first, password="test")],
    ]:
        assert render(invalid) != 0
    for key in ("secretName", "claimName"):
        duplicate = {**second["headless"], key: first["headless"][key]}
        assert render([first, dict(second, headless=duplicate)]) != 0
    for layout in ({"folder": "../outside"}, {"folder": ".obsidian"}, {"folder": "/absolute"},
                   {"folder": "a\u007fb"},
                   {"format": "YYYY-MM"}, {"format": "DD MMM YYYY"}, {"template": "private"}):
        assert render([dict(first, headless={**first["headless"], "dailyNotes": layout})]) != 0


def main():
    cli = deploy.helm()
    release = "obsidian-fixture-" + uuid.uuid4().hex[:10]
    helm = [cli, "--kube-context", "docker-desktop", "-n", "mcp"]
    vaults = []
    for name in ("First", "Second"):
        resource = release + "-" + name.lower()
        vaults.append({"name": name, "headless": {"secretName": resource, "claimName": resource}})
    vaults[1]["headless"]["dailyNotes"] = {"folder": "Daily Notes", "format": "YYYY/MM/YYYY-MM-DD"}
    validate_chart(cli, vaults)
    reader = deploy.build("obsidian-mcp", deploy.ROOT)
    deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    worker = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")
    with ExitStack() as cleanup:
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
        assert all(m["readOnly"] for m in mounts)
        assert {m["name"] for m in mounts} == {"config", "vault-0", "vault-1", "status", "redis-socket"}
        redis = next(c for c in pod["containers"] if c["name"] == "redis")
        assert {m["name"] for m in redis["volumeMounts"]} == {"redis-socket", "redis-data"}
        assert all(not m["name"].startswith("redis") for c in pod["initContainers"] for m in c["volumeMounts"])
        assert redis["args"][:2] == ["--port", "0"]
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
        for vault in vaults:
            name = vault["name"]
            def read(tool, **params):
                return call(tool, vault=name, **params)["structuredContent"]
            assert read("get_sync_status")["ready"]
            assert call("read_image", vault=name, path="Notes/Test.png")["content"][0]["type"] == "image"
            nested = name == "Second"
            assert read("get_index_status")["eligible_files"] == (3 if nested else 2)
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
            assert len(read("list_recent_notes")["notes"]) == (3 if nested else 2)
            assert read("list_tags")["tags"] == []
            assert read("list_properties")["properties"] == []
            match, = read("search_notes", folder="Notes", phrase="Synthetic")["results"]
            assert match["path"] == "Notes/Example.md" and match["vault"] == name
            assert call("read_file", vault=name, path=".obsidian/daily-notes.json")["isError"]
        print("Distinct sessions, encryption passwords, daily layouts and read-only exports verified.")
        verify_health(test, call, port, target, metrics_port)

        def redis_cli(pod_name, *args):
            return smoke.kube("exec", pod_name, "-c", "redis", "--", "redis-cli",
                              "-s", "/run/obsidian-cache/redis.sock", *args).strip()

        stored = redis_cli(target, "SET", "fixture", "synthetic-description")
        assert stored == "OK"
        test.doCleanups()
        forward.terminate()
        # Time only this synthetic pod's shutdown, excluding image build and PVC cleanup.
        started = time.monotonic()
        subprocess.run([*KUBE, "scale", deployment, "--replicas=0"], check=True)
        subprocess.run([*KUBE, "wait", "--for=delete", target, "--timeout=20s"], check=True)
        print(f"Reader, workers and Redis terminated in {time.monotonic() - started:.2f}s")
        subprocess.run([*KUBE, "scale", deployment, "--replicas=1"], check=True)
        replacement = verify_startup(release)
        assert replacement != target
        assert redis_cli(replacement, "GET", "fixture") == "synthetic-description"
        print("Redis preserved the synthetic response across pod replacement.")


if __name__ == "__main__":
    main()
