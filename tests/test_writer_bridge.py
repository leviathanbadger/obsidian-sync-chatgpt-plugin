"""No cluster, live credentials, tunnel or user files. Build obsidian-writer-mcp first."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import writer_bridge as bridge

WRITER = ROOT / "target/debug" / ("obsidian-writer-mcp.exe" if os.name == "nt" else "obsidian-writer-mcp")


def planner(index, name, mode):
    binding = f"sha256:{hashlib.sha256(name.encode()).hexdigest()}:{mode}"
    return {"name": f"planner-{index}", "env": [
        {"name": "VAULT", "value": name}, {"name": "OBSIDIAN_WRITER_TUNNEL", "value": binding},
    ]}


class WriterTest(unittest.TestCase):
    def setUp(self):
        self.folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(bridge, "ROUTES", self.folder / "test.json"))
        self.planners = [planner(0, "Fixture One", "manual"), planner(2, "Fixture Two", "automatic")]
        bridge.install(self.planners + [{"name": "reader"}], "test")
        self.writer = bridge.Bridge()

    def test_bindings_and_revocation(self):
        self.assertNotIn("Fixture", bridge.ROUTES.read_text())
        command = bridge.command("planner-0", self.writer.routes["planner-0"])
        self.assertEqual(command[command.index("--") + 1:-1],
                         ["obsidian-writer-mcp", "serve-tunnel", "/etc/obsidian-mcp/config.yaml"])
        with patch.object(bridge, "exchange", return_value={}) as rpc:
            self.writer.call("apply_edits", {"vault": "Fixture Two", "proposal_id": "x"})
            rpc.assert_called_once_with("planner-2", self.writer.routes["planner-2"],
                                        {"name": "apply_edits", "arguments": {"proposal_id": "x"}})
            rpc.reset_mock()
            for vault in (None, "Fixture ONE", "planner-0", "../Secret", "--context", ["Fixture One"]):
                self.assertIn("error", self.writer.call("get_edit_policy", {"vault": vault}))
            for name in ("preview_undo", "rebase_edits", "review", "kubectl_exec", "list_blocks"):
                self.assertIn("error", self.writer.call(name, {"vault": "Fixture One"}))
            bridge.install([planner(0, "Fixture One", "automatic")], "test")
            self.assertIn("error", self.writer.call("get_edit_policy", {"vault": "Fixture One"}))
            bridge.install([], None)
            self.assertFalse(bridge.Bridge().routes)
            rpc.assert_not_called()

    def test_catalog_tracks_patch_permissions_without_changing_call_routing(self):
        self.planners[1]["env"].append({"name": "OBSIDIAN_WRITER_PATCHES", "value": "true"})
        bridge.install(self.planners, "test")
        current = bridge.Bridge()
        self.assertNotEqual(self.writer.version, current.version)
        with patch.object(bridge, "exchange", return_value={"result": {"tools": []}}) as rpc, \
                patch.object(bridge, "catalog", return_value=[]):
            self.writer.augment({"tools": []})
            rpc.assert_not_called()
            current.augment({"tools": []})
            self.assertEqual(rpc.call_args.args[0], "planner-2")
            current.call("preview_edits", {"vault": "Fixture One"})
            self.assertEqual(rpc.call_args.args[0], "planner-0")
        self.planners[1]["env"].pop()
        bridge.install(self.planners, "test")
        self.assertEqual(self.writer.version, bridge.Bridge().version)

    def test_invalid_manifest(self):
        for bad in ("author-0", "planner-1 -- bash", "planner-../2", "-c"):
            with self.assertRaises(ValueError):
                bridge.command(bad, self.writer.routes["planner-0"])
        with self.assertRaises(ValueError):
            bridge.install([self.planners[0], planner(2, "Fixture One", "automatic")], "image")
        for data in ("{", '{"routes":{"planner-0":"--help"}}', '{"routes":null}'):
            bridge.ROUTES.write_text(data)
            self.assertFalse(bridge.Bridge().routes)

    def test_notifications_and_transport_failure(self):
        event = threading.Event()
        answers = []

        def send(message):
            answers.append(message)
            event.set()

        msg = {"jsonrpc": "2.0", "method": "tools/call", "params": {
            "name": "apply_edits", "arguments": {"vault": "Fixture One", "proposal_id": "private"}}}
        with patch.object(bridge, "exchange", side_effect=OSError("private")) as rpc:
            self.assertTrue(self.writer.dispatch(msg, send))
            self.assertTrue(self.writer.dispatch(dict(msg, id=None), send))
            self.assertFalse(self.writer.dispatch(dict(msg, params={"name": "list_blocks"}), send))
            rpc.assert_not_called()
            self.assertTrue(self.writer.dispatch(dict(msg, id="submission"), send))
            self.assertTrue(event.wait(5))
            rpc.assert_called_once()
            self.assertEqual(answers[0]["id"], "submission")
            self.assertIn("get_edit_status", answers[0]["error"]["message"])
            self.assertNotIn("private", str(answers))

    def fixture(self, vault, mode):
        root = self.folder / vault
        root.mkdir()
        journal = self.folder / mode
        journal.mkdir()
        note = root / "Plan.md"
        note.write_bytes(b"## Tasks\n")
        policy = self.folder / f"{mode}.json"
        policy.write_text(json.dumps({
            "vault": vault, "root": str(root), "state": str(journal),
            "approval": {"mode": mode}, "allow_offline_writes": True,
            "destinations": ["Plan.md"],
        }))
        return policy, note

    def test_relay_keeps_reader_and_writer_separate_without_events(self):
        policy, _ = self.fixture("Fixture One", "manual")
        gateway = """
