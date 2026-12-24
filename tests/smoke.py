"""Exercise the Docker Desktop Helm deployment and its reader image."""

from datetime import datetime, timezone
import hashlib
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
import uuid


def kube(*args):
    return subprocess.check_output(
        ["kubectl", "--context", "docker-desktop", "-n", "mcp", *args], text=True,
    )


def scrape(port):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=8)
    try:
        for path in ("/mcp", "/readyz", "/cachez"):
            connection.request("GET", path)
            response = connection.getresponse()
            assert response.status == 404
            response.read()
        connection.request("GET", "/metrics")
        response = connection.getresponse()
        assert response.status == 200 and response.getheader("Content-Type").startswith("text/plain; version=0.0.4")
        return response.read().decode()
    finally:
        connection.close()


def deployment():
    return json.loads(kube("get", "deployment/obsidian-reader-mcp", "-o", "json"))["spec"]["template"]["spec"]


def reader():
    return next(c for c in deployment()["containers"] if c["name"] == "reader")


def docker(*args):
    return subprocess.check_output(
        ["docker", "--context", "desktop-linux", *args], cwd=Path(__file__).resolve().parents[1], text=True,
        stderr=subprocess.STDOUT if args[0] == "logs" else None,
    ).strip()


class LocalMcp(unittest.TestCase):
    fixture_image = None
    ci_fixture = False

    def check_cache(self, port, enabled=True):
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            connection.request("GET", "/cachez")
            response = connection.getresponse()
            self.assertEqual(response.status, 200 if enabled else 404)
            self.assertEqual(response.read(), b"")
        finally:
            connection.close()

    def check_health(self, port=8765, ready=True):
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            for path, expected in [("/livez", 200), ("/readyz", 200 if ready else 503)]:
                connection.request("GET", path)
                response = connection.getresponse()
                self.assertEqual(response.status, expected)
                self.assertEqual(response.read(), b"")
        finally:
            connection.close()

    def test_health(self):
        self.check_health()
        self.check_cache(8765, any(v["name"] in ("redis-auth", "redis-data") for v in deployment()["volumes"]))

    def test_read_only_mounts(self):
        self.assertFalse(deployment()["automountServiceAccountToken"])
        container = reader()
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        mounts = container["volumeMounts"]
        targets = [m["mountPath"] for m in mounts]
        self.assertIn("/etc/obsidian-mcp", targets)
        self.assertTrue(any(path.startswith("/vaults/") for path in targets))
        for mount in mounts:
            if mount["name"] == "remote-images":
                self.assertEqual(mount["mountPath"], "/run/obsidian-images")
                volume, = (v for v in deployment()["volumes"] if v["name"] == "remote-images")
                self.assertEqual(volume["emptyDir"]["sizeLimit"], "128Mi")
            else:
                self.assertTrue(mount["readOnly"])
        tcp = kube("exec", "deployment/obsidian-reader-mcp", "-c", "reader", "--", "cat", "/proc/net/tcp")
        expected = ["0100007F:223D"]
        if "/run/verify" in targets:
            expected.append("00000000:2384")
        if any(p["name"] == "metrics" for p in container.get("ports", [])):
            expected.append("00000000:2383")
        self.assertCountEqual([row.split()[1] for row in tcp.splitlines()[1:]
                               if row.split()[3] == "0A"], expected)

    def test_rejects_browser_origins(self):
        connection = http.client.HTTPConnection("127.0.0.1", 8765, timeout=5)
        self.addCleanup(connection.close)
        connection.request("POST", "/mcp", json.dumps({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {},
        }), {
            "Origin": "https://example.invalid",
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json",
            "MCP-Protocol-Version": "2025-11-25",
        })
        self.assertEqual(connection.getresponse().status, 403)

    def connect_mcp(self, port=8765, timeout=10):
        version = "2025-11-25"
        headers = {"Accept": "application/json, text/event-stream", "Content-Type": "application/json"}
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
        self.addCleanup(connection.close)

        def rpc(method, params):
            message = {"jsonrpc": "2.0", "method": method, "params": params}
            if not method.startswith("notifications/"):
                message["id"] = uuid.uuid4().hex
            connection.request("POST", "/mcp", json.dumps(message), headers)
            response = connection.getresponse()
            body = response.read()
            if "id" not in message:
                self.assertEqual(response.status, 202)
                return
            self.assertEqual(response.status, 200, body)
            reply = json.loads(body)
            self.assertEqual(reply["id"], message["id"])
            return reply

        # Initial indexing finishes before the HTTP listener starts.
        deadline = time.monotonic() + 60
        while True:
            try:
                init = rpc("initialize", {
                    "protocolVersion": version,
                    "capabilities": {},
                    "clientInfo": {"name": "local-smoke", "version": "1"},
                })["result"]
                break
            except ConnectionError:
                connection.close()
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.25)
        self.assertEqual(init["protocolVersion"], version)
        self.assertIn("tools", init["capabilities"])
        headers["MCP-Protocol-Version"] = version
        rpc("notifications/initialized", {})
        tools = rpc("tools/list", {})["result"]["tools"]
        self.assertLessEqual({
            "echo_probe", "list_vaults", "list_directory", "read_file", "read_daily_note",
            "list_attachments", "get_attachment_info", "get_attachment_references",
            "find_duplicate_attachments", "find_unreferenced_attachments",
            "read_files", "search_notes", "get_index_status", "get_note_info", "get_sync_status",
            "list_blocks", "get_outline", "read_section", "read_image", "get_image_metadata", "get_image_description", "get_video_metadata", "list_tasks", "list_task_changes", "list_changes", "list_media_changes", "get_search_snapshot",
        }, {tool["name"] for tool in tools})
        writes = {"create_comment", "update_comment", "delete_comment", "reattach_comment"}
        self.assertLessEqual(writes | {"list_comments", "get_comment", "list_orphan_comments", "list_comment_changes"},
                             {tool["name"] for tool in tools})
        for tool in tools:
            self.assertIs(tool["annotations"]["readOnlyHint"], tool["name"] not in writes)
            self.assertIs(tool["annotations"]["openWorldHint"],
                          tool["name"] in (writes - {"delete_comment"}) | {"read_image", "get_image_metadata"})

        for tool in tools:
            if tool["name"] in {"get_image_description", "get_video_metadata", "get_comment"}:
                props = tool["inputSchema"]["properties"]
                self.assertEqual(props["max_wait_seconds"]["maximum"], 30)
                self.assertNotIn("max_wait_seconds", tool["inputSchema"].get("required", []))

        parameters = {t["name"]: t["inputSchema"]["properties"] for t in tools}
        self.assertLessEqual({"cursor", "sort"}, parameters["search_notes"].keys())
        self.assertIn("property_filter", parameters["list_changes"])
        self.assertNotIn("property_filter", parameters["list_media_changes"])
        for name, key in (("create_comment", "idempotency_key"), ("get_comment", "expected_version"),
                          ("list_comments", "snapshot"), ("list_orphan_comments", "snapshot"),
                          ("list_comment_changes", "cursor")):
            self.assertIn(key, parameters[name])

        readers = {"read_file", "read_files", "read_daily_note", "read_daily_notes", "list_daily_notes",
                   "get_outline", "get_note_context", "get_note_info", "read_section", "search_notes",
                   "find_notes", "list_recent_notes"}
        for tool in tools:
            if tool["name"] in readers:
                inputs = tool["inputSchema"]["properties"]
                self.assertLessEqual({"include_analysis", "analysis_offset", "analysis_snapshot", "max_wait_seconds"}, set(inputs))
                self.assertEqual(inputs["max_wait_seconds"]["maximum"], 30)
                self.assertIn("analysis", tool["outputSchema"]["properties"])
                self.assertIn("comment_count", inputs["include_comments"]["description"])
                self.assertIn('"comment_count"', json.dumps(tool["outputSchema"]), tool["name"])
        # Clients may show just the individual status variants of a daily result.
        schemas = {t["name"]: t.get("outputSchema") for t in tools}
        self.assertLessEqual({"total_matches", "has_more", "next_cursor"}, schemas["search_notes"]["properties"].keys())
        for name in ("read_file", "read_daily_note"):
            self.assertIn("revision", schemas[name]["required"])
            self.assertEqual(schemas[name]["properties"]["revision"]["type"], "string")
        policy_fields = {"enabled", "loaded", "image_analysis", "video_metadata", "video_analysis"}
        self.assertLessEqual(policy_fields, set(schemas["get_index_status"]["properties"]["comments"]["properties"]))
        for name in ("create_comment", "update_comment", "get_comment", "reattach_comment"):
            fields = schemas[name]["properties"]
            self.assertLessEqual(policy_fields, set(fields["capabilities"]["properties"]))
            self.assertIn("pending", fields["media"]["properties"])
        self.assertIn("replay_state", schemas["create_comment"]["properties"])
        self.assertIn("provider_blocks", schemas["get_index_status"]["properties"])
        analysis = schemas["get_video_metadata"]["properties"]["analysis"]
        self.assertLessEqual({"status", "text", "reason"}, set(analysis["properties"]))
        self.assertCountEqual(analysis["properties"]["status"]["enum"],
                              ["pending", "ready", "skipped", "deferred", "retrying", "failed_permanently"])
        for name in ("list_daily_notes", "read_daily_notes"):
            with self.subTest(tool=name):
                variants = schemas[name]["properties"]["days"]["items"]["oneOf"]
                self.assertCountEqual([v["properties"]["status"]["const"] for v in variants],
                                      ["found", "missing", "error"])
                for variant in variants:
                    found = variant["properties"]["status"]["const"] == "found"
                    self.assertEqual("comment_count" in variant["required"], found)
                    self.assertEqual("revision" in variant["required"], found)
                    self.assertLessEqual({"date", "path", "status"}, set(variant["required"]))
                    for field in ("date", "path"):
                        self.assertEqual(variant["properties"][field]["type"], "string")

        def call(name, **arguments):
            return rpc("tools/call", {"name": name, "arguments": arguments})["result"]

        return call

    def test_live_vaults(self):
        call = self.connect_mcp()
        names = call("list_vaults")["structuredContent"]["vaults"]
        self.assertTrue(names)
        for name in names:
            status = call("get_index_status", vault=name)["structuredContent"]
            self.assertEqual(status["vault"], name)
            self.assertGreaterEqual(status["eligible_files"], 0)
            page = call("list_directory", vault=name, limit=1)["structuredContent"]
            self.assertLessEqual(len(page["entries"]), 1)
            self.assertTrue(call("read_file", vault=name, path=".obsidian/app.json")["isError"])
            recent = call("list_recent_notes", vault=name, limit=1)["structuredContent"]
            self.assertEqual(recent["vault"], name)
            self.assertLessEqual(len(recent["notes"]), 1)

    def test_probe(self):
        call = self.connect_mcp()

        def probe(arguments):
            return call("echo_probe", **arguments)

        nonce = uuid.uuid4().hex
        receipts = set()
        for _ in range(2):
            result = probe({"nonce": nonce})["structuredContent"]
            self.assertEqual(result["nonce"], nonce)
            self.assertEqual(uuid.UUID(result["receipt_id"]).version, 4)
            receipts.add(result["receipt_id"])
        self.assertEqual(len(receipts), 2)
        for invalid in ({}, {"nonce": 1}, {"nonce": " "}, {"nonce": "x" * 65},
                        {"nonce": nonce, "extra": True}):
            result = probe(invalid)
            self.assertTrue(result["isError"])
            self.assertNotIn("structuredContent", result)

        logs = kube("logs", "deployment/obsidian-reader-mcp", "-c", "reader")
        self.assertNotIn(nonce, logs)
        for receipt in receipts:
            self.assertRegex(logs, rf"(?m)^timestamp=\d+ receipt_id={receipt}$")
            print("Matched receipt", receipt)

    def start_ci_reader(self, root):
        # The disposable Linux CI job has no Docker daemon. Create the two
        # expected mounts exclusively, never replacing a pre-existing path.
        self.assertEqual(os.environ.get("GITLAB_CI"), "true")
        for link, target in [(Path("/vaults"), root / "vaults"), (Path("/etc/obsidian-mcp"), root)]:
            link.symlink_to(target, target_is_directory=True)
            self.addCleanup(link.unlink)
        log = tempfile.TemporaryFile()
        self.addCleanup(log.close)
        process = subprocess.Popen(["target/release/obsidian-reader-mcp"], env={"MCP_BIND_IP": "127.0.0.1"},
                                   stdout=log, stderr=subprocess.STDOUT)

        def stop():
            process.terminate()
            try:
                self.assertEqual(process.wait(timeout=10), 0)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise
            self.assertEqual(log.tell(), 0, "Unexpected reader output")

        self.addCleanup(stop)
        return 8765

    def start_docker_reader(self, root, *, sync_status=None):
        status_mount = (["--mount", f"type=bind,source={sync_status},target=/sync-status,readonly"]
                        if sync_status is not None else [])
        image = self.fixture_image or reader()["image"]
        container = docker(
            "run", "--rm", "-d", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
            "-p", "127.0.0.1::8765", "-e", "MCP_BIND_IP=0.0.0.0",
            "--mount", f"type=bind,source={root / 'config.yaml'},target=/etc/obsidian-mcp/config.yaml,readonly",
            "--mount", f"type=bind,source={root / 'vaults'},target=/vaults,readonly", *status_mount, image,
        )
        self.addCleanup(docker, "stop", "-t", "1", container)
        port = int(docker("port", container, "8765/tcp").rsplit(":", 1)[1])
        return port, container

    def test_fixture_reads(self):
        # Exercise the application on synthetic data. Never create notes in a real vault.
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        config = root / "config.yaml"
        config.write_text("vaults: [Example]\n", encoding="utf-8")
        vault = root / "vaults" / "Example"
        settings = vault / ".obsidian"
        settings.mkdir(parents=True)
        (settings / "daily-notes.json").write_text('{"folder":"Daily Notes"}', encoding="utf-8")
        (root / "vaults" / "Other" / ".obsidian").mkdir(parents=True)
        (root / "vaults" / "Other" / "Secret.md").write_text("outsidekeyword", encoding="utf-8")
        (settings / "Hidden.md").write_text("hiddenkeyword", encoding="utf-8")
        (vault / "Daily Notes").mkdir()
        path = "Daily Notes/2024-02-29.md"
        text = "Synthetic note ☀ " + uuid.uuid4().hex + "\r\nChildren bought bicycles."
        (vault / path).write_bytes(text.encode("utf-8"))
        (vault / "large.txt").write_bytes(b"x" * (256 * 1024))
        (vault / "other.txt").write_text("second", encoding="utf-8")

        if self.ci_fixture:
            port, container = self.start_ci_reader(root), None
        else:
            port, container = self.start_docker_reader(root)
        call = self.connect_mcp(port)
        tcp = docker("exec", container, "cat", "/proc/net/tcp") if container else Path("/proc/net/tcp").read_text()
        self.assertFalse(any(row.split()[1].endswith(":2383") for row in tcp.splitlines()[1:]))
        self.assertEqual(call("list_vaults")["structuredContent"]["vaults"], ["Example"])
        self.assertTrue(call("list_directory", vault="Other")["isError"])
        self.assertFalse(call("get_index_status", vault="Example")["structuredContent"]["comments"]["enabled"])
        self.assertTrue(call("create_comment", vault="Example", path=path, source="test",
                             title="No Redis", body="Never persisted")["isError"])

        def read(name, **parameters):
            return call(name, vault="Example", **parameters)["structuredContent"]

        sync = read("get_sync_status")
        self.assertTrue(sync["ready"])
        self.assertFalse(sync["image_analysis"]["enabled"])
        self.check_health(port)
        self.check_cache(port, enabled=False)
        self.assertEqual(sync["state"], "unconfigured")
        self.assertIsNone(sync["source"])
        self.assertIsNone(sync["observed_at"])
        self.assertIsNone(sync["last_success_at"])
        self.assertEqual(sync["index"]["generation"], 1)
        self.assertTrue(call("get_sync_status", vault="Other")["isError"])
        self.assertTrue(call("get_sync_status", vault="Example", command="sync")["isError"])

        status = read("get_index_status")
        self.assertFalse(status["image_analysis"])
        self.assertEqual(status["vault"], "Example")
        self.assertEqual(status["generation"], 1)
        self.assertEqual(status["eligible_files"], 3)
        self.assertEqual(status["failures"], 0)
        self.assertFalse(status["stale"])
        self.assertEqual(status["last_scan_at"], status["last_complete_scan_at"])
        for key in ("last_scan_at", "last_audit_at"):
            self.assertEqual(datetime.fromisoformat(status[key]).tzinfo, timezone.utc)
        info = read("get_note_info", path=path)
        self.assertEqual(info["vault"], "Example")
        self.assertEqual(info["path"], path)
        self.assertEqual(info["size_bytes"], len(text.encode()))
        self.assertEqual(info["revision"], "sha256:" + hashlib.sha256(text.encode()).hexdigest())
        self.assertEqual(info["indexed_revision"], info["revision"])
        self.assertAlmostEqual(datetime.fromisoformat(info["modified_at"]).timestamp(),
                               (vault / path).stat().st_mtime, delta=1)
        self.assertNotIn("content", info)
        self.assertTrue(call("get_index_status", vault="Other")["isError"])
        self.assertTrue(call("get_note_info", vault="Other", path="Secret.md")["isError"])
        for invalid in (".obsidian/Hidden.md", "../Other/Secret.md", "/etc/passwd", "missing.md"):
            self.assertTrue(call("get_note_info", vault="Example", path=invalid)["isError"])

        page = read("list_directory", limit=1)
        self.assertEqual(page["entries"], [{"path": "Daily Notes", "is_directory": True}])
        page = read("list_directory", offset=page["next_offset"])
        self.assertEqual([e["path"] for e in page["entries"]], ["large.txt", "other.txt"])
        self.assertIsNone(page["next_offset"])
        self.assertTrue(all("comment_count" not in e for e in page["entries"]))
        self.assertEqual(read("list_directory", path="Daily Notes")["entries"][0],
                         {"path": path, "is_directory": False, "comment_count": 0})
        expected = {"path": path, "content": text, "comment_count": 0, "revision": info["revision"]}
        self.assertEqual(read("read_file", path=path), expected)
        daily = read("read_daily_note", date="2024-02-29")
        self.assertEqual(daily, expected)
        day, = read("read_daily_notes", start_date="2024-02-29", end_date="2024-02-29")["days"]
        self.assertEqual({key: day[key] for key in daily}, daily)
        span = dict(start_date="2024-02-28", end_date="2024-02-29", limit=1)
        token = read("list_daily_notes", **span)["next_cursor"]
        layout = settings / "daily-notes.json"
        layout.write_text('{"folder":"Moved"}', encoding="utf-8")
        self.assertTrue(call("list_daily_notes", vault="Example", cursor=token, **span)["isError"])
        self.assertEqual(read("list_daily_notes", **span)["days"][0]["path"], "Moved/2024-02-28.md")
        layout.write_text('{"folder":"Daily Notes"}', encoding="utf-8")
        self.assertEqual(read("read_daily_note", date="2024-02-29"), read("read_file", path=path))
        paths = [path, "missing.md", "../config.yaml", ".obsidian/daily-notes.json", "other.txt"]
        files = read("read_files", paths=paths)["files"]
        self.assertEqual([item["path"] for item in files], paths)
        self.assertEqual(files[0], expected)
        for item in files[1:4]:
            self.assertIn("error", item)
            self.assertNotIn("content", item)
            self.assertNotIn("comment_count", item)
            self.assertNotIn("revision", item)
        self.assertEqual(files[4]["content"], "second")
        self.assertEqual(files[4]["revision"], "sha256:" + hashlib.sha256(b"second").hexdigest())
        special = [r"\\?\C:\private.md", "//server/share/a.md", "OBSIDI~1/a.md",
                   "file:///etc/passwd", "other.txt:stream", "../other.txt", "NUL.md"]
        for item in read("read_files", paths=special)["files"]:
            self.assertIn("error", item)
            self.assertNotIn("content", item)
        batch = read("read_files", paths=["large.txt"] * 5)["files"]
        self.assertIn("content", batch[3])
        self.assertIn("error", batch[4])
        for name, params in [
            ("read_files", {"paths": []}), ("read_files", {"paths": [path] * 17}),
            ("read_daily_note", {"date": "2023-02-29"}), ("read_file", {"path": "/etc/passwd"}),
            ("list_directory", {"path": ".."}), ("list_directory", {"limit": 0}),
        ]:
            self.assertTrue(call(name, vault="Example", **params)["isError"])
        self.check_search(call, vault, path)
        self.check_sections(call, vault)
        self.check_image_previews(call, vault)
        self.check_discovery(call, vault)
        self.check_metadata(call, vault)
        self.check_links(call, vault)
        self.check_weekly_review(call, vault)
        self.check_excerpt_limits(call, vault)
        self.check_videos(call, vault)
        if container:
            self.assertEqual(docker("logs", container), "")

    def check_videos(self, call, vault):
        path = "Videos.md"
        note = vault / path
        note.write_text("![](poster.png)\n[Watch](https://youtu.be/aBc_1234-XY?t=8)\n"
                        "![](https://youtube.com/shorts/abc12345-XY)\n", encoding="utf-8")
        args = dict(vault="Example", path=path)
        outline = call("get_outline", limit=1, **args)["structuredContent"]
        self.assertEqual(len(outline["images"]), 1)
        page = call("get_outline", offset=outline["next_offset"], **args)["structuredContent"]
        self.assertEqual([v["video_index"] for v in page["videos"]], [0, 1])
        self.assertEqual(page["videos"][0], dict(video_index=0, provider="youtube", video_id="aBc_1234-XY",
                                                start_line=2, end_line=2))
        enriched = dict(**args, include_analysis=True, max_wait_seconds=30)
        section = call("read_section", start_line=3, context_lines=2, **enriched)["structuredContent"]
        item, = section["analysis"]["items"]
        self.assertEqual((item["kind"], item["index"], item["line"], item["status"]), ("video", 1, 3, "disabled"))
        self.assertEqual(section["start_line"], 1)
        first = call("read_files", vault="Example", paths=[path, "Missing.md", path],
                     include_analysis=True)["structuredContent"]
        self.assertIn("error", first["files"][1])
        self.assertEqual(first["analysis"]["next_offset"], 4)
        rest = call("read_files", vault="Example", paths=[path, "Missing.md", path],
                    include_analysis=True, analysis_offset=4)["structuredContent"]["analysis"]
        self.assertIsNone(rest["next_offset"])
        self.assertEqual([i["line"] for i in rest["items"]], [2, 3])
        for invalid in [dict(max_wait_seconds=1), dict(analysis_offset=0),
                        dict(include_analysis=True, max_wait_seconds=31), dict(unknown_field=True)]:
            self.assertTrue(call("read_file", **args, **invalid)["isError"])
        args.update(video_index=0, revision=outline["revision"])
        record = call("get_video_metadata", **args)["structuredContent"]
        self.assertIsNone(record["analysis"])
        self.assertEqual(record, call("get_video_metadata", max_wait_seconds=30, **args)["structuredContent"])
        self.assertTrue(call("get_video_metadata", max_wait_seconds=31, **args)["isError"])
        self.assertEqual((record["status"], record["metadata"], record["line"]), ("disabled", None, 2))
        for invalid in [dict(video_index=2), dict(path="../Videos.md"), dict(path="https://youtu.be/aBc_1234-XY")]:
            self.assertTrue(call("get_video_metadata", **(args | invalid))["isError"])
        note.write_text("![](https://youtu.be/abc12345-XY)", encoding="utf-8")
        self.assertTrue(call("get_video_metadata", **args)["isError"])
        note.unlink()
        self.assertTrue(call("get_video_metadata", **args)["isError"])

    def check_excerpt_limits(self, call, vault):
        def request(tool, **kwargs):
            result = call(tool, vault="Example", limit=20, **kwargs)
            encoded = json.dumps(result, ensure_ascii=False, separators=(",", ":")).encode()
            self.assertLessEqual(len(encoded), 256 * 1024)
            return result["structuredContent"]

        root = "Excerpts.md"
        paths = [f"Budget{i:02}.md" for i in range(20)]
        # Multibyte text plus quotes and backslashes exercise both JSON copies.
        passage = "excerptneedle " + ('🎨' * 7 + '"\\ ') * 440
        for path in paths:
            (vault / path).write_text(passage, encoding="utf-8")
        (vault / root).write_text(" ".join(f"[[{p}]]" for p in paths), encoding="utf-8")
        deadline = time.monotonic() + 20
        while True:
            response = call("get_note_context", vault="Example", path=root, limit=20)
            if len(response.get("structuredContent", {}).get("neighbors", [])) == len(paths):
                break
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.2)

        for tool, args, maximum, key, flag, field in [
            ("search_notes", {"query": "excerptneedle"}, 2048, "results", "truncated", "snippet"),
            ("get_note_context", {"path": root}, 4096, "neighbors", "more_neighbors", "excerpt"),
        ]:
            for size in [0, maximum + 1]:
                self.assertTrue(call(tool, vault="Example", excerpt_length=size, **args)["isError"])
            short = request(tool, excerpt_length=1, **args)
            self.assertEqual([row["path"] for row in short[key]], paths)
            self.assertTrue(all(row[field] == "e" for row in short[key]))
            self.assertFalse(short.get(flag))
            long = request(tool, excerpt_length=maximum, **args)
            self.assertTrue(long[flag])
            self.assertTrue(0 < len(long[key]) < len(paths))
            self.assertEqual([row["path"] for row in long[key]], paths[:len(long[key])])
            if tool == "search_notes":
                self.assertFalse(short["has_more"])
                self.assertIsNone(short["next_cursor"])
                self.assertEqual(long["total_matches"], len(paths))
                self.assertTrue(long["has_more"])
                rest = request(tool, cursor=long["next_cursor"], excerpt_length=1, **args)
                self.assertEqual([row["path"] for row in long[key] + rest[key]], paths)
                self.assertFalse(rest["has_more"])
                self.assertIsNone(rest["next_cursor"])
            for row in long[key]:
                self.assertTrue(maximum - 12 <= len(row[field]) <= maximum)
                self.assertTrue(passage.startswith(row[field]))

    def check_weekly_review(self, call, vault):
        def read(tool, **args):
            return call(tool, vault="Example", **args)["structuredContent"]

        tasks = read("list_task_changes")
        self.assertTrue(tasks["baseline"])
        self.assertEqual(read("list_task_changes", cursor=tasks["next_cursor"])["changes"], [])
        self.assertTrue(call("list_task_changes", vault="Example", include_subheadings=False)["isError"])
        media = read("list_media_changes")
        self.assertTrue(media["baseline"])
        self.assertEqual(media["changes"], [])
        self.assertEqual(read("list_media_changes", cursor=media["next_cursor"])["changes"], [])
        self.assertTrue(call("list_media_changes", vault="Example", cursor="invalid")["isError"])
        start = read("list_changes")
        self.assertTrue(start["baseline"])
        self.assertEqual(start["changes"], [])
        token = start["next_cursor"]
        daily = "Daily Notes/2024-04-02.md"
        project = "Release.md"
        (vault / daily).write_text(
            "---\ntags: [team]\n---\n# Sprint\n## Next\n- [ ] Draft #work/api 📅 2024-04-03\n"
            "\t- [/] Ask for feedback\n\t\t- [ ] Follow up\n~~~\n- [ ] code\n~~~\n", encoding="utf-8")
        (vault / project).write_text("- [X] Publish ✅ 2024-04-07\n- [ ] Later 📅 2024-04-08\n", encoding="utf-8")

        def wait_for_changes(cursor, expected):
            deadline = time.monotonic() + 15
            found = {}
            while True:
                page = read("list_changes", cursor=cursor, limit=1)
                self.assertFalse(page["baseline"])
                cursor = page["next_cursor"]
                for event in page["changes"]:
                    found[event["path"]] = event
                if expected <= found.keys() and not page["has_more"]:
                    return cursor, found
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)

        checkpoint, changed = wait_for_changes(token, {daily, project})
        self.assertEqual(changed[daily]["kind"], "created")
        week = dict(start_date="2024-04-01", end_date="2024-04-07")
        days = read("read_daily_notes", **week)["days"]
        self.assertEqual(sum(d["status"] == "missing" for d in days), 6)
        self.assertEqual(days[1]["revision"], changed[daily]["revision"])
        first = read("list_tasks", path=days[1]["path"], limit=1)
        tail = read("list_tasks", path=daily, cursor=first["next_cursor"])
        tasks = first["tasks"] + tail["tasks"]
        self.assertEqual([t["marker"] for t in tasks], [" ", "/", " "])
        self.assertEqual([t["line"] for t in tasks], [6, 7, 8])
        self.assertEqual(tasks[1]["status"], "custom")
        self.assertIsNone(tasks[2]["due"])
        self.assertEqual(tasks[0]["heading_path"], ["Sprint", "Next"])
        self.assertEqual([(t["parent_line"], t["depth"], t["child_count"], t["end_line"]) for t in tasks],
                         [(None, 0, 1, 8), (6, 1, 1, 8), (7, 2, 0, 8)])
        self.assertTrue(all(t["heading_line"] == 5 for t in tasks))
        pin = dict(path=daily, revision=tasks[0]["revision"])
        outline = read("get_outline", include_blocks=True, **pin)
        catalog = read("list_blocks", **pin)["blocks"]
        self.assertEqual(outline["document_blocks"], catalog)
        group = read("list_blocks", **pin, parent_ref=tasks[0]["list_ref"])["blocks"]
        self.assertEqual([b["block_ref"] for b in group], [tasks[0]["block_ref"]])
        self.assertEqual(read("list_tasks", **pin, list_ref=tasks[0]["list_ref"])["tasks"], tasks[:1])
        self.assertEqual(read("read_section", **pin, block_ref=tasks[0]["block_ref"])["end_line"], 8)
        self.assertEqual([(h["start_line"], h["direct_end_line"], h["direct_task_count"])
                          for h in outline["headings"]], [(4, 4, 0), (5, 11, 3)])
        self.assertEqual(read("list_tasks", **pin, heading_path=["Next"])["tasks"], tasks)
        self.assertEqual(read("list_tasks", heading_path=["Sprint", "Next"], depth=0)["tasks"], [tasks[0]])
        self.assertEqual(read("list_tasks", **pin, heading_line=4, include_subheadings=False)["tasks"], [])
        self.assertEqual(read("list_tasks", **pin, heading_line=5, parent_line=6)["tasks"], [tasks[1]])
        self.assertEqual(read("list_tasks", **pin, parent_line=6, include_descendants=True)["tasks"], tasks[1:])
        group = read("read_section", **pin, start_line=tasks[0]["line"], end_line=tasks[0]["end_line"])
        self.assertIn("Ask for feedback", group["content"])
        self.assertIn("Follow up", group["content"])
        self.assertNotIn("code", group["content"])
        due, = read("list_tasks", status="open", folder="Daily Notes", tags=["TEAM", "#work"], **week)["tasks"]
        self.assertEqual(due, tasks[0])
        self.assertEqual(read("list_tasks", tags=["work"], include_subtags=False)["tasks"], [])
        self.assertEqual(read("list_tasks", marker="/")["tasks"], [tasks[1]])
        completed, = read("list_tasks", status="completed", date_field="done", **week)["tasks"]
        self.assertEqual((completed["path"], completed["done"]), (project, "2024-04-07"))
        section = read("read_section", path=daily, revision=due["revision"], start_line=due["line"])
        self.assertIn("Draft", section["content"])
        for args in [dict(path="../X.md"), dict(folder=".hidden"), dict(limit=0),
                     dict(status="custom", marker="X"), dict(start_date="2024-02-30"),
                     dict(start_date="2024-01-02", end_date="2024-01-01"),
                     dict(cursor=first["next_cursor"]), dict(update=True),
                     dict(path=daily, cursor=first["next_cursor"], depth=0),
                     dict(path=daily, cursor=first["next_cursor"], heading_path=["Next"]),
                     dict(**pin, parent_line=5), dict(**pin, heading_line=6),
                     dict(path=daily, parent_line=6), dict(**pin, heading_path=[]),
                     dict(**pin, heading_line=4, heading_path=["Sprint"])]:
            self.assertTrue(call("list_tasks", vault="Example", **args)["isError"])
        for args in [dict(cursor="invalid"), dict(cursor=first["next_cursor"]), dict(limit=51)]:
            self.assertTrue(call("list_changes", vault="Example", **args)["isError"])
        moved = "Archived release.md"
        (vault / project).rename(vault / moved)
        checkpoint, changes = wait_for_changes(checkpoint, {moved})
        self.assertNotIn(project, changes)
        rename = changes[moved]
        self.assertEqual(rename["kind"], "renamed")
        self.assertEqual(rename["previous_path"], project)
        self.assertEqual(rename["previous_revision"], changed[project]["revision"])
        self.assertEqual(rename["revision"], rename["previous_revision"])
        self.assertEqual(rename["rename_basis"], "exact")
        self.assertEqual(rename["similarity"], 1.0)
        (vault / daily).write_text("- [x] Draft\n", encoding="utf-8")
        (vault / moved).unlink()
        _, changed = wait_for_changes(checkpoint, {daily, moved})
        self.assertEqual(changed[daily]["kind"], "modified")
        self.assertEqual(changed[daily]["previous_revision"], due["revision"])
        self.assertEqual(changed[moved]["kind"], "removed")
        self.assertFalse(read("list_tasks", path=daily, status="open")["tasks"])
        self.assertTrue(call("list_tasks", vault="Example", **pin, parent_line=6)["isError"])
        self.assertTrue(call("list_tasks", vault="Example", path=daily, cursor=first["next_cursor"])["isError"])

    def check_links(self, call, vault):
        def read(tool, **args):
            return call(tool, vault="Example", **args)["structuredContent"]

        def wait_for(path, status):
            deadline = time.monotonic() + 15
            while read("resolve_link", link=path)["status"] != status:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)

        source, target = "Index.md", "Map.md"
        (vault / "Guide.pdf").write_bytes(b"\0")
        (vault / "Spare.PDF").write_bytes(b"\0")
        (vault / target).write_text("---\nalias: Atlas\n---\n# Route\nPlatform ^arrival\n[[Index]]",
                                    encoding="utf-8")
        (vault / source).write_text("# Start\n[[Map#Route|Trip]]\n![[Atlas#^arrival]]\n"
                                    "[Future](Updated.md)\n![[Guide.pdf]]\n", encoding="utf-8")
        intro = "é " * 150 + "Works with"
        expression = "`= this.summary`"
        (vault / "Excerpt.md").write_text(
            f"{expression}\n{intro} [[Another project]]. "
            "Published [here](https://example.org/article?token=hidden#section).",
            encoding="utf-8")
        wait_for("Excerpt", "resolved")
        excerpt = read("get_note_context", path="Excerpt.md")
        self.assertEqual((excerpt["line"], excerpt["excerpt"]), (2, intro))
        expanded = read("get_note_context", path="Excerpt.md", excerpt_length=4096)
        self.assertEqual(expanded["excerpt"], intro + " [[Another project]]. Published here.")
        original = read("read_section", path="Excerpt.md", revision=excerpt["revision"], start_line=1)
        self.assertEqual(original["content"].strip(), expression)
        wait_for("Index", "resolved")
        wait_for("Atlas", "resolved")
        first = read("get_links", path=source, limit=1)
        self.assertTrue(first["next_cursor"])
        row, = first["links"]
        self.assertEqual((row["line"], row["label"], row["syntax"]), (2, "Trip", "wiki"))
        resolved = read("resolve_link", link="[[Map#Route|Trip]]", source_path=source,
                        revision=first["revision"])
        self.assertEqual(resolved["path"], target)
        self.assertEqual(resolved["range"], {"start_line": 4, "end_line": 6})
        fragment = read("read_section", path=target, revision=resolved["revision"], **resolved["range"])
        self.assertIn("Platform", fragment["content"])
        more = read("get_links", path=source, cursor=first["next_cursor"])
        block, future, attachment = more["links"]
        self.assertTrue(block["embed"])
        self.assertEqual(block["resolution"]["range"]["start_line"], 5)
        self.assertEqual(future["resolution"]["status"], "unresolved")
        self.assertEqual(attachment["resolution"]["kind"], "attachment")
        self.assertEqual(len(read("get_backlinks", path="Guide.pdf")["links"]), 1)
        attachments = read("list_attachments", format="pdf", min_bytes=1, max_bytes=1)["attachments"]
        self.assertEqual([a["path"] for a in attachments], ["Guide.pdf", "Spare.PDF"])
        info = read("get_attachment_info", path="Guide.pdf")
        self.assertEqual(info["revision"], "sha256:" + hashlib.sha256(b"\0").hexdigest())
        references = read("get_attachment_references", path="Guide.pdf")["references"]
        self.assertEqual(references, info["references"])
        link, = references
        self.assertEqual(link["source_path"], source)
        self.assertIn("Guide.pdf", read("read_section", path=source, revision=link["source_revision"],
                                       block_ref=link["block_ref"])["content"])
        unused, = read("find_unreferenced_attachments", format="pdf")["attachments"]
        self.assertEqual(unused["path"], "Spare.PDF")
        group, = read("find_duplicate_attachments", format="pdf")["groups"]
        self.assertEqual(group["paths"], ["Guide.pdf", "Spare.PDF"])
        back = read("get_backlinks", path=target, revision=resolved["revision"])
        self.assertEqual([r["line"] for r in back["links"]], [2, 3])
        context = read("get_note_context", path=source)
        self.assertEqual(context["unresolved_count"], 1)
        self.assertEqual([n["path"] for n in context["neighbors"]], ["Guide.pdf", target])
        self.assertEqual(context["neighbors"][1]["direction"], "both")
        for tool, args in [
            ("get_backlinks", dict(path=source, cursor=first["next_cursor"])),
            ("get_links", dict(path=target, cursor=first["next_cursor"])),
            ("resolve_link", dict(link="../Other/Secret.md", source_path=source)),
            ("get_note_context", dict(path=source, limit=21)),
            ("get_note_context", dict(path=source, revision="old")),
            ("get_links", dict(path=source, recursive=True)),
        ]:
            self.assertTrue(call(tool, vault="Example", **args)["isError"])
        (vault / target).rename(vault / "Updated.md")
        wait_for("Updated", "resolved")
        self.assertEqual(read("resolve_link", link="Map")["status"], "unresolved")
        self.assertTrue(call("get_links", vault="Example", path=source, cursor=first["next_cursor"])["isError"])
        self.assertEqual([r["line"] for r in read("get_backlinks", path="Updated.md")["links"]], [3, 4])

    def check_metadata(self, call, vault):
        def read(tool, **args):
            return call(tool, vault="Example", **args)["structuredContent"]

        note = vault / "New" / "Details.md"
        note.write_text("---\naliases: [Trip]\ntags: [Travel/Café, travel/café]\n"
                        "ready: true\nseats: 2.0\nowner:\nroute: {stops: [A, B]}\n---\n"
                        "A bicycle #Day #travel/café\nBoard at 9:30.\n"
                        "%% #private %% and `#code`", encoding="utf-8")
        (vault / "New" / "Other.md").write_text("---\nseats: '2'\n---\n#travelogue #day", encoding="utf-8")
        info = read("get_note_info", path="New/Details.md")
        self.assertEqual(info["aliases"], ["Trip"])
        self.assertEqual(info["tags"], ["day", "travel/café"])
        self.assertEqual(info["properties"]["route"], {"stops": ["A", "B"]})
        self.assertIs(info["properties"]["ready"], True)
        self.assertIsNone(info["warning"])

        def wait_for_tag(name):
            deadline = time.monotonic() + 15
            while True:
                counts = {item["tag"]: item["count"] for item in read("list_tags")["tags"]}
                if counts.get(name) == 1 and counts.get("day") == 2:
                    return counts
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)

        counts = wait_for_tag("travel/café")
        self.assertNotIn("private", counts)
        first = read("list_tags", limit=1)
        self.assertTrue(first["next_cursor"])
        rest = read("list_tags", cursor=first["next_cursor"])
        self.assertEqual(first["tags"] + rest["tags"], read("list_tags")["tags"])
        props = {p["name"]: p for p in read("list_properties")["properties"]}
        self.assertEqual(props["seats"]["count"], 2)
        self.assertEqual(props["seats"]["types"], {"number": 1, "string": 1})
        self.assertEqual(props["owner"]["types"], {"null": 1})
        match, = read("search_notes", query="bicycel", folder="New", tags=["#TRAVEL", "day"],
                      properties={"ready": True, "seats": 2}, has_properties=["owner"],
                      since=info["modified_at"], phrase="Board at 9:30.", exclude=["obsolete"],
                      exclude_tags=["archive"], exclude_folders=["New/Old"], limit=1)["results"]
        self.assertEqual((match["path"], match["line"], match["revision"]),
                         ("New/Details.md", 10, info["revision"]))
        self.assertFalse(read("search_notes", tags=["travel"], include_subtags=False)["results"])
        self.assertEqual(len(read("search_notes", tags=["travel"])["results"]), 1)
        self.assertFalse(read("search_notes", tags=["travel"], exclude_tags=["day"])["results"])
        self.assertFalse(read("search_notes", phrase="Board at 9:30.", exclude=["bicycle"])["results"])
        for tool, args in [
            ("list_properties", {"cursor": first["next_cursor"]}), ("list_tags", {"limit": 101}),
            ("list_tags", {"unknown": "test"}), ("search_notes", {"tags": ["bad//tag"]}),
            ("search_notes", {}), ("search_notes", {"query": "bicycle", "folder": "../Other"}),
            ("search_notes", {"since": "2025-01-01"}),
        ]:
            self.assertTrue(call(tool, vault="Example", **args)["isError"])
        note.write_bytes(b"---\raliases: [42, Desk]\rtags: [day, revised]\rseats: 4\r---\rBody")
        revised = read("get_note_info", path="New/Details.md")
        self.assertTrue(revised["warning"])
        self.assertEqual(revised["aliases"], ["Desk"])
        self.assertEqual(revised["properties"]["seats"], 4)
        wait_for_tag("revised")
        result, = read("search_notes", properties={"seats": 4}, tags=["revised"])["results"]
        self.assertEqual(result["revision"], revised["revision"])
        note.write_text("---\ninvalid: [\n---\n#replaced #day searchablebody", encoding="utf-8")
        changed = read("get_note_info", path="New/Details.md")
        self.assertTrue(changed["warning"])
        self.assertEqual(changed["properties"], {})
        self.assertNotEqual(info["revision"], changed["revision"])
        self.assertNotIn("travel/café", wait_for_tag("replaced"))
        self.assertTrue(call("list_tags", vault="Example", cursor=first["next_cursor"])["isError"])
        self.assertTrue(read("search_notes", query="searchablebody")["results"])

    def check_discovery(self, call, vault):
        def read(tool, **args):
            return call(tool, vault="Example", **args)["structuredContent"]

        window = dict(start_date="2024-02-28", end_date="2024-03-01")
        first = read("list_daily_notes", **window, limit=2)
        self.assertEqual([item["status"] for item in first["days"]], ["missing", "found"])
        self.assertNotIn("content", first["days"][1])
        self.assertEqual(first["days"][1]["comment_count"], 0)
        self.assertNotIn("comment_count", first["days"][0])
        last = read("list_daily_notes", **window, cursor=first["next_cursor"])
        self.assertIsNone(last["next_cursor"])
        self.assertEqual(last["days"], [{"date": "2024-03-01", "path": "Daily Notes/2024-03-01.md",
                                         "status": "missing"}])
        days = read("read_daily_notes", **window)["days"]
        self.assertEqual(days[1]["revision"], first["days"][1]["revision"])
        self.assertEqual(days[1]["content"], read("read_daily_note", date="2024-02-29")["content"])
        self.assertFalse((vault / last["days"][0]["path"]).exists())

        folder = vault / "Daily Notes"
        for i in range(1, 6):
            (folder / f"2024-03-0{i}.md").write_bytes(b"x" * (256 * 1024))
        (folder / "2024-03-06.md").write_bytes(b"\xff")
        (folder / "2024-03-07.md").write_bytes(b"x" * (256 * 1024 + 1))
        (folder / "2024-03-08.md").write_bytes(b"")
        days = read("read_daily_notes", start_date="2024-03-01", end_date="2024-03-16")["days"]
        self.assertEqual(len(days), 16)
        for number, day in enumerate(days, 1):
            date = f"2024-03-{number:02d}"
            self.assertEqual((day["date"], day["path"]), (date, f"Daily Notes/{date}.md"))
        self.assertEqual(sum(len(d.get("content", "")) for d in days), 1024 * 1024)
        self.assertIn("1 MiB", days[4]["error"])
        self.assertIn("UTF-8", days[5]["error"])
        self.assertIn("256 KiB", days[6]["error"])
        self.assertEqual(days[7]["content"], "")
        # Same-size replacements should be readable immediately, without waiting for indexing.
        for raw in (b"one\r\n", b"two\r\n", b""):
            (folder / "2024-03-08.md").write_bytes(raw)
            daily = read("read_daily_note", date="2024-03-08")
            self.assertEqual(daily["content"].encode(), raw)
            self.assertEqual(daily["revision"], "sha256:" + hashlib.sha256(raw).hexdigest())

        for tool, args in [
            ("read_daily_notes", dict(start_date="2024-03-01", end_date="2024-03-17")),
            ("list_daily_notes", dict(start_date="2024-03-01", end_date="2024-02-29")),
            ("list_daily_notes", dict(window, limit=32)), ("read_daily_notes", dict(window, create=True)),
            ("find_notes", dict(query=" ")), ("find_notes", dict(query="a", limit=51)),
            ("list_recent_notes", dict(since="2024-02-28T00:00:00")),
            ("list_recent_notes", dict(cursor="invalid")),
        ]:
            self.assertTrue(call(tool, vault="Example", **args)["isError"])

        note = vault / "Notes.md"
        note.write_text("---\naliases: [Café]\ntitle: Log\n---\nbodyonly", encoding="utf-8")
        (vault / "New" / "Names.md").write_text("---\nalias: Café\n---\n# Plan", encoding="utf-8")

        def wait_for(count):
            deadline = time.monotonic() + 15
            while len(read("find_notes", query="cafe")["notes"]) != count:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)

        wait_for(2)
        self.assertEqual(read("find_notes", query="bodyonly")["notes"], [])
        self.assertEqual(read("find_notes", query="Hidden")["notes"], [])
        cursor = read("find_notes", query="cafe", limit=1)["next_cursor"]
        self.assertTrue(cursor)
        page = read("find_notes", query="cafe", cursor=cursor)
        self.assertIsNone(page["next_cursor"])
        item, = page["notes"]
        self.assertEqual((item["path"], item["title"], item["aliases"]), ("Notes.md", "Log", ["Café"]))
        self.assertTrue(call("find_notes", vault="Example", query="Log", cursor=cursor)["isError"])
        self.assertTrue(call("list_recent_notes", vault="Example", cursor=cursor)["isError"])
        recent = read("list_recent_notes", limit=1)
        stamp = recent["notes"][0]["modified_at"]
        self.assertNotIn(recent["notes"][0], read("list_recent_notes", before=stamp)["notes"])
        self.assertIn(recent["notes"][0], read("list_recent_notes", since=stamp)["notes"])
        second = read("list_recent_notes", limit=1, cursor=recent["next_cursor"])
        self.assertNotEqual(second["notes"][0]["path"], recent["notes"][0]["path"])
        note.unlink()
        wait_for(1)
        self.assertTrue(call("find_notes", vault="Example", query="cafe", cursor=cursor)["isError"])

    def check_image_previews(self, call, vault):
        import base64
        import struct
        import zlib

        # A real, uncompressed PNG below the reader limit but over 8 MiB in Base64.
        def chunk(kind, data):
            return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

        header = struct.pack(">IIBBBBB", 2048, 1080, 8, 2, 0, 0, 0)
        rows = (b"\0" + b"\x1f\xaa\xff" * 2048) * 1080
        png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
               + chunk(b"IDAT", zlib.compress(rows, level=0)) + chunk(b"IEND", b""))
        self.assertGreater(len(base64.b64encode(png)), 8 * 1024 * 1024)
        image = vault / "Large.png"
        note = vault / "Large.md"
        image.write_bytes(png)
        note.write_text("![[Large.png]]")
        revision = call("get_outline", vault="Example", path=note.name)["structuredContent"]["revision"]
        direct = {"path": image.name}
        embed = {"path": note.name, "image_index": 0, "revision": revision}

        def read(**args):
            return call("read_image", vault="Example", **args)

        try:
            expected = None
            for args in (direct, embed):
                blocks = read(**args)["content"]
                self.assertEqual(len(blocks), 2)
                preview, label = blocks
                self.assertEqual((preview["type"], preview["mimeType"]), ("image", "image/png"))
                data = base64.b64decode(preview["data"], validate=True)
                self.assertEqual(struct.unpack(">II", data[16:24]), (1024, 540))
                self.assertIn("preview", label["text"])
                self.assertIn(str(len(png)), label["text"])
                self.assertLess(len(json.dumps(blocks)), 7 * 1024 * 1024)
                if expected is not None:
                    self.assertEqual(data, expected)
                expected = data
                original, = read(**args, mode="original")["content"]
                self.assertTrue(base64.b64decode(original["data"]) == png)
            deadline = time.monotonic() + 15
            while True:
                probe = call("get_attachment_info", vault="Example", path=image.name)
                if not probe.get("isError") and probe["structuredContent"]["reference_count"] == 1:
                    break
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)
            info = probe["structuredContent"]
            self.assertEqual((info["image"]["width"], info["image"]["height"]), (2048, 1080))
            self.assertEqual(info["image"]["sha256"], hashlib.sha256(png).hexdigest())
            self.assertEqual(info["references"][0]["image_index"], 0)
            self.assertEqual(len(read(**direct, mode="preview")["content"]), 2)
            self.assertTrue(read(**direct, mode="invalid")["isError"])
            self.assertTrue(read(path=note.name, image_index=0, revision="old", mode="preview")["isError"])
        finally:
            image.unlink()
            note.unlink()

    def check_sections(self, call, vault):
        name = "Plan.md"
        note = vault / name
        lines = [
            "# Café", "## Review", "First paragraph", "decisionkeyword ^decision-1",
            "![[diagram.png|200]] ![chart](chart.jpg)", "### Detail", "child",
            "## Review", "~~~", "# Ignored", "~~~", "# Final", "last",
        ]
        text = "\r\n".join(lines)
        note.write_bytes(text.encode())

        def read(tool="read_section", **args):
            return call(tool, vault="Example", path=name, **args)["structuredContent"]

        outline = read("get_outline", limit=2)
        revision = outline["revision"]
        self.assertEqual(revision, "sha256:" + hashlib.sha256(text.encode()).hexdigest())
        self.assertTrue(outline["headings"][1].pop("block_ref"))
        self.assertTrue(outline["headings"][1].pop("content_hash"))
        self.assertEqual(outline["headings"][1], {
            "title": "Review", "level": 2, "parent_line": 1, "start_line": 2, "end_line": 7,
            "direct_end_line": 5, "direct_task_count": 0,
        })
        more = read("get_outline", offset=outline["next_offset"], revision=revision)
        self.assertEqual([h["title"] for h in more["headings"]], ["Detail", "Review", "Final"])
        self.assertEqual(more["blocks"], [{"block_id": "decision-1", "start_line": 3, "end_line": 4}])
        self.assertEqual([i["target"] for i in more["images"]], ["diagram.png", "chart.jpg"])
        self.assertEqual([i["image_index"] for i in more["images"]], [0, 1])
        result = read("get_image_description", image_index=1, revision=revision)
        self.assertEqual(result, read("get_image_description", image_index=1, max_wait_seconds=30))
        self.assertTrue(call("get_image_description", path=name, vault="Example", image_index=1,
                             max_wait_seconds=31)["isError"])
        self.assertEqual(result, {"vault": "Example", "path": name, "revision": revision,
                                  "line": 5, "image_index": 1, "status": "disabled", "description": None,
                                  "reason": "image_analysis_disabled", "retryable": False})
        for args in [{"path": name, "image_index": 2}, {"path": name, "image_index": 0, "revision": "old"},
                     {"path": name}, {"path": "../Plan.md", "image_index": 0},
                     {"path": "https://example.org/test.png", "image_index": 0}]:
            self.assertTrue(call("get_image_description", vault="Example", **args)["isError"])
        import base64
        png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+c9XcAAAAASUVORK5CYII="
        (vault / "diagram.png").write_bytes(base64.b64decode(png))
        (vault / "inline.md").write_text(f"![](data:image/png;base64,{png})\n![](https://example.org/test)")
        for args in [{"path": "diagram.png"}, {"path": name, "image_index": 0, "revision": revision},
                     {"path": "inline.md", "image_index": 0}]:
            data = base64.b64decode(png)
            info = call("get_image_metadata", vault="Example", **args)["structuredContent"]
            self.assertEqual(info, dict(format="png", mime_type="image/png", width=1, height=1,
                                        size_bytes=len(data), sha256=hashlib.sha256(data).hexdigest()))
            image = call("read_image", vault="Example", **args)["content"][0]
            self.assertEqual((image["type"], image["mimeType"], image["data"]), ("image", "image/png", png))
        for args in [{"path": "inline.md", "image_index": 1}, {"path": name, "image_index": 0, "revision": "old"},
                     {"path": "../diagram.png"}, {"path": ".obsidian/hidden.png"}, {"path": name}]:
            self.assertTrue(call("get_image_metadata", vault="Example", **args)["isError"])
            self.assertTrue(call("read_image", vault="Example", **args)["isError"])
        for args in [{"path": "https://example.org/test.png?token=private"},
                     {"path": "HtTp://example.org/test.png", "image_index": 0}]:
            denied = call("read_image", vault="Example", **args)
            self.assertTrue(denied["isError"])
            message = denied["content"][0]["text"]
            for hint in ("embedded in a Markdown note", "get_outline", "image_index"):
                self.assertIn(hint, message)
            self.assertNotIn("example.org", message)
            self.assertNotIn("private", message)
        (vault / "attachment.txt").write_text("![](https://example.org/test)")
        denied = call("read_image", vault="Example", path="attachment.txt", image_index=0)
        self.assertTrue(denied["isError"])
        self.assertIn("Markdown note", denied["content"][0]["text"])
        self.assertIsNone(more["next_offset"])
        duplicate = read(heading_path=["Café", "Review"])
        self.assertEqual(duplicate["status"], "ambiguous")
        self.assertNotIn("content", duplicate)
        self.assertEqual(duplicate["alternatives"], [
            {"start_line": 2, "end_line": 7}, {"start_line": 8, "end_line": 11},
        ])
        first = read(**duplicate["alternatives"][0], revision=revision)
        self.assertEqual(first["content"], "\r\n".join(lines[1:7]) + "\r\n")
        self.assertEqual(first["heading_path"], ["Café", "Review"])
        self.assertEqual(read(heading_path=["Café", "Review", "Detail"])["content"], "### Detail\r\nchild\r\n")
        self.assertEqual(read(block_id="^decision-1")["content"], "First paragraph\r\ndecisionkeyword ^decision-1\r\n")
        self.assertEqual(read(start_line=13, context_lines=1)["content"], "# Final\r\nlast")
        for args in [{}, {"start_line": 1, "block_id": "decision-1"}, {"heading_path": ["Ignored"]},
                     {"end_line": 2}, {"start_line": 0}, {"start_line": 2, "end_line": 1},
                     {"start_line": 14}, {"start_line": 1, "context_lines": 51}, {"unknown": 1}]:
            self.assertTrue(call("read_section", vault="Example", path=name, **args)["isError"])
        for tool, args in [("get_outline", {}), ("read_section", {"start_line": 1})]:
            for invalid in [".obsidian/Hidden.md", "../Other/Secret.md", "missing.md"]:
                self.assertTrue(call(tool, vault="Example", path=invalid, **args)["isError"])
        for args in [{"limit": 0}, {"limit": 201}, {"offset": 1000}]:
            self.assertTrue(call("get_outline", vault="Example", path=name, **args)["isError"])
        deadline = time.monotonic() + 15
        while True:
            hits = call("search_notes", vault="Example", query="decisionkeyword")["structuredContent"]["results"]
            if hits:
                break
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.2)
        hit, = hits
        self.assertEqual((hit["revision"], hit["line"]), (revision, 4))
        passage = read(start_line=hit["line"], context_lines=1, revision=hit["revision"])
        self.assertEqual(passage["content"], "\r\n".join(lines[2:5]) + "\r\n")
        note.write_bytes(("moved\r\n" + text).encode())
        for tool, args in [("read_section", {"start_line": 4}), ("get_outline", {"offset": 2})]:
            stale = call(tool, vault="Example", path=name, revision=revision, **args)
            self.assertTrue(stale["isError"])
            self.assertIn("Revision mismatch", str(stale["content"]))
        self.assertEqual(read(block_id="decision-1")["start_line"], 4)
        # A page can stop at the destination byte limit before its entry limit.
        target = "a" * 4092 + ".png"
        # Mix inline and reference links to stay within the Markdown parser's
        # separate limit on how much reference text it expands.
        note.write_text(f"![label]({target})\n" * 45 + "![label][ref]\n" * 20 +
                        "\n[ref]: " + target, encoding="utf-8")
        page = read("get_outline")
        self.assertEqual(len(page["images"]), 64)
        self.assertEqual(page["next_offset"], 64)
        last = read("get_outline", offset=page["next_offset"], revision=page["revision"])
        self.assertIsNone(last["next_offset"])
        image, = last["images"]
        self.assertEqual((image["image_index"], image["target"]), (64, target))
        note.unlink()
        self.assertTrue(call("get_outline", vault="Example", path=name)["isError"])

    def check_search(self, call, vault, path):
        def search(query, **kwargs):
            return call("search_notes", query=query, **kwargs)["structuredContent"]["results"]

        hit, = search("Where did the child purchase a bicycel?", limit=1)
        self.assertEqual((hit["vault"], hit["path"]), ("Example", path))
        self.assertEqual(hit["matched_terms"], ["children", "bought", "bicycles"])
        self.assertIn("Children bought bicycles.", hit["snippet"])
        self.assertEqual([hit["snippet"][a:b] for a, b in hit["snippet_ranges"]],
                         ["Children", "bought", "bicycles"])
        self.assertEqual(hit["line"], 2)
        calendar = call("search_notes", vault="Example", folder="Daily Notes", source="note_text",
                        phrase="Children", sort="daily_date_desc")["structuredContent"]
        self.assertEqual(calendar["total_matches"], 1)
        self.assertEqual(calendar["results"][0]["daily_date"], "2024-02-29")
        self.assertFalse(calendar["has_more"])
        self.assertIsNone(calendar["next_cursor"])
        self.assertTrue(call("search_notes", query="child", cursor="invalid")["isError"])
        self.assertTrue(call("search_notes", query="child", sort="invalid")["isError"])
        self.assertFalse(search("hiddenkeyword"))
        self.assertFalse(search("outsidekeyword"))
        for args in [{"query": " "}, {"query": "test", "vault": "Other"}, {"query": "a", "limit": 51}]:
            self.assertTrue(call("search_notes", **args)["isError"])

        def await_paths(term, paths):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                hits = search(term, vault="Example")
                if [item["path"] for item in hits] == paths:
                    return
                time.sleep(0.2)
            self.fail(f"Index did not converge for {term}")

        # In Docker mode, host writes also exercise the read-only bind mount.
        note = vault / "New" / "Plan.md"
        note.parent.mkdir()
        note.write_text("blueprints", encoding="utf-8")
        await_paths("blueprints", ["New/Plan.md"])
        status = call("get_index_status", vault="Example")["structuredContent"]
        self.assertEqual(status["eligible_files"], 4)
        self.assertGreater(status["generation"], 1)
        before = call("get_note_info", vault="Example", path="New/Plan.md")["structuredContent"]
        note.write_text("waterfalls", encoding="utf-8")  # same byte count
        await_paths("waterfalls", ["New/Plan.md"])
        after = call("get_note_info", vault="Example", path="New/Plan.md")["structuredContent"]
        self.assertNotEqual(before["revision"], after["revision"])
        self.assertEqual(after["indexed_revision"], after["revision"])
        await_paths("blueprints", [])
        moved = note.rename(note.with_name("Final.md"))
        await_paths("waterfalls", ["New/Final.md"])
        moved.unlink()
        await_paths("waterfalls", [])
        self.assertEqual(call("get_index_status", vault="Example")["structuredContent"]["eligible_files"], 3)


if __name__ == "__main__":
    if sys.argv[1:] == ["--ci-fixture"]:
        LocalMcp.ci_fixture = True
        sys.argv[1:] = ["LocalMcp.test_fixture_reads"]
    elif sys.argv[1:] == ["--local-fixture"]:
        # Check the candidate before a Helm upgrade, even with no live reader.
        LocalMcp.fixture_image = "obsidian-mcp:local"
        sys.argv[1:] = ["LocalMcp.test_fixture_reads"]
    unittest.main(verbosity=2)
