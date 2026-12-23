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

import media_fixture
from helm_sidecars import KUBE, deploy, fixture_png, smoke


CAPTION = "Red swatch. " + "A uniform field of color without visible edges. " * 8 + "End of caption."


def check(release, png, live=False, expected=None, comments=True):
    with ExitStack() as cleanup:
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", "deployment/" + release, ":8765", ":9091"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port = int(forward.stdout.readline().split()[2].split(":")[1])
        metrics_port = int(forward.stdout.readline().split()[2].split(":")[1])
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port, timeout=40)
        test.check_cache(port)
        # The first read can race the watcher or the caption worker.
        for seconds in ([30, 25] if live else [30]):
            lookup = call("get_image_description", vault="Fixture", path="Test.md", image_index=0,
                          max_wait_seconds=seconds)["structuredContent"]
            if lookup["status"] not in ("not_indexed", "pending"):
                break
        assert lookup["status"] == "ready"
        if expected:
            assert lookup["description"] == expected
        status = call("get_index_status", vault="Fixture")["structuredContent"]
        assert status["image_analysis"] and status["image_descriptions"] == status["image_references"] == 1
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
        if not comments:
            assert not status["comments"]["enabled"]
            assert call("create_comment", source="test", title="test", body="disabled", **args)["isError"]
            assert not call("search_notes", vault="Fixture", phrase="sundial")["structuredContent"]["results"]
        elif not live:
            check_daily_comments(call)
            created = call("create_comment", source="Fixture", title="Palette",
                           body="![](a.png)", **args)["structuredContent"]
            assert created["capabilities"]["image_analysis"]
            key = dict(vault="Fixture", comment_id=created["comment"]["id"])
            media = call("get_comment", max_wait_seconds=30, include_analysis=True,
                         **key)["structuredContent"]["media"]
            assert media["ready"] == 1 and media["pending"] == 0
            assert media["analysis"] == [dict(kind="image", index=0, status="ready",
                                              description=expected, reason=None,
                                              metadata=dict(format="png", mime_type="image/png",
                                                            width=128, height=128, size_bytes=len(png),
                                                            sha256=hashlib.sha256(png).hexdigest()))]
            assert "analysis" not in call("get_comment", **key)["structuredContent"]["media"]
            for tool, params in [
                ("read_file", {"path": hit["path"]}), ("read_files", {"paths": [hit["path"]]}),
                ("get_note_info", {"path": hit["path"]}), ("get_outline", {"path": hit["path"]}),
                ("get_note_context", {"path": hit["path"]}), ("find_notes", {"query": "Test"}),
                ("search_notes", {"phrase": "Palette"}), ("list_recent_notes", {}),
            ]:
                data = call(tool, vault="Fixture", include_analysis=True, include_comments=True,
                            max_wait_seconds=30, **params)["structuredContent"]
                source, annotation = data["analysis"]["items"]
                assert source["line"] == 2 and source["description"] == expected
                assert annotation["comment_id"] == key["comment_id"] and "line" not in annotation
                assert annotation["description"] == expected
            source_only = call("read_file", vault="Fixture", path=hit["path"], include_analysis=True)["structuredContent"]
            assert source_only["analysis"]["items"] == [source]
            assert "red" not in source_only["content"].lower()
            assert call("get_index_status", vault="Fixture")["structuredContent"]["image_descriptions"] == 2
            assert call("delete_comment", **key)["structuredContent"]["deleted"]
            assert call("get_index_status", vault="Fixture")["structuredContent"]["image_descriptions"] == 1


def check_daily_comments(call):
    def read(tool, **args):
        return call(tool, vault="Fixture", **args)["structuredContent"]

    date = "2024-02-29"
    path = date + ".md"
    items = [read("create_comment", path=path, source="agent", title="Clock", body=f"sundial {i}")["comment"]
             for i in range(5)]
    plain = read("read_daily_note", date=date)
    assert plain["comment_count"] == 5 and "comments" not in plain
    day = read("read_daily_note", date=date, include_comments=True)
    assert day["comment_count"] == day["comments"]["total"] == 5
    assert day == read("read_file", path=path, include_comments=True)
    assert day["content"] == "Thursday" and day["comments"]["comments"] == items[:4]
    assert read("read_files", paths=[path], include_comments=True)["files"] == [day]
    for tool in ["list_daily_notes", "read_daily_notes"]:
        plain, = read(tool, start_date=date, end_date=date)["days"]
        assert plain["comment_count"] == 5 and "comments" not in plain
        row, = read(tool, start_date=date, end_date=date, include_comments=True)["days"]
        assert row["comment_count"] == 5
        assert row["comments"] == day["comments"]
    rest = read("list_comments", path=path, offset=day["comments"]["next_offset"])
    assert rest["comments"] == items[4:] and rest["next_offset"] is None and rest["total"] == 5
    assert read("search_notes", phrase="sundial")["results"][0]["path"] == path
    comment_id = items[0]["id"]
    read("update_comment", comment_id=comment_id, body="![](a.png)")
    for tool, params in [("read_daily_note", {"date": date}),
                         ("list_daily_notes", {"start_date": date, "end_date": date}),
                         ("read_daily_notes", {"start_date": date, "end_date": date})]:
        data = read(tool, include_analysis=True, include_comments=True, max_wait_seconds=30, **params)
        item, = data["analysis"]["items"]
        assert item["description"] == CAPTION and item["comment_id"] == comment_id
    read("delete_comment", comment_id=comment_id)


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
                        "-s", "/socket/redis.sock", "SET",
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
        (folder / "2024-02-29.md").write_text("Thursday", encoding="utf-8")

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
            values["comments"] = {"imageAnalysis": True}
            values["openai"] = {"secretName": release}
        configure = media_fixture.install(cleanup, helm, release, values, args.live)
        cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", release + "-redis",
                                         "--ignore-not-found", "--timeout=90s"], check=True)
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait=hookOnly"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        deployment = "deployment/" + release
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        if not args.live:
            seed(release + "-api", png, values["vaults"][0]["imageAnalysis"], args.reuse_across_settings)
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
        values["comments"] = {"enabled": False}
        if args.reuse_across_settings:
            values["vaults"][0]["imageAnalysis"].update(model="fixture-model", prompt="Changed")
        configure("upgrade")
        subprocess.run([*helm, "upgrade", release, deploy.CHART, "-f", "-", "--wait", "--timeout=90s"],
                       input=json.dumps(values), text=True, check=True)
        subprocess.run([*KUBE, "scale", deployment, "--replicas=1"], check=True)
        subprocess.run([*KUBE, "rollout", "status", deployment, "--timeout=90s"], check=True)
        check(release, png, expected=expected, comments=False)
        print("Redis reused the local image description for an inline embed with no working API key.")


if __name__ == "__main__":
    main()
