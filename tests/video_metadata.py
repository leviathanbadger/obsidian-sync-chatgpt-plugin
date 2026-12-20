"""Exercise a seeded video cache in a disposable Helm release. No provider credentials."""
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import time
import uuid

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
    result = smoke.kube("exec", deployment, "-c", "redis", "--", "redis-cli", "-s",
                        "/run/obsidian-cache/redis.sock", "SET", "obsidian:result:v1:" + digest.hexdigest(),
                        "ready:" + value, "EX", "3600")
    assert result.strip() == "OK"


def check(deployment, note):
    with ExitStack() as cleanup:
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", deployment, ":8765", ":9091"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port, metrics = [int(forward.stdout.readline().split()[2].split(":")[1]) for _ in range(2)]
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port)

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
        samples = smoke.scrape(metrics)
        assert 'obsidian_mcp_video_cache_hits_total{vault="1"} 1\n' in samples
        assert 'obsidian_mcp_video_provider_attempts_total{vault="1"} 0\n' in samples
        assert 'obsidian_mcp_video_analysis_cache_hits_total{vault="1"} 1\n' in samples
        assert 'obsidian_mcp_video_analysis_provider_attempts_total{vault="1"} 0\n' in samples
        assert VIDEO not in samples and "barracudas" not in samples
        started = time.monotonic()
        note.write_text("See https://youtu.be/abcdefghijk.", encoding="utf-8")
        wait_for(lambda: progress()["pending"] == 1)
        wait_for(lambda: progress()["failed"] == 1)
        assert time.monotonic() - started >= 9.9, "Single cache miss skipped the batch window"
        assert not read("search_notes", query="cuttlefish")["results"]
        assert not read("search_notes", query="barracudas")["results"]
        missing = read("get_video_metadata", path=note.name, video_index=0)
        assert missing["error"] == "key_unavailable" and progress()["provider_attempts"] == 0
        assert missing["analysis"] == dict(status="skipped", text=None, reason="metadata_unavailable")
        note.unlink()
        wait_for(lambda: progress()["tracked"] == 0)

        # A denied analysis stays terminal after removing and re-adding the embed.
        denied = "denied12345"
        seed(deployment, denied)
        seed_analysis(deployment, denied, "permission_denied")
        for _ in range(2):
            note.write_text(f"![](https://youtu.be/{denied})", encoding="utf-8")
            wait_for(lambda: progress()["analysis"]["failed"] == 1)
            result = read("get_video_metadata", path=note.name, video_index=0)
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
        assert all(c["restartCount"] == 0 for c in pod["status"]["containerStatuses"])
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
                  "youtube": {"secretName": release}, "gemini": {"secretName": release + "-gemini"},
                  "vaults": [{"name": "Fixture", "hostPath": mount, "videoMetadata": ["youtube"],
                              "videoAnalysis": {"provider": "gemini", "prompt": "Describe",
                                                "maxVideoSecondsPerDay": 180}}]}
        for secret in [release, release + "-gemini"]:
            subprocess.run([*KUBE, "create", "secret", "generic", secret,
                            "--from-literal=apiKey=REPLACE_ME"], check=True)
            cleanup.callback(subprocess.run, [*KUBE, "delete", "secret", secret], check=True)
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
