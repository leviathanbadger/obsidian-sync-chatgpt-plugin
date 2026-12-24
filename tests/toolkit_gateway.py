"""Local Docker Desktop smoke test. No hosted tunnel or runtime key needed."""
import http.client
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(os.name == "nt", "Docker Desktop on Windows")
class ToolkitTest(unittest.TestCase):
    def obsidian_tools(self):
        # Compare against the forwarded reader, independently of --tools.
        connection = http.client.HTTPConnection("127.0.0.1", 8765, timeout=10)
        self.addCleanup(connection.close)
        connection.request("POST", "/mcp", json.dumps({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {},
        }), {
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json",
            "MCP-Protocol-Version": "2025-11-25",
        })
        response = connection.getresponse()
        self.assertEqual(response.status, 200)
        tools = json.load(response)["result"]["tools"]
        self.assertTrue(tools)
        writes = {"create_comment", "update_comment", "delete_comment", "reattach_comment"}
        for tool in tools:
            self.assertIs(tool.get("annotations", {}).get("readOnlyHint"), tool["name"] not in writes, tool["name"])
        return {tool["name"]: tool for tool in tools}

    def test_gateway_in_tunnel_environment(self):
        self.check_gateway(False)

    def test_gateway_with_synthetic_events(self):
        self.check_gateway(True)

    def check_gateway(self, events):
        # Match the tunnel launcher's minimal environment, including the
        # absence of ProgramFiles and ProgramData that broke live discovery.
        env = {k: os.environ[k] for k in (
            "SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "TEMP", "TMP",
        ) if k in os.environ}
        reader = self.obsidian_tools()
        self.assertLessEqual({"find_notes", "list_recent_notes", "list_daily_notes", "read_daily_notes",
                              "list_tags", "list_properties", "resolve_link", "get_links",
                              "get_backlinks", "get_note_context", "get_image_description", "get_image_metadata", "get_video_metadata", "list_blocks", "list_tasks", "list_changes",
                              "list_comment_changes", "list_media_changes", "list_task_changes"},
                             set(reader))
        self.assertLessEqual({"phrase", "tags", "properties", "exclude", "since", "before", "folder"},
                             set(reader["search_notes"]["inputSchema"]["properties"]))
        for name, key in (("create_comment", "idempotency_key"), ("list_comments", "snapshot"),
                          ("get_comment", "expected_version"), ("get_note_info", "analysis_snapshot")):
            self.assertIn(key, reader[name]["inputSchema"]["properties"])
        expected = list(reader) + [
            "explain_resource", "kubectl_describe", "kubectl_get", "kubectl_rollout",
            "kubectl_scale", "list_api_resources", "ping",
        ]
        sys.path.insert(0, str(ROOT / "tools"))
        import planner
        import toolkit_gateway
        if toolkit_gateway.FILE_PROBE.is_file():
            expected.append("probe_file_transfer")
        if planner.version():
            expected.extend(planner.NAMES)
        nonce = secrets.token_hex(8)
        messages = [
            (1, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                               "clientInfo": {"name": "toolkit-test", "version": "1"}}),
            (None, "notifications/initialized", {}),
            (2, "tools/list", {}),
            (6, "tools/call", {"name": "get_comment", "arguments": {}}),
            (3, "tools/call", {"name": "echo_probe", "arguments": {"nonce": nonce}}),
            (7, "tools/call", {"name": "list_vaults", "arguments": {}}),
            (4, "tools/call", {"name": "kubectl_get", "arguments": {
                "resourceType": "deployments", "namespace": "kube-system",
            }}),
        ]
        # Never use or change the operator's event state during local discovery.
        folder = self.enterContext(tempfile.TemporaryDirectory())
        fixture = """
import sys, time
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import event_probe, toolkit_gateway, note_events
note_events.DATABASE = Path(sys.argv[2]) / 'notes.sqlite'
event_probe.DATABASE = Path(sys.argv[2]) / "test.sqlite"
if sys.argv[3] == "True":
    import tool_trace
    with tool_trace.state(tool_trace.database()) as trace:
        trace.update(start=time.time()-1, end=time.time()+120, key="00"*32, days={}, calls=[], overflow=False)
    with note_events.store() as data:
        data.update(owner="test", subscriptions={})
    with event_probe.state() as state:
        state["until"] = int(time.time()) + 300
raise SystemExit(toolkit_gateway.main())
"""
        if events:
            expected.append("read_event_probe")
            messages.append((5, "events/list", {}))
        with subprocess.Popen(
            [sys.executable, "-I", "-B", "-c", fixture, ROOT / "tools", folder, str(events)],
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
                if request_id == 6:
                    self.assertTrue(result.get("isError"))
                    self.assertIn("invalid_field", json.dumps(result))
                    continue
                self.assertFalse(result.get("isError", False))
                if request_id == 1:
                    self.assertEqual("events" in result["capabilities"], events)
                elif request_id == 5:
                    self.assertEqual([event["name"] for event in result["events"]],
                                     ["note.changed", "daily_note.changed",
                                      *(["attachment.status_changed", "edit.status_changed"] if planner.feed_enabled() else []),
                                      "property.changed", "task.changed", "comment.changed",
                                      "sync.status_changed", "image.processing_changed",
                                      "video.processing_changed", "search.results_changed",
                                      "analysis.provider_blocked", "subscription.history_gap", "probe.task_changed"])
                    task = next(e for e in result["events"] if e["name"] == "task.changed")
                    self.assertTrue({"heading_path", "depth", "marker", "kinds"} <= task["inputSchema"]["properties"].keys())
                    prop = next(e for e in result["events"] if e["name"] == "property.changed")
                    self.assertEqual(prop["inputSchema"]["required"], ["vault", "property"])
                    self.assertTrue({"from", "to", "kinds"} <= prop["inputSchema"]["properties"].keys())
                    for event in result["events"]:
                        if event["name"] in ("note.changed", "daily_note.changed", "property.changed", "task.changed", "comment.changed",
                                             "image.processing_changed", "video.processing_changed",
                                             "search.results_changed"):
                            field = event["inputSchema"]["properties"]["days_ahead"]
                            self.assertEqual((field["minimum"], field["maximum"]), (0, 30))
                            row = event["payloadSchema"]["properties"]["changes"]["items"]
                            self.assertTrue({"date", "days_ahead"} <= row["properties"].keys())
                elif request_id == 2:
                    self.assertCountEqual([tool["name"] for tool in result["tools"]], expected)
                    gateway = {tool["name"]: tool for tool in result["tools"]}
                    if "probe_file_transfer" in gateway:
                        probe = gateway["probe_file_transfer"]
                        self.assertEqual(probe["_meta"]["openai/fileParams"], ["file"])
                        self.assertNotIn("file", probe["inputSchema"].get("required", []))
                        self.assertEqual(probe["inputSchema"]["properties"]["presigned_url"]["type"], "string")
                    if planner.version():
                        stage = gateway["stage_attachment"]
                        self.assertEqual(stage["_meta"]["openai/fileParams"], ["file"])
                        self.assertEqual(stage["inputSchema"]["required"], ["vault"])
                        self.assertEqual(stage["inputSchema"]["properties"]["url"]["type"], "string")
                        for name in ("preview_edits", "check_edit_conflicts"):
                            tool = gateway[name]
                            self.assertIn("list_edit_blocks", tool["description"])
                            example = json.loads(tool["description"].split("Example ", 1)[1])
                            self.assertEqual(example["operations"][0]["op"], "copy_task")
                            fields = tool["inputSchema"]["properties"]
                            for note in (fields["destination"], fields["sources"]["additionalProperties"]):
                                self.assertEqual(set(note["required"]), {"path", "revision"})
                            item = fields["operations"]["items"]
                            self.assertEqual(item["type"], "object")
                            self.assertEqual(set(item["required"]), {"op", "id"})
                            for keyword in ("oneOf", "anyOf", "$ref"):
                                self.assertNotIn(keyword, json.dumps(item))
                            props = item["properties"]
                            self.assertIn("copy_task", props["op"]["enum"])
                            self.assertIn("copy_task(", props["op"]["description"])
                            self.assertEqual(props["source"]["type"], "string")
                            self.assertEqual(props["target"]["properties"]["block_ref"]["type"], "string")
                            self.assertIn("list", props["destination"]["properties"]["kind"]["enum"])
                            self.assertIn("after", props["position"]["properties"]["kind"]["enum"])
                            self.assertEqual(props["block"]["properties"]["tasks"]["items"]["type"], "object")
                        guide = gateway["get_edit_policy"]["outputSchema"]["properties"]["operation_guide"]
                        self.assertEqual(guide["items"]["type"], "string")
                    for name, tool in reader.items():
                        for field in ("description", "inputSchema", "outputSchema"):
                            with self.subTest(tool=name, field=field):
                                self.assertEqual(gateway[name].get(field), tool.get(field))
                elif request_id == 3:
                    self.assertTrue(nonce in str(result))
                elif request_id == 4:
                    self.assertTrue("coredns" in str(result).lower())
        if events:
            sys.path.insert(0, str(ROOT / "tools"))
            import gateway_schema
            import note_events
            import tool_trace
            from unittest.mock import patch
            with patch.object(note_events, "DATABASE", Path(folder) / "notes.sqlite"), tool_trace.state(tool_trace.database()) as trace:
                self.assertEqual([(r["tool"], r["outcome"]) for r in trace["calls"]],
                                 [("get_comment", "error"), ("list_vaults", "ok")])
            with patch.object(note_events, "DATABASE", Path(folder) / "notes.sqlite"), note_events.store() as data:
                receipt = data["tools_list"]
            self.assertEqual(receipt["count"], len(expected))
            self.assertIn(f"matching reader schemas {len(reader)}/{len(reader)}",
                          gateway_schema.describe(receipt, reader))


if __name__ == "__main__":
    unittest.main()
