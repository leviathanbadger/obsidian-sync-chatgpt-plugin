"""Exercise a seeded video cache in a disposable Helm release. No provider credentials."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import time
import uuid

import media_fixture
from helm_sidecars import KUBE, deploy, smoke


VIDEO = "aBc_1234-XY"
SUMMARY = "A kaleidoscopic school of barracudas."
DATA = {
    "public_recording": True,
    "title": "Exploring corals", "description": "A cuttlefish hides in the sand.",
    "tags": ["cephalopod"], "channel": "Diving", "channel_id": "fixture",
    "duration": "PT3M", "published_at": "2024-02-29T10:00:00Z",
}


def seed(deployment, video=VIDEO, data=DATA):
    store(deployment, [b"compute", b"Fixture", b"video-metadata:v1", b"youtube", video.encode()],
          json.dumps(data))


def seed_analysis(deployment, video, result):
    store(deployment, [b"gemini-video:v2", b"Fixture", b"youtube", b"gemini-3.8-flash", b"AUTO",
                       b"Describe", struct.pack(">I", 8192), struct.pack(">I", 180), video.encode()],
          json.dumps(result))


def store(deployment, fields, value):
    digest = hashlib.sha256()
    for part in fields:
        digest.update(struct.pack(">Q", len(part)))
        digest.update(part)
    result = smoke.kube("exec", deployment + "-api", "-c", "redis", "--", "redis-cli", "-s",
                        "/socket/redis.sock", "SET", "obsidian:result:v1:" + digest.hexdigest(),
                        "ready:" + value, "EX", "3600")
    assert result.strip() == "OK"


def check_comments(call, read, wait_for, note):
    path = note.with_name("Original.md")
    moved = note.with_name("Moved.md")
    text = "# Anchor\nThe northern lighthouse and its keepers."
    path.write_text(text, encoding="utf-8")
    wait_for(lambda: read("search_notes", phrase="lighthouse")["results"])
    before = read("read_file", path=path.name)
    args = dict(source="synthetic", title="Fieldwork", body=f"Nautilus https://youtu.be/{VIDEO}")
    for bad in ("../Original.md", "Missing.md", ".obsidian/test.md"):
        assert call("create_comment", vault="Fixture", path=bad, **args)["isError"]
    created = read("create_comment", path=path.name, **args)
    assert created["capabilities"]["video_analysis"] and not created["capabilities"]["image_analysis"]
    c = created["comment"]
    key = {"comment_id": c["id"]}
    assert call("get_comment", vault="Fixture", max_wait_seconds=31, **key)["isError"]
    assert call("get_comment", vault="Fixture", analysis_offset=1, **key)["isError"]
    media = read("get_comment", max_wait_seconds=30, include_analysis=True, **key)["media"]
    assert media["ready"] == 1 and media["pending"] == 0
    assert media["analysis"] == [dict(kind="video", index=0, status="ready", description=SUMMARY, reason=None)]
    assert before["comment_count"] == 0
    assert read("read_file", path=path.name) == dict(before, comment_count=1)
    for tool in ["read_file", "get_outline", "get_note_info", "get_note_context", "read_section"]:
        extra = dict(start_line=1) if tool == "read_section" else {}
        assert read(tool, path=path.name, include_comments=True, **extra)["comments"]["comments"] == [c]
    for term in ["Nautilus", "Fieldwork", "synthetic", "barracudas", "cuttlefish", "lighthouse"]:
        hit, = read("search_notes", phrase=term, include_comments=True)["results"]
        assert hit["path"] == path.name and hit["comment_count"] == 1
        assert hit["comments"]["comments"] == [c]
        if term != "lighthouse":
            assert hit["comment_id"] == c["id"] and hit["line"] is None and hit["video_index"] is None
    changed = read("update_comment", expected_version=c["version"], body="Compass rose", **key)["comment"]
    assert changed["created_at"] == c["created_at"] and changed["version"] != c["version"]
    assert call("delete_comment", vault="Fixture", expected_version=c["version"], **key)["isError"]
    assert not read("search_notes", phrase="barracudas")["results"]
    assert not read("search_notes", phrase="Nautilus")["results"]
    assert read("search_notes", query="compass")["results"][0]["comment_id"] == c["id"]
    assert path.read_text(encoding="utf-8") == text
    path.rename(moved)
    wait_for(lambda: read("get_comment", **key)["comment"]["path"] == moved.name)
    assert read("list_comments", path=moved.name)["comments"][0]["id"] == c["id"]
    moved.unlink()
    wait_for(lambda: read("list_orphan_comments")["total"] == 1)
    orphan, = read("list_orphan_comments")["comments"]
    assert orphan["path"] is None and orphan["previous_path"] == moved.name
    moved.write_text("Replacement", encoding="utf-8")
    wait_for(lambda: read("search_notes", phrase="Replacement")["results"])
    assert not read("list_comments", path=moved.name)["total"]
    assert read("read_file", path=moved.name)["comment_count"] == 0
    assert not read("search_notes", phrase="Compass rose")["results"]
    assert read("reattach_comment", path=moved.name, **key)["comment"]["id"] == c["id"]
    assert read("search_notes", phrase="Compass rose")["results"]
    assert read("read_file", path=moved.name)["comment_count"] == 1
    assert read("delete_comment", **key)["deleted"]
    assert read("read_file", path=moved.name)["comment_count"] == 0
    assert not read("search_notes", phrase="Compass rose")["results"]
    assert call("get_comment", vault="Fixture", **key)["isError"]
    moved.unlink()
    print("Verified comment edits, isolation, search, video enrichment, moves and orphan recovery.")


def check(deployment, note):
    with ExitStack() as cleanup:
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", deployment, ":8765", ":9091"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port, metrics = [int(forward.stdout.readline().split()[2].split(":")[1]) for _ in range(2)]
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port, timeout=40)

        def read(tool, **args):
            return call(tool, vault="Fixture", **args)["structuredContent"]

        def wait_for(predicate, seconds=30):
            deadline = time.monotonic() + seconds
            while not predicate():
                assert time.monotonic() < deadline, "Video index did not converge"
                time.sleep(0.3)

        def progress():
            return read("get_index_status")["video_metadata"]

        wait_for(lambda: progress()["analysis"]["ready"] == 1)
        assert progress()["analysis"]["cache_hits"] == 1
        assert progress()["analysis"]["max_video_seconds_per_day"] == 180
        assert progress()["analysis"]["model"] == "gemini-3.8-flash"
        assert progress()["analysis"]["reference_mode"] == "auto"
        assert progress()["analysis"]["max_output_tokens"] == 8192
        assert progress()["analysis"]["max_videos_per_day"] == 60
        assert progress()["analysis"]["max_duration_seconds"] == 7200
        assert progress()["ready"] == 1
        assert progress()["tracked"] == 1 and progress()["cache_hits"] == 1
        outline = read("get_outline", path=note.name)
        assert len(outline["videos"]) == 3 and not outline["images"]
        for term in ["cuttlefish", "corals", "Diving", "cephalopod", "barracudas"]:
            hit, = read("search_notes", phrase=term)["results"]
            assert hit["line"] == 2 and hit["video_index"] == 0 and hit["image_index"] is None
        for index in [0, 1, 2]:
            data = read("get_video_metadata", path=hit["path"], video_index=index, revision=hit["revision"])
            assert data["analysis"] == dict(status="ready", text=SUMMARY, reason=None)
            assert data["metadata"] == DATA and data["status"] == "ready"
            assert data["line"] == index + 2 and data["video_id"] == VIDEO
        selected = read("read_section", path=note.name, start_line=3, include_analysis=True, max_wait_seconds=30)
        entry, = selected["analysis"]["items"]
        assert entry["line"] == 3 and entry["index"] == 1 and entry["description"] == SUMMARY
        assert SUMMARY not in selected["content"]
        samples = smoke.scrape(metrics)
        assert 'obsidian_mcp_video_cache_hits_total{vault="1"} 1\n' in samples
        assert 'obsidian_mcp_video_provider_attempts_total{vault="1"} 0\n' in samples
        assert 'obsidian_mcp_video_analysis_cache_hits_total{vault="1"} 1\n' in samples
        assert 'obsidian_mcp_video_analysis_provider_attempts_total{vault="1"} 0\n' in samples
        assert VIDEO not in samples and "barracudas" not in samples
        started = time.monotonic()
        note.write_text("See https://youtu.be/abcdefghijk.", encoding="utf-8")
        wait_for(lambda: progress()["pending"] == 1)
        timing = time.monotonic()
        pending = read("get_video_metadata", path=note.name, video_index=0, max_wait_seconds=1)
        assert pending["status"] == "pending" and 0.9 <= time.monotonic() - timing < 4
        timing = time.monotonic()
        batch = read("read_files", paths=[note.name] * 4, include_analysis=True, max_wait_seconds=1)
        assert [item["status"] for item in batch["analysis"]["items"]] == ["pending"] * 4
        assert 0.9 <= time.monotonic() - timing < 3, "Bulk read waited per result"
        # A second connection can edit a comment while the first is waiting.
        original = read("create_comment", path=note.name, source="fixture", title="Test",
                        body="https://youtu.be/abcdefghijk")["comment"]
        key = dict(vault="Fixture", comment_id=original["id"])
        other = test.connect_mcp(port)
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(other, "get_comment", include_analysis=True, max_wait_seconds=30, **key)
            time.sleep(0.5)
            assert not waiting.done()
            assert call("update_comment", body="Changed", **key)["structuredContent"]
            error = waiting.result(timeout=4)
            assert error["isError"] and error["structuredContent"]["error"]["code"] == "version_conflict"
        assert call("delete_comment", **key)["structuredContent"]["deleted"]
        missing = read("get_video_metadata", path=note.name, video_index=0, max_wait_seconds=30)
        assert progress()["failed"] == 1
        assert 9.9 <= time.monotonic() - started < 20, "Wait should end when the metadata batch fails"
        assert not read("search_notes", query="cuttlefish")["results"]
        assert not read("search_notes", query="barracudas")["results"]
        assert missing["error"] == "key_unavailable" and progress()["provider_attempts"] == 0
        assert missing["analysis"] == dict(status="skipped", text=None, reason="metadata_unavailable")
        note.unlink()
        wait_for(lambda: progress()["tracked"] == 0)

        check_comments(call, read, wait_for, note)

        # A denied analysis stays terminal after removing and re-adding the embed.
        denied = "denied12345"
        seed(deployment, denied)
        seed_analysis(deployment, denied, "permission_denied")
        for _ in range(2):
            note.write_text(f"![](https://youtu.be/{denied})", encoding="utf-8")
            result = read("get_video_metadata", path=note.name, video_index=0, max_wait_seconds=30)
            assert progress()["analysis"]["failed"] == 1
            assert result["status"] == "ready" and result["metadata"] == DATA
            assert result["analysis"] == dict(status="failed_permanently", text=None, reason="permission_denied")
            assert read("search_notes", query="cuttlefish")["results"]
            assert progress()["analysis"]["provider_attempts"] == 0
            note.unlink()
            wait_for(lambda: progress()["tracked"] == 0)

        # Old metadata lacking visibility and overlong videos must not reach Gemini.
        for record, reason in [(dict(DATA, public_recording=None), "public_recording_required"),
                               (dict(DATA, duration="PT2H1S"), "duration_limit"),
                               (dict(DATA, duration="PT3M1S"), "exceeds_daily_duration"),
                               (DATA, "key_unavailable")]:
            other = "zzzzz12345X"
            seed(deployment, other, record)
            note.write_text(f"![](https://youtu.be/{other})", encoding="utf-8")
            status = "deferred" if reason == "key_unavailable" else "skipped"
            wait_for(lambda: progress()["analysis"][status] == 1)
            result = read("get_video_metadata", path=note.name, video_index=0)
            assert result["analysis"] == dict(status=status, text=None, reason=reason)
            assert result["metadata"]["title"] == DATA["title"]
            assert progress()["analysis"]["provider_attempts"] == 0
            note.unlink()
            wait_for(lambda: progress()["tracked"] == 0)
        hits = progress()["cache_hits"]

        # Two notes exceed a single YouTube batch. Simulate a competing worker
        # filling one key after the initial Redis probes but before dispatch.
        burst = [note.with_name(f"Burst{i}.md") for i in range(2)]
        for index, path in enumerate(burst):
            ids = [f"{n:011}" for n in range(index * 26, (index + 1) * 26)]
            if index == 1:
                ids.append(VIDEO)
            path.write_text("\n".join(f"![](https://youtu.be/{v})" for v in ids), encoding="utf-8")
        wait_for(lambda: progress()["pending"] == 52 and progress()["ready"] == 1)
        seed(deployment, "00000000000", None)
        wait_for(lambda: progress()["failed"] == 51)
        result = progress()
        assert result["unavailable"] == 1 and result["cache_hits"] == hits + 2
        assert result["provider_attempts"] == 0 and result["pending"] == 0
        for path in burst:
            path.unlink()
        wait_for(lambda: progress()["tracked"] == 0)

        # Leave one job blocked on each placeholder. Populate both caches before
        # rotating dummy keys, so waking the jobs requires no external requests.
        known, fresh = "zzzzz12345X", "abcdefghijk"
        note.write_text(f"https://youtu.be/{known}\nhttps://youtu.be/{fresh}", encoding="utf-8")
        wait_for(lambda: progress()["failed"] == 1 and progress()["analysis"]["deferred"] == 1)
        seed(deployment, fresh, None)
        seed_analysis(deployment, known, {"description": SUMMARY})
        release = deployment.split("/")[1]
        for name in [release, release + "-gemini"]:
            doc = {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name},
                   "stringData": {"apiKey": "synthetic-replacement"}}
            subprocess.run([*KUBE, "replace", "-f", "-"], input=json.dumps(doc), text=True, check=True)
        wait_for(lambda: progress()["unavailable"] == 1 and progress()["analysis"]["ready"] == 1, 160)
        assert progress()["provider_attempts"] == progress()["analysis"]["provider_attempts"] == 0
        assert read("get_video_metadata", path=note.name, video_index=0)["analysis"]["text"] == SUMMARY
        pod, = json.loads(smoke.kube("get", "pods", "-l", f"app.kubernetes.io/instance={release}",
                                    "-o", "json"))["items"]
        for container in pod["status"]["containerStatuses"]:
            last = container.get("lastState", {}).get("terminated", {})
            assert container["restartCount"] == 0, (container["name"], last.get("exitCode"), last.get("reason"))
        print("YouTube and Gemini rotations released waiting jobs with zero restarts.")


def main():
    release = "video-proof-" + uuid.uuid4().hex[:10]
    deployment = "deployment/" + release
    helm = [deploy.helm(), "--kube-context", "docker-desktop", "-n", "mcp"]
    with ExitStack() as cleanup:
        folder = Path(cleanup.enter_context(tempfile.TemporaryDirectory(dir=deploy.ROOT / "target")))
        (folder / ".obsidian").mkdir()
        mount = "/run/desktop/mnt/host/" + folder.drive[0].lower() + folder.as_posix()[2:]
        values = {"image": "obsidian-mcp:local", "metrics": {"enabled": True},
                  "redis": {"storage": "128Mi", "maxMemoryMiB": 32},
                  "comments": {"videoAnalysis": True},
                  "youtube": {"secretName": release}, "gemini": {"secretName": release + "-gemini"},
                  "vaults": [{"name": "Fixture", "hostPath": mount, "videoMetadata": ["youtube"],
                              "videoAnalysis": {"provider": "gemini", "prompt": "Describe",
                                                "maxVideoSecondsPerDay": 180}}]}
        for secret in [release, release + "-gemini"]:
            subprocess.run([*KUBE, "create", "secret", "generic", secret,
                            "--from-literal=apiKey=REPLACE_ME"], check=True)
            cleanup.callback(subprocess.run, [*KUBE, "delete", "secret", secret], check=True)
        media_fixture.install(cleanup, helm, release, values)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", release + "-redis",
                                         "--ignore-not-found", "--timeout=90s"], check=True)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        seed(deployment)
        seed_analysis(deployment, VIDEO, {"description": SUMMARY})
        note = folder / "Test.md"
        note.write_text(f"# Video\n[Watch](https://youtu.be/{VIDEO}?t=7)\n"
                        f"https://youtube.com/watch?v={VIDEO}\n![](https://youtu.be/{VIDEO})",
                        encoding="utf-8")
        check(deployment, note)
        print("Verified Gemini and metadata search, gates, metrics, batching and cache rechecks without API calls.")


if __name__ == "__main__":
    main()
