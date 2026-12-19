"""Local Docker Desktop smoke test. No hosted tunnel or runtime key needed."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(os.name == "nt", "Docker Desktop on Windows")
class ToolkitTest(unittest.TestCase):
    def test_gateway_in_tunnel_environment(self):
        # Match the tunnel launcher's minimal environment, including the
        # absence of ProgramFiles and ProgramData that broke live discovery.
        env = {k: os.environ[k] for k in (
            "SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "TEMP", "TMP",
        ) if k in os.environ}
        nonce = secrets.token_hex(8)
        messages = [
            (1, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                               "clientInfo": {"name": "toolkit-test", "version": "1"}}),
            (None, "notifications/initialized", {}),
            (2, "tools/list", {}),
            (3, "tools/call", {"name": "echo_probe", "arguments": {"nonce": nonce}}),
            (4, "tools/call", {"name": "kubectl_get", "arguments": {
                "resourceType": "deployments", "namespace": "kube-system",
            }}),
        ]
        with subprocess.Popen(
            [sys.executable, ROOT / "tools" / "toolkit_gateway.py"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, encoding="utf-8", env=env,
        ) as process:
            for request_id, method, params in messages:
                message = {"jsonrpc": "2.0", "method": method, "params": params}
                if request_id is not None:
                    message["id"] = request_id
                process.stdin.write(json.dumps(message) + "\n")
                process.stdin.flush()
                if request_id is None:
                    continue
                while True:
                    line = process.stdout.readline()
                    self.assertTrue(line, "Gateway closed before replying")
                    reply = json.loads(line)
                    if reply.get("id") == request_id:
                        break
                self.assertNotIn("error", reply.keys())
                result = reply["result"]
                self.assertFalse(result.get("isError", False))
                if request_id == 2:
                    self.assertCountEqual([tool["name"] for tool in result["tools"]], [
                        "echo_probe", "list_directory", "list_vaults", "read_daily_note",
                        "read_file", "read_files", "search_notes", "explain_resource",
                        "kubectl_describe", "kubectl_get", "kubectl_rollout",
                        "kubectl_scale", "list_api_resources", "ping",
                    ])
                elif request_id == 3:
                    self.assertTrue(nonce in str(result))
                elif request_id == 4:
                    self.assertTrue("coredns" in str(result).lower())


if __name__ == "__main__":
    unittest.main()
