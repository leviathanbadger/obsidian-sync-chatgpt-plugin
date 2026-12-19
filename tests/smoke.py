"""Exercise the Docker Desktop Helm deployment and its reader image."""

from datetime import datetime, timezone
import hashlib
import http.client
import json
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import uuid


def kube(*args):
    return subprocess.check_output(
        ["kubectl", "--context", "docker-desktop", "-n", "mcp", *args], text=True,
    )


def deployment():
    return json.loads(kube("get", "deployment/obsidian-mcp", "-o", "json"))["spec"]["template"]["spec"]


def reader():
    return next(c for c in deployment()["containers"] if c["name"] == "reader")


def docker(*args):
    return subprocess.check_output(
        ["docker", "--context", "desktop-linux", *args], cwd=Path(__file__).resolve().parents[1], text=True,
        stderr=subprocess.STDOUT if args[0] == "logs" else None,
    ).strip()


class LocalMcp(unittest.TestCase):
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

    def test_read_only_mounts(self):
        self.assertFalse(deployment()["automountServiceAccountToken"])
        container = reader()
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        mounts = container["volumeMounts"]
        targets = [m["mountPath"] for m in mounts]
        self.assertIn("/etc/obsidian-mcp", targets)
        self.assertTrue(any(path.startswith("/vaults/") for path in targets))
        for mount in mounts:
            self.assertTrue(mount["readOnly"])
        tcp = kube("exec", "deployment/obsidian-mcp", "-c", "reader", "--", "cat", "/proc/net/tcp")
        self.assertEqual([row.split()[1] for row in tcp.splitlines()[1:]
                          if row.split()[3] == "0A"], ["0100007F:223D"])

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

    def connect_mcp(self, port=8765):
        version = "2025-11-25"
        headers = {"Accept": "application/json, text/event-stream", "Content-Type": "application/json"}
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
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
            "read_files", "search_notes", "get_index_status", "get_note_info", "get_sync_status",
        }, {tool["name"] for tool in tools})
        for tool in tools:
            self.assertTrue(tool["annotations"]["readOnlyHint"])
            self.assertFalse(tool["annotations"]["openWorldHint"])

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

        logs = kube("logs", "deployment/obsidian-mcp", "-c", "reader")
        self.assertNotIn(nonce, logs)
        for receipt in receipts:
            self.assertRegex(logs, rf"(?m)^timestamp=\d+ receipt_id={receipt}$")
            print("Matched receipt", receipt)

    def test_fixture_reads(self):
        # Exercise the deployed image on synthetic data. Never create notes in a real vault.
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

        image = reader()["image"]
        container = docker(
            "run", "--rm", "-d", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
            "-p", "127.0.0.1::8765", "-e", "MCP_BIND_IP=0.0.0.0",
            "--mount", f"type=bind,source={config},target=/etc/obsidian-mcp/config.yaml,readonly",
            "--mount", f"type=bind,source={root / 'vaults'},target=/vaults,readonly", image,
        )
        self.addCleanup(docker, "stop", "-t", "1", container)
        port = int(docker("port", container, "8765/tcp").rsplit(":", 1)[1])
        call = self.connect_mcp(port)
        self.assertEqual(call("list_vaults")["structuredContent"]["vaults"], ["Example"])
        self.assertTrue(call("list_directory", vault="Other")["isError"])

        def read(name, **parameters):
            return call(name, vault="Example", **parameters)["structuredContent"]

        sync = read("get_sync_status")
        self.assertTrue(sync["ready"])
        self.check_health(port)
        self.assertEqual(sync["state"], "unconfigured")
        self.assertIsNone(sync["source"])
        self.assertIsNone(sync["observed_at"])
        self.assertIsNone(sync["last_success_at"])
        self.assertEqual(sync["index"]["generation"], 1)
        self.assertTrue(call("get_sync_status", vault="Other")["isError"])
        self.assertTrue(call("get_sync_status", vault="Example", command="sync")["isError"])

        status = read("get_index_status")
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
        self.assertEqual(read("list_directory", path="Daily Notes")["entries"][0]["path"], path)
        expected = {"path": path, "content": text}
        self.assertEqual(read("read_file", path=path), expected)
        self.assertEqual(read("read_daily_note", date="2024-02-29"), expected)
        paths = [path, "missing.md", "../config.yaml", ".obsidian/daily-notes.json", "other.txt"]
        files = read("read_files", paths=paths)["files"]
        self.assertEqual([item["path"] for item in files], paths)
        self.assertEqual(files[0], expected)
        for item in files[1:4]:
            self.assertIn("error", item)
            self.assertNotIn("content", item)
        self.assertEqual(files[4]["content"], "second")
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
        self.assertEqual(docker("logs", container), "")

    def check_search(self, call, vault, path):
        def search(query, **kwargs):
            return call("search_notes", query=query, **kwargs)["structuredContent"]["results"]

        hit, = search("Where did the child purchase a bicycel?", limit=1)
        self.assertEqual((hit["vault"], hit["path"]), ("Example", path))
        self.assertEqual(hit["matched_terms"], ["children", "bought", "bicycles"])
        self.assertIn("Children bought bicycles.", hit["snippet"])
        self.assertEqual(hit["line"], 2)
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

        # Host writes exercise Docker's Windows-to-Linux bind mount. The
        # container only has read access, including during edits and renames.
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
    unittest.main(verbosity=2)
