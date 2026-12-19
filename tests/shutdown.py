"""Exercise SIGTERM as PID 1 with disposable Docker containers and synthetic data."""
import http.client
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import deploy


def docker(*args):
    return subprocess.check_output([*deploy.DOCKER, *args], text=True, timeout=15,
                                   stderr=subprocess.STDOUT if args[0] == "logs" else None).strip()


class ShutdownTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def start(self, *args):
        self.container = docker(
            "run", "-d", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
            *args,
        )
        self.addCleanup(docker, "rm", "-f", self.container)

    def terminate(self):
        self.started = time.monotonic()
        docker("kill", "--signal=TERM", self.container)

    def check_exit(self, limit):
        self.assertEqual(docker("wait", self.container), "0")
        elapsed = time.monotonic() - self.started
        print(f"{self.id()} exited in {elapsed:.2f}s")
        self.assertLess(elapsed, limit)

    def pending_request(self):
        (self.root / "Example/.obsidian").mkdir(parents=True)
        config = self.root / "config.yaml"
        config.write_text("vaults: [Example]\n")
        self.start("-p", "127.0.0.1::8765", "-e", "MCP_BIND_IP=0.0.0.0",
                   "-v", f"{config}:/etc/obsidian-mcp/config.yaml:ro",
                   "-v", f"{self.root / 'Example'}:/vaults/Example:ro", self.image)
        host, port = docker("port", self.container, "8765/tcp").split(":")
        sock = socket.create_connection((host, int(port)), timeout=10)
        self.addCleanup(sock.close)
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).encode()
        # Wait for Hyper to accept this request before signaling the server.
        sock.sendall((
            f"POST /mcp HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Length: {len(body)}\r\n"
            "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n"
            "MCP-Protocol-Version: 2025-11-25\r\nExpect: 100-continue\r\n\r\n"
        ).encode())
        self.assertIn(b"100 Continue", sock.recv(1024))
        return sock, body


class ReaderTest(ShutdownTest):
    @classmethod
    def setUpClass(cls):
        cls.image = deploy.build("obsidian-mcp", deploy.ROOT)

    def test_accepted_request_finishes(self):
        sock, body = self.pending_request()
        self.terminate()
        sock.sendall(body)
        response = http.client.HTTPResponse(sock)
        response.begin()
        self.assertEqual(response.status, 200)
        self.assertTrue(json.load(response)["result"]["tools"])
        self.check_exit(4)

    def test_stalled_request_has_deadline(self):
        self.pending_request()
        self.terminate()
        self.check_exit(9)
        self.assertIn("drain deadline", docker("logs", self.container))


class WorkerTest(ShutdownTest):
    @classmethod
    def setUpClass(cls):
        deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
        cls.image = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")

    def worker(self, mode, marker, encrypted=True):
        credentials = self.root / "credentials"
        credentials.mkdir()
        for field, value in (("remoteVaultId", "remote-First"), ("authToken", "session-First"),
                             ("encryptionPassword", "key-First")):
            if not encrypted and field == "encryptionPassword":
                continue
            (credentials / field).write_text(value)
        for name in ("export", "status"):
            (self.root / name).mkdir()
        self.start("--network", "none", "-e", "VAULT=First", "-e", "HOME=/private",
                   "-e", f"TEST_SHUTDOWN={mode}", "--tmpfs", "/private:uid=1000,gid=1000",
                   "--tmpfs", "/tmp", "-v", f"{credentials}:/credentials:ro",
                   "-v", f"{self.root / 'export'}:/export", "-v", f"{self.root / 'status'}:/status",
                   "--entrypoint", "node", self.image, "/opt/worker.mjs")
        deadline = time.monotonic() + 15

        def reached():
            if marker:
                return (self.root / marker).exists()
            path = self.root / "status/First.json"
            return path.exists() and json.loads(path.read_text())["state"] == "synced"

        while not reached():
            if time.monotonic() > deadline:
                self.fail("Synthetic worker did not reach " + (marker or "synced"))
            time.sleep(0.05)
        docker("exec", self.container, "node", "/opt/probe.mjs", "live")
        if marker:
            with self.assertRaises(subprocess.CalledProcessError):
                docker("exec", self.container, "node", "/opt/probe.mjs", "ready")
        else:
            docker("exec", self.container, "node", "/opt/probe.mjs", "ready")
            docker("exec", self.container, "node", "-e", "require('fs').writeFileSync('/tmp/worker-progress','1')")
            with self.assertRaises(subprocess.CalledProcessError):
                docker("exec", self.container, "node", "/opt/probe.mjs", "live")
        self.terminate()
        self.check_exit(5)
        return json.loads((self.root / "status/First.json").read_text())

    def test_idle_timer_cancelled(self):
        status = self.worker("", None)
        self.assertEqual(status["state"], "unknown")
        self.assertIsNotNone(status["last_success_at"])
        self.assertIsNone(status["export_revision"])

    def test_standard_encryption_without_optional_password(self):
        status = self.worker("", None, encrypted=False)
        self.assertIsNotNone(status["last_success_at"])

    def test_waits_for_child_cleanup(self):
        status = self.worker("cooperative", "status/active")
        self.assertTrue((self.root / "status/cleaned").exists())
        self.assertIsNone(status["export_revision"])
        self.assertEqual(status["state"], "unknown")
        self.assertIsNone(status["last_success_at"])

    def test_unresponsive_child_has_deadline(self):
        status = self.worker("stuck", "status/active")
        self.assertTrue((self.root / "status/received").exists())
        self.assertIsNone(status["export_revision"])
        self.assertEqual(status["state"], "unknown")


if __name__ == "__main__":
    unittest.main(verbosity=2)
