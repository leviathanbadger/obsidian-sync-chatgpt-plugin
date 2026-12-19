"""Check the exact stdio binary intended for the tunnel, without any tunnel key."""
import json
import os
from pathlib import Path
import subprocess
import unittest
import uuid


class ProbeTest(unittest.TestCase):
    def test_isolated_probe(self):
        executable = "tunnel-probe.exe" if os.name == "nt" else "tunnel-probe"
        binary = Path(__file__).resolve().parents[1] / "target" / "debug" / executable
        log = binary.with_suffix(".receipts.log")
        nonce = uuid.uuid4().hex
        with subprocess.Popen(
            [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
        ) as process:
            def rpc(method, params):
                message = {"jsonrpc": "2.0", "method": method, "params": params}
                if not method.startswith("notifications/"):
                    message["id"] = uuid.uuid4().hex
                process.stdin.write(json.dumps(message) + "\n")
                process.stdin.flush()
                if "id" in message:
                    reply = json.loads(process.stdout.readline())
                    self.assertEqual(reply["id"], message["id"])
                    return reply

            info = rpc("initialize", {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "probe-test", "version": "1"},
            })["result"]
            self.assertIn("tools", info["capabilities"])
            rpc("notifications/initialized", {})
            tools = rpc("tools/list", {})["result"]["tools"]
            self.assertEqual([tool["name"] for tool in tools], ["echo_probe"])
            self.assertTrue(tools[0]["annotations"]["readOnlyHint"])
            denied = rpc("tools/call", {"name": "list_vaults", "arguments": {}})
            self.assertTrue("error" in denied or denied["result"]["isError"])

            def probe(value):
                return rpc("tools/call", {"name": "echo_probe", "arguments": {"nonce": value}})["result"]

            self.assertTrue(probe(" ")["isError"])
            self.assertTrue(probe("x" * 65)["isError"])
            receipts = set()
            for _ in range(2):
                result = probe(nonce)["structuredContent"]
                self.assertEqual(result["nonce"], nonce)
                self.assertEqual(uuid.UUID(result["receipt_id"]).version, 4)
                receipts.add(result["receipt_id"])
            self.assertEqual(len(receipts), 2)
            process.stdin.close()
            self.assertEqual(process.wait(timeout=5), 0)
            lines = process.stderr.read().splitlines()
            self.assertEqual(len(lines), 2)
            self.assertEqual({line.split("receipt_id=")[-1] for line in lines}, receipts)
            records = log.read_text(encoding="utf-8").splitlines()
            for line in lines:
                self.assertRegex(line, r"^timestamp=\d+ receipt_id=[\da-f-]+$")
                self.assertIn(line, records)
            self.assertNotIn(nonce, log.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
