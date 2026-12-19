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


if __name__ == "__main__":
    unittest.main(verbosity=2)
