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
DATA = {
    "title": "Exploring corals", "description": "A cuttlefish hides in the sand.",
    "tags": ["cephalopod"], "channel": "Diving", "channel_id": "fixture",
    "duration": "PT3M", "published_at": "2024-02-29T10:00:00Z",
}


def seed(deployment):
    digest = hashlib.sha256()
    for part in [b"compute", b"Fixture", b"video-metadata:v1", b"youtube", VIDEO.encode()]:
        digest.update(struct.pack(">Q", len(part)))
        digest.update(part)
    result = smoke.kube("exec", deployment, "-c", "redis", "--", "redis-cli", "-s",
                        "/run/obsidian-cache/redis.sock", "SET", "obsidian:result:v1:" + digest.hexdigest(),
                        "ready:" + json.dumps(DATA), "EX", "3600")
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

        def wait_for(predicate):
            deadline = time.monotonic() + 30
            while not predicate():
                assert time.monotonic() < deadline, "Video index did not converge"
                time.sleep(0.3)

        def progress():
            return read("get_index_status")["video_metadata"]

        wait_for(lambda: progress()["ready"] == 1)
        assert progress()["tracked"] == 1 and progress()["cache_hits"] == 1
        outline = read("get_outline", path=note.name)
        assert len(outline["videos"]) == 2 and not outline["images"]
        for term in ["cuttlefish", "corals", "Diving", "cephalopod"]:
            hit, = read("search_notes", phrase=term)["results"]
            assert hit["line"] == 2 and hit["video_index"] == 0 and hit["image_index"] is None
        for index in [0, 1]:
            data = read("get_video_metadata", path=hit["path"], video_index=index, revision=hit["revision"])
            assert data["metadata"] == DATA and data["status"] == "ready"
            assert data["line"] == index + 2 and data["video_id"] == VIDEO
        samples = smoke.scrape(metrics)
        assert 'obsidian_mcp_video_cache_hits_total{vault="1"} 1\n' in samples
        assert 'obsidian_mcp_video_provider_attempts_total{vault="1"} 0\n' in samples
        assert VIDEO not in samples
        note.write_text("![](https://youtu.be/abcdefghijk)", encoding="utf-8")
        wait_for(lambda: progress()["failed"] == 1)
        assert not read("search_notes", query="cuttlefish")["results"]
        missing = read("get_video_metadata", path=note.name, video_index=0)
        assert missing["error"] == "key_unavailable" and progress()["provider_attempts"] == 0
        note.unlink()
        wait_for(lambda: progress()["tracked"] == 0)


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
                  "youtube": {"secretName": release},
                  "vaults": [{"name": "Fixture", "hostPath": mount, "videoMetadata": ["youtube"]}]}
        subprocess.run([*KUBE, "create", "secret", "generic", release, "--from-literal=apiKey=REPLACE_ME"], check=True)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "secret", release], check=True)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", release + "-redis",
                                         "--ignore-not-found", "--timeout=90s"], check=True)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        seed(deployment)
        note = folder / "Test.md"
        note.write_text(f"# Video\n![](https://youtu.be/{VIDEO}?t=7)\n![](https://youtube.com/watch?v={VIDEO})",
                        encoding="utf-8")
        check(deployment, note)
        print("Verified search, deduplication, metadata, metrics, cache miss and removal without API calls.")


if __name__ == "__main__":
    main()