import sys, json
for line in sys.stdin:
    message = json.loads(line)
    if message["method"] == "tools/list":
        result = {"tools": [{"name": "list_blocks"}]}
    else:
        assert message["params"]["name"] == "list_blocks"
        result = {"reader": True}
    print(json.dumps(dict(jsonrpc="2.0", id=message["id"], result=result)), flush=True)
"""
        fixture = """
import sys, os
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import event_relay as relay, writer_bridge
folder = Path(sys.argv[2])
relay.note_events.DATABASE = folder / "events.db"
relay.probe.DATABASE = folder / "probe.db"
writer_bridge.ROUTES = folder / "test.json"
writer_bridge.command = lambda *_: [sys.argv[3], "serve", sys.argv[4]]
assert not relay.active()
sys.exit(relay.relay([sys.executable, "-I", "-c", sys.argv[5]], os.environ, writer_bridge.Bridge()))
"""
        with subprocess.Popen([sys.executable, "-I", "-B", "-c", fixture, ROOT / "tools",
                               self.folder, WRITER, policy, gateway],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            timer = threading.Timer(15, child.kill)
            timer.start()
            try:
                for number, name in enumerate([None, "get_edit_policy", "list_blocks"], 1):
                    message = dict(jsonrpc="2.0", id=number, method="tools/list")
                    if name:
                        message.update(method="tools/call", params={
                            "name": name, "arguments": {"vault": "Fixture One"}})
                    child.stdin.write(json.dumps(message).encode() + b"\n")
                child.stdin.flush()
                replies = [json.loads(child.stdout.readline()) for _ in range(3)]
                results = {r["id"]: r["result"] for r in replies}
                self.assertEqual({t["name"] for t in results[1]["tools"]}, bridge.NAMES | {"list_blocks"})
                self.assertEqual(results[2]["structuredContent"]["approval_mode"], "manual")
                self.assertTrue(results[3]["reader"])
                child.stdin.close()
                self.assertEqual(child.wait(5), 0)
            finally:
                timer.cancel()
                if child.poll() is None:
                    child.kill()

    def test_real_planners(self):
        fixtures = {"planner-0": self.fixture("Fixture One", "manual"),
                    "planner-2": self.fixture("Fixture Two", "automatic")}
        self.enterContext(patch.object(bridge, "command", side_effect=lambda container, binding:
                                      [WRITER, "serve", fixtures[container][0]]))
        first = {"tools": [], "nextCursor": "next"}
        self.writer.augment(first)
        self.assertEqual(first["tools"], [])
        page = {"tools": [{"name": "list_blocks"}]}
        self.writer.augment(page)
        tools = {t["name"]: t for t in page["tools"]}
        self.assertEqual(set(tools), bridge.NAMES | {"list_blocks"})
        for name in bridge.NAMES:
            self.assertIn("vault", tools[name]["inputSchema"]["required"])
        self.assertTrue(tools["apply_edits"]["annotations"]["destructiveHint"])
        self.assertIn("list_edit_blocks", tools["preview_edits"]["description"])

        def call(name, **arguments):
            answer = self.writer.call(name, {"vault": vault, **arguments})
            self.assertIn("result", answer, answer)
            self.assertFalse(answer["result"].get("isError"), answer)
            return answer["result"]["structuredContent"]

        for vault, mode, index in (("Fixture One", "manual", 0), ("Fixture Two", "automatic", 2)):
            policy, note = fixtures[f"planner-{index}"]
            self.assertEqual(call("get_edit_policy")["approval_mode"], mode)
            rev = call("list_edit_blocks", path="Plan.md")["revision"]
            args = dict(destination={"path": "Plan.md", "revision": rev}, idempotency_key="example",
                        operations=[{"op": "set_property", "id": "state", "key": "status", "value": "done"}])
            self.assertFalse(call("check_edit_conflicts", **args)["conflicts"])
            proposal = call("preview_edits", **args)["proposal_id"]
            self.assertEqual(call("list_edit_queue")["total"], 0)
            expected = "approved" if mode == "automatic" else "awaiting_approval"
            self.assertEqual(call("apply_edits", proposal_id=proposal)["status"], expected)
            self.assertEqual(call("get_edit_status", proposal_id=proposal)["status"], expected)
            self.assertEqual(note.read_bytes(), b"## Tasks\n")
            if mode == "manual":
                self.assertEqual(call("cancel_edits", proposal_id=proposal)["status"], "cancelled")
                self.assertEqual(call("list_edit_queue")["total"], 0)
            if mode == "automatic":
                worker = subprocess.Popen([WRITER, "worker", policy])
                try:
                    for _ in range(100):
                        if b"status: done" in note.read_bytes():
                            break
                        time.sleep(.1)
                    self.assertIn(b"status: done", note.read_bytes())
                finally:
                    worker.terminate()
                    worker.wait(5)
        self.assertEqual(fixtures["planner-0"][1].read_bytes(), b"## Tasks\n")


if __name__ == "__main__":
    unittest.main()
