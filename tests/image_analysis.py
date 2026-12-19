"""Test cached search or opt into a live test. One synthetic image, a disposable Helm release and a private Redis PVC."""
import argparse
import base64
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import time
import uuid

from helm_sidecars import KUBE, deploy, fixture_png, smoke


CAPTION = "Red swatch. " + "A uniform field of color without visible edges. " * 8 + "End of caption."


def check(release, png, live=False, expected=None):
    with ExitStack() as cleanup:
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", "deployment/" + release, ":8765", ":9091"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port = int(forward.stdout.readline().split()[2].split(":")[1])
        metrics_port = int(forward.stdout.readline().split()[2].split(":")[1])
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port)
        test.check_cache(port)
        deadline = time.monotonic() + 55
        while True:
            status = call("get_index_status", vault="Fixture")["structuredContent"]
            assert status["image_analysis"]
            if status["image_descriptions"]:
                assert status["image_references"] == 1
            if status["image_descriptions"] == 1:
                break
            progress = call("get_sync_status", vault="Fixture")["structuredContent"]["image_analysis"]
            if progress["failed"]:
                raise AssertionError(progress["last_error"])
            assert time.monotonic() < deadline, "No description was indexed"
            time.sleep(1)
        progress = call("get_sync_status", vault="Fixture")["structuredContent"]["image_analysis"]
        assert progress["enabled"] and progress["completed"] == 1 and not progress["failed"]
        metrics = smoke.scrape(metrics_port)
        assert 'obsidian_mcp_image_analysis_embeds{state="completed",vault="1"} 1\n' in metrics
        assert f'obsidian_mcp_image_cache_hits_total{{vault="1"}} {int(not live)}\n' in metrics
        assert f'obsidian_mcp_image_provider_attempts_total{{vault="1"}} {int(live)}\n' in metrics
        assert 'obsidian_mcp_redis_up 1\n' in metrics and 'Fixture' not in metrics
        hit, = call("search_notes", vault="Fixture", query="red")["structuredContent"]["results"]
        assert hit["line"] == 2 and hit["image_index"] == 0 and "red" in hit["snippet"].lower()
        combined, = call("search_notes", vault="Fixture", query="fixture palette red")["structuredContent"]["results"]
        assert combined["matched_terms"] == ["fixture", "palette", "red"]
        assert combined["revision"] == hit["revision"] and "base64" not in combined["snippet"]
        args = {"path": hit["path"], "vault": "Fixture", "revision": hit["revision"]}
        for _ in range(2):
            result = call("get_image_description", image_index=hit["image_index"], **args)["structuredContent"]
            assert result["status"] == "ready" and result["line"] == hit["line"]
            assert result["revision"] == hit["revision"] and result["image_index"] == 0
            assert "red" in result["description"].lower()
            if expected:
                assert result["description"] == expected and len(expected) > len(hit["snippet"])
        after = smoke.scrape(metrics_port)
        for prefix in ("obsidian_mcp_image_cache_hits_total", "obsidian_mcp_image_provider_attempts_total"):
            assert [s for s in metrics.splitlines() if s.startswith(prefix)] == [
                s for s in after.splitlines() if s.startswith(prefix)]
        picture = call("read_image", image_index=0, **args)["content"][0]
        assert picture["type"] == "image" and base64.b64decode(picture["data"]) == png
        note = call("read_section", start_line=2, **args)["structuredContent"]
        assert "red" not in note["content"].lower()


def seed(release, png, settings, reuse):
    # Match the Rust cache's length-prefixed key, with no live credentials.
    body = {"model": settings["model"], "store": False, "max_completion_tokens": settings["maxCompletionTokens"],
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": settings["prompt"]},
                {"type": "image_url", "image_url": {"url": "", "detail": settings["detail"]}},
            ]}]}
    version = "openai:chat:v1:" + json.dumps(body, sort_keys=True, separators=(",", ":"))
    digest = hashlib.sha256()
    parts = [b"image", b"Fixture", settings["model"].encode(), version.encode(), png]
    if reuse:
        parts = [b"image-content", b"Fixture", png]
    for part in parts:
        digest.update(struct.pack(">Q", len(part)))
        digest.update(part)
    result = smoke.kube("exec", "deployment/" + release, "-c", "redis", "--", "redis-cli",
                        "-s", "/run/obsidian-cache/redis.sock", "SET",
                        "obsidian:result:v1:" + digest.hexdigest(), "ready:" + CAPTION)
    assert result.strip() == "OK"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", help="Allow one paid OpenAI request")
    parser.add_argument("--reuse-across-settings", action="store_true",
                        help="Disable invalidation and change model and prompt before the cache-only restart")
    args = parser.parse_args()
    release = "image-proof-" + uuid.uuid4().hex[:10]
    helm = [deploy.helm(), "--kube-context", "docker-desktop", "-n", "mcp"]
    with ExitStack() as cleanup:
        folder = Path(cleanup.enter_context(tempfile.TemporaryDirectory(dir=deploy.ROOT / "target")))
        (folder / ".obsidian").mkdir()
        png = fixture_png()
        (folder / "a.png").write_bytes(png)
        note = folder / "Test.md"

        mount = "/run/desktop/mnt/host/" + folder.drive[0].lower() + folder.as_posix()[2:]
        values = {"image": "obsidian-mcp:local", "redis": {"storage": "128Mi", "maxMemoryMiB": 32},
                  "vaults": [{"name": "Fixture", "hostPath": mount, "imageAnalysis": {
                      "provider": "openai", "model": "gpt-4.1-mini", "detail": "low",
                      "prompt": "What is the main color? Answer with one basic English color word.",
                      "maxCompletionTokens": 32}}]}
        subprocess.run([*KUBE, "create", "secret", "generic", release, "--from-literal=apiKey=invalid"], check=True)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "secret", release], check=True)
        values["metrics"] = {"enabled": True}
        if args.reuse_across_settings:
            values["invalidateImageCacheOnSettingsChange"] = False
        if not args.live:
            values["openai"] = {"secretName": release}
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", release + "-redis",
                                         "--ignore-not-found", "--timeout=90s"], check=True)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        deployment = "deployment/" + release
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        if not args.live:
            seed(release, png, values["vaults"][0]["imageAnalysis"], args.reuse_across_settings)
        note.write_text('Fixture\n![](a.png "Palette")\n')
        expected = None if args.live else CAPTION
        check(release, png, args.live, expected)
        print(("Live" if args.live else "Seeded") + " description found at original image line.", flush=True)

        # Ensure a cache miss cannot incur another charge on restart.
        subprocess.run([*KUBE, "scale", deployment, "--replicas=0"], check=True)
        deadline = time.monotonic() + 30
        while smoke.kube("get", "pods", "-l", "app.kubernetes.io/instance=" + release, "-o", "name").strip():
            assert time.monotonic() < deadline
            time.sleep(0.5)
        note.write_text("Fixture\n![](data:image/png;base64," + base64.b64encode(png).decode() + ' "Palette")\n')
        values["openai"] = {"secretName": release}
        if args.reuse_across_settings:
            values["vaults"][0]["imageAnalysis"].update(model="fixture-model", prompt="Changed")
        subprocess.run([*helm, "upgrade", release, deploy.CHART, "-f", "-", "--wait", "--timeout=90s"],
                       input=json.dumps(values), text=True, check=True)
        subprocess.run([*KUBE, "scale", deployment, "--replicas=1"], check=True)
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        check(release, png, expected=expected)
        print("Redis reused the local image description for an inline embed with no working API key.")


if __name__ == "__main__":
    main()
