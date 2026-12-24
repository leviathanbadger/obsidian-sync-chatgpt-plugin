"""Exercise the comment API with a disposable reader, Unix-socket Redis and fake credentials."""
from contextlib import ExitStack
import hashlib
import json
import uuid
from pathlib import Path
import re
import struct
import tempfile
import time

from helm_sidecars import fixture_png
from smoke import LocalMcp, docker


def seed(redis, png, value="ready:iridescent quartz"):
    digest = hashlib.sha256()
    for part in (b"image-content", b"Fixture", png):
        digest.update(struct.pack(">Q", len(part)))
        digest.update(part)
    assert docker("exec", redis, "redis-cli", "-s", "/data/cache.sock", "SET",
                  "obsidian:result:v1:" + digest.hexdigest(), value) == "OK"


def exercise():
    with ExitStack() as cleanup:
        root = Path(cleanup.enter_context(tempfile.TemporaryDirectory()))
        vault = root / "vaults" / "Fixture"
        (vault / ".obsidian").mkdir(parents=True)
        (root / "vaults" / "Other" / ".obsidian").mkdir(parents=True)
        path = "Anchor.md"
        for name in ("Fixture", "Other"):
            (root / "vaults" / name / path).write_text("Original note", encoding="utf8")
        (vault / "Source.md").write_text("[[Anchor]]", encoding="utf8")
        (root / "config.yaml").write_text("""vaults: [Fixture, Other]
comments: {imageAnalysis: true}
mediaService: {endpoint: "http://processor:8080", profiles: {Fixture: test}}
imageAnalysis:
  Fixture: {provider: openai, model: gpt-4.1-mini}
""", encoding="utf8")
        (root / "key").write_text("synthetic-placeholder", encoding="utf8")
        png = fixture_png()
        (vault / "sample.png").write_bytes(png)
        chart = Path(__file__).resolve().parents[1] / "charts/obsidian-mcp/values.yaml"
        image = re.search(r"image: (redis:\S+)", chart.read_text(encoding="utf8"))[1]
        redis = docker("run", "--rm", "-d", "--network=none", image, "redis-server", "--port", "0",
                       "--unixsocket", "/data/cache.sock", "--unixsocketperm", "777")
        cleanup.callback(docker, "stop", "-t", "2", redis)
        for _ in range(50):
            if docker("exec", redis, "sh", "-c", "test ! -S /data/cache.sock || echo ready"):
                break
            time.sleep(0.1)
        seed(redis, png)
        network = "comment-test-" + uuid.uuid4().hex[:10]
        docker("network", "create", network)
        cleanup.callback(docker, "network", "rm", network)
        config = dict(profiles=dict(test=dict(cacheNamespace="Fixture", invalidateImageCache=False,
                                             image=dict(provider="openai", model="gpt-4.1-mini"))),
                      limits=dict(images=0))
        (root / "media.json").write_text(json.dumps(config), encoding="utf8")
        api = docker("run", "--rm", "-d", "--read-only", "--network", network,
                     "--network-alias", "processor", "--tmpfs", "/jobs:uid=65532",
                     "-e", "OBSIDIAN_CACHE_SOCKET=/data/cache.sock", "--volumes-from", redis + ":ro",
                     "--mount", f"type=bind,source={root / 'media.json'},target=/etc/media/config.json,readonly",
                     "--mount", f"type=bind,source={root / 'key'},target=/keys/openai/apiKey,readonly",
                     "media-service:comment-qa")
        cleanup.callback(docker, "stop", "-t", "3", api)
        reader = docker("run", "--network", network, "--rm", "-d", "--read-only", "--cap-drop=ALL",
                        "--security-opt=no-new-privileges", "-p", "127.0.0.1::8765",
                        "-e", "MCP_BIND_IP=0.0.0.0", "-e", "OBSIDIAN_CACHE_SOCKET=/data/reader.sock",
                        "--volumes-from", redis + ":ro",
                        "--mount", f"type=bind,source={root / 'config.yaml'},target=/etc/obsidian-mcp/config.yaml,readonly",
                        "--mount", f"type=bind,source={root / 'vaults'},target=/vaults,readonly",
                        "obsidian-mcp:comment-qa")
        cleanup.callback(docker, "stop", "-t", "3", reader)
        # Start the reader before its Redis endpoint exists. This container
        # has no restart policy, so an early exit cannot hide the race.
        time.sleep(1)
        docker("exec", redis, "ln", "-s", "cache.sock", "/data/reader.sock")

        def connect():
            test = LocalMcp()
            cleanup.callback(test.doCleanups)
            return test.connect_mcp(int(docker("port", reader, "8765/tcp").rsplit(":", 1)[1]), timeout=40)

        call = connect()

        def read(tool, vault="Fixture", **args):
            reply = call(tool, vault=vault, **args)
            assert not reply.get("isError"), reply
            return reply["structuredContent"]

        def check_error(tool, code, **args):
            reply = call(tool, vault="Fixture", **args)
            assert reply.get("isError"), reply
            error = reply["structuredContent"]["error"]
            assert error["code"] == code and isinstance(error["retryable"], bool), error
            return error

        def check_counts(total):
            single = dict(path=path)
            rows = [read(tool, **single) for tool in ("read_file", "get_note_info", "get_outline",
                                                      "get_note_context", "get_links", "get_backlinks")]
            rows.extend([read("read_section", path=path, start_line=1),
                         read("read_files", paths=[path])["files"][0],
                         read("resolve_link", link="[[Anchor]]"),
                         read("get_note_context", path="Source.md")["neighbors"][0],
                         read("get_links", path="Source.md")["links"][0]["resolution"]])
            for tool, field, params in [
                ("list_directory", "entries", {}),
                ("find_notes", "notes", dict(query="Anchor")),
                ("list_recent_notes", "notes", {}),
                ("search_notes", "results", dict(phrase="Original note")),
                ("get_search_snapshot", "matches", dict(search=dict(phrase="Original note"))),
            ]:
                rows.append(next(item for item in read(tool, **params)[field] if item["path"] == path))
            for row in rows:
                assert row["comment_count"] == total and "comments" not in row, row
            assert read("read_file", path=path, include_comments=False) == rows[0]
            assert rows[0]["content"] == "Original note"
            if total:
                preview = read("read_file", path=path, include_comments=True)
                assert preview["comment_count"] == preview["comments"]["total"] == total
                assert len(preview["comments"]["comments"]) == min(4, total)

        check_counts(0)
        initial = read("list_comments")["change_cursor"]
        args = dict(path=path, title="Fixture", source="agent", body="baseline", idempotency_key="unique")
        notes_cursor = read("list_changes")["next_cursor"]
        creation = read("create_comment", **args)
        assert not creation["replayed"] and "replay_state" not in creation
        original = creation["comment"]
        check_counts(1)
        assert read("read_file", vault="Other", path=path)["comment_count"] == 0
        replay = read("create_comment", **args)
        assert replay["comment"] == original and replay["replay_state"] == "current"
        assert read("create_comment", vault="Other", **args)["comment"]["id"] != original["id"]
        check_error("create_comment", "idempotency_conflict", **dict(args, body="different"))
        check_error("list_comments", "invalid_field", offset=-1)
        error = check_error("create_comment", "limit_exceeded", **dict(args, title="é" * 129))
        assert (error["field"], error["actual"], error["limit"]) == ("title", 258, 256)
        check_error("get_comment", "comment_not_found", comment_id="absent")
        key = dict(comment_id=original["id"], expected_version=original["version"])
        for tool, params in [("get_comment", key), ("get_note_info", dict(path=path))]:
            read(tool, **params, max_wait_seconds=0)
            for field, value in [("analysis_offset", 0), ("max_wait_seconds", 1)]:
                error = check_error(tool, "invalid_field", **params, **{field: value})
                assert error["field"] == field and error["retryable"] is False
        assert read("update_comment", **key, title="Fixture")["comment"] == original
        page = read("list_comments", path=path, limit=1)
        read("update_comment", **key, title="Updated")
        replay = read("create_comment", **args)
        assert replay["replay_state"] == "changed" and replay["comment"] == original
        assert read("get_comment", comment_id=original["id"])["comment"]["title"] == "Updated"
        check_error("get_comment", "version_conflict", include_analysis=True, **key)
        check_error("update_comment", "version_conflict", title="again", **key)
        check_error("list_comments", "snapshot_changed", path=path, offset=1, snapshot=page["snapshot"])
        for n in range(3):
            read("create_comment", **dict(args, idempotency_key=str(n)))
        body = "![](missing.png) ![](missing.png) ![](missing.png) ![](missing.png) " \
               "![](sample.png) ![](data:image/png;base64,YmFk) ![](sample.png)"
        fifth = read("create_comment", **dict(args, body=body, idempotency_key="media"))["comment"]
        check_counts(5)
        media_key = dict(comment_id=fifth["id"], expected_version=fifth["version"], include_analysis=True)
        first = read("get_comment", **media_key, max_wait_seconds=10)["media"]
        assert all(i["reason"] == "image_not_found_or_inaccessible" and not i["retryable"] for i in first["analysis"])
        second = read("get_comment", **media_key, analysis_offset=first["next_analysis_offset"])["media"]
        assert [i["status"] for i in second["analysis"]] == ["ready", "failed_permanently", "ready"], second
        assert second["analysis"][1]["reason"] == "invalid_image" and not second["analysis"][1]["retryable"]
        hit, = read("search_notes", phrase="quartz", include_comments=True, include_analysis=True)["results"]
        assert hit["comment_count"] == hit["comments"]["total"] == 5
        assert hit["matching_comment"] == fifth and fifth not in hit["comments"]["comments"]
        match = hit["match"]
        assert match["comment_version"] == fifth["version"] and match["origin"] == "comment_media_analysis"
        assert match["media_index"] == match["analysis_offset"] == 4 and hit["image_index"] is None
        assert not read("search_notes", query="quartz", source="note_text")["results"]
        selected = read("list_comments", comment_ids=[original["id"], fifth["id"]])
        assert selected["total"] == 2
        analysis = read("read_file", path=path, include_comments=True, include_analysis=True)["analysis"]
        cursor = read("list_comments")["change_cursor"]
        read("delete_comment", comment_id=original["id"])
        check_counts(4)
        check_error("read_file", "snapshot_changed", path=path, include_analysis=True, include_comments=True,
                    analysis_snapshot=analysis["snapshot"])
        check_error("list_comment_changes", "cursor_expired", cursor="obsolete")
        tombstone, = read("list_comment_changes", cursor=cursor)["changes"]
        assert tombstone["kind"] == "deleted" and tombstone["comment_id"] == original["id"]
        checkpoint = read("list_comments")["change_cursor"]
        assert read("create_comment", **args)["replay_state"] == "deleted"
        assert not read("list_comment_changes", cursor=checkpoint)["changes"]
        assert not read("list_changes", cursor=notes_cursor)["changes"]
        # Model a pending reservation owned by a different analysis worker.
        # The result becomes available while this reader is waiting to retry.
        seed(redis, png, "pending:fixture")
        waiting = read("create_comment", **dict(args, idempotency_key="waiting", body="![](sample.png)"))
        waiting_key = dict(comment_id=waiting["comment"]["id"], include_analysis=True)
        item, = read("get_comment", **waiting_key, max_wait_seconds=10)["media"]["analysis"]
        assert item["retryable"] and item["reason"] == "cache_unavailable_or_busy"
        seed(redis, png)
        docker("restart", "-t", "4", reader)
        call = connect()
        replay = read("create_comment", **args)
        assert replay["replayed"] and replay["comment"] == original
        assert replay["replay_state"] == "deleted" and not replay["deleted"]
        check_error("get_comment", "comment_not_found", comment_id=original["id"])
        assert read("list_comments")["total"] == 5
        assert read("get_comment", **waiting_key, max_wait_seconds=10)["media"]["ready"] == 1
        assert len(read("list_comment_changes", cursor=initial)["changes"]) == 8
        assert read("get_comment", **media_key, max_wait_seconds=10)["media"]["ready"] == 2
        assert (vault / path).read_text(encoding="utf8") == "Original note"
        # Force Redis to reject writes only in this disposable instance.
        redis_cli = ("exec", redis, "redis-cli", "-s", "/data/cache.sock")
        blocked = dict(args, idempotency_key="storage-failure")
        try:
            docker(*redis_cli, "CONFIG", "SET", "maxmemory", "1")
            assert check_error("create_comment", "commit_unconfirmed", **blocked)["retryable"]
        finally:
            docker(*redis_cli, "CONFIG", "SET", "maxmemory", "0")

        def eventually(action):
            deadline = time.monotonic() + 25
            while time.monotonic() < deadline:
                if value := action():
                    return value
                time.sleep(0.25)
            raise AssertionError("Fixture did not reconcile")

        eventually(lambda: read("get_index_status")["comments"]["loaded"])
        recovered = read("create_comment", **blocked)
        assert read("create_comment", **blocked)["comment"] == recovered["comment"]
        move_cursor = read("list_comments")["change_cursor"]
        (vault / path).rename(vault / "Moved.md")
        eventually(lambda: read("get_comment", comment_id=fifth["id"])["comment"]["path"] == "Moved.md")
        assert read("read_file", path="Moved.md")["comment_count"] == 6
        (vault / "Moved.md").unlink()
        orphans = eventually(lambda: read("list_orphan_comments")["comments"])
        assert len(orphans) == 6 and all(c["orphan_reason"] for c in orphans)
        changes = read("list_comment_changes", cursor=move_cursor)["changes"]
        assert {e["kind"] for e in changes} >= {"renamed", "orphaned"}
        assert all(e["new_path"] == "Moved.md" for e in changes if e["kind"] == "renamed")
        assert all(e["old_path"] == "Moved.md" for e in changes if e["kind"] == "orphaned")

        # A new attachment stamp reopens a terminal failure without editing the note.
        attachment = vault / "repair.png"
        attachment.write_bytes(b"invalid")
        (vault / "Repair.md").write_text("![](repair.png)", encoding="utf8")

        def rejected():
            status = read("get_sync_status")["image_analysis"]
            return status["references"] == status["failed_permanently"] == 1

        eventually(rejected)
        progress = read("get_sync_status")["image_analysis"]
        assert progress["failed"] == 1 and progress["next_retry_at"] is None, progress

        def description():
            return read("get_image_description", path="Repair.md", image_index=0)

        broken = description()
        assert broken["status"] == "failed_permanently" and not broken["retryable"], broken
        attachment.write_bytes(png)
        eventually(lambda: description()["status"] == "ready")
        assert read("get_sync_status")["image_analysis"]["failed"] == 0
        print("Comment replay, outage, errors, snapshots, provenance, media, move and restart checks passed.")


if __name__ == "__main__":
    exercise()
