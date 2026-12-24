"""Exercise note event discovery, subscription, journaling and signed delivery boundaries."""
import base64
from datetime import date, datetime, timedelta, timezone
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
from event_contracts import ATTACHMENT, EDIT, PROPERTY, TASK, COMMENT, SYNC, IMAGE, VIDEO, SEARCH, PROVIDER, GAP, EVENTS, COMMENT_KINDS
import event_delivery as worker
import event_paths
import event_probe
import event_relay as relay
import event_store
import gateway_schema
import tool_trace
import note_changes as notes
import note_events as events
from event_webhook import CallbackError

SECRET = "whsec_" + base64.b64encode(b"s" * 32).decode()
URL = "https://chatgpt.com/callback/fixture"


def request(name=notes.NAME, **filters):
    return dict(name=name, arguments={"vault": "Example"} | filters,
                delivery=dict(mode="webhook", url=URL, secret=SECRET))


def change(kind="created", path="Daily/Plan.md", **fields):
    return dict(kind=kind, path=path, observed_at="2026-01-01T00:00:00Z", revision="new",
                body="never send this") | fields


class Fixture(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(events, "DATABASE", self.root / "events.sqlite"))
        self.enterContext(patch.object(event_probe, "DATABASE", self.root / "probe.sqlite"))
        if os.name != "nt":
            self.enterContext(patch.object(event_store, "protect", lambda data, **kw: data))
        self.verify = self.enterContext(patch.object(events, "post"))
        self.send = self.enterContext(patch.object(worker, "post"))
        with events.store() as data:
            data.update(owner="fixture", subscriptions={})

    def rpc(self, method="subscribe", **filters):
        result = relay.local({"method": "events/" + method, "params": request(**filters)})
        self.assertIn("result", result)
        return result["result"]

    def subscriptions(self):
        with events.store() as data:
            return list(data["subscriptions"].values())


class ToolTrace(Fixture):
    def setUp(self):
        super().setUp()
        self.now = self.enterContext(patch.object(time, "time", return_value=10000))
        self.enterContext(patch.object(notes, "read", return_value={"vaults": ["private"]}))
        self.enterContext(patch.object(tool_trace, "daily_paths", return_value={
            "private/day.md": ("2026-01-02", 1),
            "private/next.md": ("2026-01-03", 2),
        }))
        self.assertIsNone(tool_trace.load())
        tool_trace.arm(10001, 10060)
        self.trace = tool_trace.load()

    def call(self, name, number, **args):
        self.trace.request(dict(id=number, params=dict(name=name, arguments=dict(vault="private", **args))))

    def test_window_privacy_and_out_of_order_replies(self):
        self.call("list_tasks", 0)
        self.now.return_value = 10001
        self.call("private", 1)
        self.call("list_tasks", 2, start_date="2026-01-01", end_date="2026-01-04",
                  date_field="scheduled", heading_path=["private"], marker="x")
        self.call("read_files", 3, paths=["private/day.md", "private/next.md"])
        self.call("search_notes", 4, query="private", date="private")
        self.trace.response(relay.encode(dict(id=4, error=dict(message="private"))))
        files = [dict(path="private/day.md", content="private"), dict(path="private/next.md", error="private")]
        self.trace.response(relay.encode(dict(id=3, result=dict(content=[dict(text=json.dumps(dict(files=files)))]))))
        rows = [dict(path="private/next.md", text="private"), dict(path="unrelated.md", text="private")]
        self.trace.response(relay.encode(dict(id=2, result=dict(structuredContent=dict(tasks=rows)))))
        self.now.return_value = 10060
        self.call("read_daily_note", 5, date="2026-01-01")
        self.assertIsNone(tool_trace.load())
        with event_store.state(tool_trace.database()) as data:
            self.assertNotIn("private", json.dumps(data))
            tasks, files, search = data["calls"]
        self.assertEqual(tasks["task_date_field"], "scheduled")
        self.assertEqual(tasks["returned_daily_dates"], ["2026-01-03"])
        self.assertEqual(files["requested_daily_paths"], ["2026-01-02", "2026-01-03"])
        self.assertEqual(files["returned_daily_dates"], ["2026-01-02"])
        self.assertEqual(files["unavailable_dates"], ["2026-01-03"])
        self.assertEqual(search["outcome"], "error")

    def test_daily_dates_and_clear_with_outstanding_request(self):
        self.now.return_value = 10002
        self.call("read_daily_notes", 1, start_date="2026-01-02", end_date="2026-01-03")
        days = [dict(status="found", date="2026-01-02", content="private"),
                dict(status="missing", date="2026-01-03")]
        self.trace.response(relay.encode(dict(id=1, result=dict(structuredContent=dict(days=days)))))
        self.call("read_daily_note", 2, date="2026-01-04")
        with event_store.state(tool_trace.database()) as data:
            self.assertEqual(data["calls"][0]["returned_daily_dates"], ["2026-01-02"])
            self.assertEqual(data["calls"][0]["unavailable_dates"], ["2026-01-03"])
            self.assertEqual(data["calls"][1]["date"], "2026-01-04")
            data.clear()
        self.trace.response(relay.encode(dict(id=2, result={})))
        self.call("list_tasks", 3)
        with event_store.state(tool_trace.database()) as data:
            self.assertFalse(data)


class Lifecycle(Fixture):
    def setUp(self):
        super().setUp()
        self.now = self.enterContext(patch.object(time, "time", return_value=10000))
        self.changes = []
        self.tasks = []
        self.comments = []
        self.media = []
        self.sync = dict(vault="Example", state="synced", ready=True)
        self.generation = 1
        self.matches = {}
        self.overflow = self.stale = False
        self.blocks = {"openai": {}, "youtube": {}, "gemini": {}}
        self.reader = self.enterContext(patch.object(notes, "read", side_effect=self.read))

    def read(self, tool, vault=None, cursor=None, **options):
        if tool == "list_vaults":
            return {"vaults": ["Example"]}
        if tool == "list_daily_notes":
            start = date.fromisoformat(options["start_date"])
            end = date.fromisoformat(options["end_date"])
            days = [(start + timedelta(days=i)).isoformat() for i in range((end - start).days + 1)]
            return dict(vault=vault, days=[dict(date=d, path="Journal/" + d + ".md", status="missing")
                                           for d in days])
        self.assertEqual(vault, "Example")
        if tool == "get_search_snapshot":
            token = str(self.generation)
            same = options.get("if_snapshot") == token
            hits = [dict(path=p, revision=token, origin=o, snippet="private") for p, o in self.matches.items()]
            return dict(snapshot=token, unchanged=same, overflow=self.overflow and not same,
                        matches=[] if same or self.overflow else hits)
        if tool == "get_index_status":
            return dict(vault=vault, stale=self.stale, provider_blocks=self.blocks)
        if tool == "get_sync_status":
            return self.sync
        if tool == "list_comments":
            self.assertEqual(options, {"limit": 1})
            return dict(change_cursor=str(len(self.comments)), comments=[{"body": "never send this"}])
        rows = {"list_changes": self.changes, "list_task_changes": self.tasks, "list_comment_changes": self.comments,
                "list_media_changes": self.media}[tool]
        start = len(rows) if cursor is None else int(cursor)
        end = min(start + notes.PAGE, len(rows))
        page = dict(changes=rows[start:end], has_more=end < len(rows), next_cursor=str(end))
        if tool != "list_comment_changes":
            page.update(vault=vault, baseline=cursor is None)
        return page

    def tick(self, seconds=5):
        self.now.return_value += seconds
        worker.tick()

    def test_catalog_and_disabled_state(self):
        with patch.object(notes.planner, "feed_enabled", return_value=True):
            self.assertEqual(self.rpc("list")["events"], list(EVENTS))
        with patch.object(notes.planner, "feed_enabled", return_value=False):
            names = [e["name"] for e in self.rpc("list")["events"]]
            self.assertNotIn(EDIT, names)
            self.assertNotIn(ATTACHMENT, names)
        result = {"result": {"tools": []}}
        relay.augment("tools/list", result)
        self.assertEqual(result["result"]["tools"], [])
        self.tick()
        self.reader.assert_not_called()
        with events.store() as data:
            data.clear()
        self.assertFalse(relay.active())
        self.assertIn("error", events.rpc("events/subscribe", request()))
        self.verify.assert_not_called()

    def test_relay_repairs_only_invalid_writer_input_properties(self):
        tools = [
            {"name": name, "inputSchema": {"properties": {"operations": {"items": {
                "properties": {"id": {"type": "string", "properties": None, "default": None}}
            }}}}, "outputSchema": {"properties": {}}}
            for name in ("preview_edits", "check_edit_conflicts", "another_tool")
        ]
        for _ in range(2):
            relay.augment("tools/list", {"result": {"tools": tools}})
        for tool in tools:
            field = tool["inputSchema"]["properties"]["operations"]["items"]["properties"]["id"]
            self.assertEqual("properties" in field, tool["name"] == "another_tool")
            self.assertIsNone(field["default"])
            self.assertEqual(tool["outputSchema"], {"properties": {}})

    def test_native_file_probe_observes_only_the_public_vector_match(self):
        from file_probe.probe import TOOL
        import hashlib
        gateway_schema.record({"tools": [TOOL]})
        content = gateway_schema.TEST_FILE
        digest = hashlib.sha256(content).hexdigest()
        for success, size, status in [(False, len(content), "failed"), (True, 1, "other bytes"),
                                      (True, len(content), "matched synthetic file")]:
            gateway_schema.record_transfer({"isError": not success, "structuredContent": {
                "bytes": size, "sha256": digest, "receipt": "private", "source": "untrusted",
            }})
            with events.store() as data:
                self.assertTrue(data["tools_list"]["file_params"])
                self.assertTrue(data["tools_list"]["presigned_url"])
                self.assertEqual(set(data["file_probe"]), {"status", "at"})
                self.assertEqual(data["file_probe"]["status"], status)
        gateway_schema.record_transfer({"structuredContent": {
            "source": "presigned_url", "presigned_url": "private", "sha256": digest, "bytes": len(content),
        }})
        with events.store() as data:
            self.assertEqual(set(data["file_probe"]), {"status", "at", "source"})
            self.assertEqual(data["file_probe"]["source"], "presigned_url")
            self.assertNotIn("private", json.dumps(data["file_probe"]))
        events.attached()
        with events.store() as data:
            self.assertNotIn("file_probe", data)

    def test_schema_receipt_compares_inputs_and_expires_on_reattach(self):
        tool = dict(name="read", description="synthetic sensitive example",
                    inputSchema={"properties": {"snapshot": {"type": "string"}}})
        self.assertEqual(gateway_schema.fingerprints([dict(tool, outputSchema={"maximum": 1.0})]),
                         gateway_schema.fingerprints([dict(tool, outputSchema={"maximum": 1})]))
        gateway_schema.record(dict(tools=[tool, dict(name="other")]))
        with events.store() as data:
            receipt = data["tools_list"]
        self.assertNotIn("sensitive", json.dumps(receipt))
        self.assertNotIn("snapshot", json.dumps(receipt))
        describe = gateway_schema.describe
        self.assertIn("matching reader schemas 1/1", describe(receipt, {"read": tool}))
        combined = dict(receipt, schemas={**receipt["schemas"], "apply_edits": "digest"})
        self.assertIn("planner tools advertised: 1/16", describe(combined, {"read": tool}))
        diff = describe(receipt, {"read": dict(tool, inputSchema={}), "new": dict(name="new")})
        self.assertIn("Missing from Gateway: new", diff)
        self.assertIn("Different on Gateway: read", diff)
        for extra, continuation in [({"nextCursor": "more"}, False), ({}, True)]:
            gateway_schema.record(dict(tools=[tool], **extra), continuation)
            with events.store() as data:
                self.assertIn("partial page", describe(data["tools_list"], {"read": tool}))
        events.attached()
        with events.store() as data:
            self.assertNotIn("tools_list", data)

    def test_reject_invalid_event_filters_before_read_or_challenge(self):
        for name, args in [
            (TASK, dict(kinds=["renamed"])), (TASK, dict(heading_path=[])), (TASK, dict(heading_path=[" "])),
            (TASK, dict(heading_path=["A"] * 7)), (TASK, dict(depth=False)), (TASK, dict(depth=-1)),
            (TASK, dict(marker="\t")), (TASK, dict(marker="xx")), (TASK, dict(status="invalid")),
            (PROPERTY, {}), (PROPERTY, dict(property=" ")), (PROPERTY, dict(property="x" * 257)),
            (PROPERTY, dict(property="state", kinds=["modified"])), (PROPERTY, dict(property="state", to="a" * 32768)),
            (PROPERTY, dict(property="state", to=float("nan"))),
            (notes.DAILY, dict(days_ahead=-1)), (notes.NAME, dict(days_ahead=True)),
            (COMMENT, dict(days_ahead=31)), (IMAGE, dict(days_ahead="1")), (VIDEO, dict(days_ahead=1.5)),
            (SYNC, dict(days_ahead=0)), (PROVIDER, dict(days_ahead=1)), (GAP, dict(days_ahead=2)),
            (SEARCH, dict(search={"days_ahead": 2})),
            (SEARCH, {}), (SEARCH, dict(search={})), (SEARCH, dict(search=dict(vault="Other"))),
            (SEARCH, dict(search={"folder": "../outside"})), (SEARCH, dict(search={"tags": [""]})),
            (PROVIDER, dict(providers=["unknown"])), (GAP, dict(source_events=[GAP])),
            (SYNC, dict(health_only=1)), (IMAGE, dict(health_only="false")),
            (PROVIDER, dict(health_only=None)), (GAP, dict(health_only=True)),
            (SYNC, dict(aggregate=1)), (IMAGE, dict(debounce_seconds=301)),
            (VIDEO, dict(max_batch_size=10)), (SEARCH, dict(search={"query": "x"}, aggregate=True, max_batch_size=21)),
            (COMMENT, dict(kinds=["modified"])), (COMMENT, dict(comment_id="")),
            (SYNC, dict(states=["ready"])), (SYNC, dict(ready=1)), (SYNC, dict(path="A.md")),
            (IMAGE, dict(stages=["metadata"])), (IMAGE, dict(statuses=["ready", "ready"])),
            (VIDEO, dict(media_index=False)), (VIDEO, dict(media_index=-1)),
            (VIDEO, dict(owner="note", comment_id="c")), (VIDEO, dict(folder="../outside")),
        ]:
            with self.subTest(name=name, args=args):
                self.assertEqual(events.rpc("events/subscribe", request(name, **args))["error"]["code"], -32602)
        self.reader.assert_not_called()
        self.verify.assert_not_called()

    def test_impossible_combinations_are_actionable_before_reader_or_challenge(self):
        conflicts = [
            (TASK, dict(status="open", marker="x"), "marker"),
            (TASK, dict(include_subheadings=False), "heading_path"),
            (TASK, dict(status="completed", kinds=["reopened"]), "status"),
            (TASK, dict(marker="-", kinds=["completed", "reopened"]), "marker"),
            (notes.NAME, dict(path="A.md", folder="B"), "folder"),
            (COMMENT, dict(max_batch_size=2), "aggregate"),
            (PROPERTY, {"property": "state", "from": None, "kinds": ["added"]}, "from"),
            (PROPERTY, dict(property="state", to=False, kinds=["removed"]), "to"),
            (PROPERTY, {"property": "state", "from": 1, "to": 2, "kinds": ["added", "removed"]}, "kind"),
            (PROPERTY, {"property": "state", "from": {"private": True, "b": 3},
                        "to": {"b": 3, "private": True}}, "differ"),
            (IMAGE, dict(health_only=True, statuses=["ready"]), "health_only"),
            (VIDEO, dict(health_only=True, stages=["analysis"], statuses=["failed", "ready"]), "stage"),
            (PROVIDER, dict(health_only=True, reasons=["daily_limit", "daily_duration_limit"]), "health_only"),
            (IMAGE, dict(owner="note", comment_id="private"), "comment_id"),
            (VIDEO, dict(stages=["metadata"], statuses=["deferred", "retrying"]), "stage"),
            (VIDEO, dict(stages=["analysis"], statuses=["failed"]), "stage"),
            (PROVIDER, dict(providers=["openai", "youtube"], reasons=["daily_limit"]), "provider"),
            (PROVIDER, dict(providers=["gemini"], reasons=["missing_key"]), "provider"),
            (SEARCH, dict(search={"source": "comment_text", "tags": ["x"]}), "source"),
            (SEARCH, dict(search={"include_subtags": True, "tags": []}), "nonempty"),
            (SEARCH, dict(search={"phrase": "private plan", "exclude": ["plan"]}), "phrase"),
            (SEARCH, dict(search={"folder": "private/Plan", "exclude_folders": ["private"]}), "folder"),
            (SEARCH, dict(search={"tags": ["#Café/work"], "exclude_tags": ["cafe"]}), "tag"),
            (SEARCH, dict(search={"tags": ["#Test"], "exclude_tags": ["test"], "include_subtags": False}), "tag"),
            (SEARCH, dict(search={"since": "2026-01-01T01:00:00+01:00", "before": "2026-01-01T00:00:00Z"}), "since"),
        ]
        for name, args, hint in conflicts:
            with self.subTest(name=name, hint=hint):
                result = events.rpc("events/subscribe", request(name, **args))
                self.assertEqual(result["error"]["code"], -32602)
                self.assertIn(hint, result["error"]["message"])
                self.assertNotIn("private", result["error"]["message"])
        self.reader.assert_not_called()
        self.verify.assert_not_called()
        self.assertEqual(self.subscriptions(), [])

    def test_compatible_alternatives_and_zero_current_matches_are_allowed(self):
        self.rpc(name=VIDEO, stages=["metadata"], statuses=["retrying", "skipped"])
        self.rpc(name=PROVIDER, providers=["openai", "gemini"], reasons=["daily_limit"])
        self.rpc(name=PROPERTY, property="state", kinds=["updated", "removed"], to=None)
        self.rpc(name=PROPERTY, **{"property": "state", "from": False, "to": 0})
        self.rpc(name=SEARCH, search=dict(tags=["work/plans"], exclude_tags=["work"], include_subtags=False))
        self.rpc(name=SEARCH, search=dict(folder="Workshops", exclude_folders=["Work"], tags=["x"],
                                        exclude_tags=["x/y"], phrase="Plan", exclude=["plan"]))
        self.rpc(name=SEARCH, search=dict(since="2026-01-01T00:00:00.000000001Z",
                                        before="2026-01-01T00:00:00.000000002Z"))
        self.assertEqual(len(self.subscriptions()), 7)

    def test_daily_scope_rejected_for_all_incompatible_locations(self):
        for name, args in [
            (notes.NAME, dict(folder="JournalBackup")),
            (COMMENT, dict(path="Other/2026-01-01.md")),
            (PROPERTY, dict(property="state", path="Journal/Plan.md")),
            (IMAGE, dict(folder="Other")),
            (VIDEO, dict(folder="Journal/Other")),
            (SEARCH, dict(search={"folder": "Other"})),
            (SEARCH, dict(search={"query": "plan", "exclude_folders": ["Journal"]})),
        ]:
            with self.subTest(name=name, args=args):
                result = events.rpc("events/subscribe", request(name, days_ahead=0, **args))
                self.assertEqual(result["error"]["code"], -32602)
                self.assertIn("days_ahead", result["error"]["message"])
                self.assertNotIn("Journal", result["error"]["message"])
        self.assertTrue(all(c.args[0] == "list_daily_notes" for c in self.reader.call_args_list))
        self.verify.assert_not_called()
        self.assertFalse(self.subscriptions())

    def test_daily_scope_checks_rolling_lifetime_missing_files_and_reader_page_limit(self):
        self.now.return_value = datetime(2026, 1, 30, 12).timestamp()
        def nested(tool, **kwargs):
            response = self.read(tool, **kwargs)
            if tool == "list_daily_notes":
                self.assertLessEqual(len(response["days"]), 31)
                for row in response["days"]:
                    row["path"] = "Plans/Log/" + row["date"].replace("-", "/") + ".md"
            return response
        self.reader.side_effect = nested
        self.rpc(name=COMMENT, folder="Plans", days_ahead=0)
        self.rpc(name=IMAGE, folder="Plans/Log/2026/02", days_ahead=0)
        self.rpc(name=SEARCH, days_ahead=0, search={"folder": "Plans", "exclude_folders": ["Plans/Log/2026/01"]})
        self.rpc(name=notes.NAME, path="Plans/Log/2026/03/08.md", days_ahead=30)
        short = request(VIDEO, path="Plans/Log/2026/02/01.md", days_ahead=1)
        short["ttlMs"] = 60000
        self.assertIn("error", events.rpc("events/subscribe", short))
        short["ttlMs"] = 86400000
        self.assertIn("result", events.rpc("events/subscribe", short))
        self.assertEqual(self.verify.call_count, 5)

    def test_daily_rejection_preserves_checkpoint_and_unsubscribe_after_layout_change(self):
        args = dict(name=COMMENT, folder="Journal", days_ahead=0)
        self.rpc(**args)
        original = self.subscriptions()
        def relocated(tool, **kwargs):
            response = self.read(tool, **kwargs)
            for day in response.get("days", []):
                day["path"] = "Another/" + day["path"]
            return response
        self.reader.side_effect = relocated
        self.assertIn("error", events.rpc("events/subscribe", request(**args)))
        self.assertEqual(self.subscriptions(), original)
        self.reader.reset_mock()
        self.rpc("unsubscribe", **args)
        self.reader.assert_not_called()
        self.assertFalse(self.subscriptions())

    def test_gap_target_must_match_known_subscription(self):
        source = self.rpc(name=COMMENT)
        gap = self.rpc(name=GAP, subscription_id=source["id"], source_events=[COMMENT])
        for sid, sources in [(source["id"], [VIDEO]), (gap["id"], [COMMENT])]:
            reply = events.rpc("events/subscribe", request(GAP, subscription_id=sid, source_events=sources))
            self.assertEqual(reply["error"]["code"], -32602)
            self.assertIn("source_events", reply["error"]["message"])
        self.assertEqual(self.verify.call_count, 2)

    def test_overflow_rejected_before_callback(self):
        self.overflow = True
        response = events.rpc("events/subscribe", request(SEARCH, search={"query": "common"}))
        self.assertIn("Narrow", response["error"]["message"])
        self.verify.assert_not_called()
        self.assertEqual(self.subscriptions(), [])

    def test_aggregate_byte_limit_and_order(self):
        self.rpc(aggregate=True, debounce_seconds=0)
        self.changes.extend(change(path="A" * 2000 + str(i) + ".md") for i in range(20))
        for _ in range(3):
            self.tick()
        deliveries = [c.args[1]["data"] for c in self.send.call_args_list]
        self.assertGreater(len(deliveries), 1)
        self.assertTrue(all(len(json.dumps(d, separators=(",", ":"))) <= 32768 for d in deliveries))
        self.assertEqual([r["path"] for d in deliveries for r in d["changes"]],
                         [r["path"] for r in self.changes])

    def test_saved_search_only_emits_membership_changes(self):
        self.matches = {"A.md": "note_text"}
        args = dict(name=SEARCH, search=dict(query="private words", tags=["project"], properties={"active": True}))
        self.rpc(**args)
        self.tick()
        self.send.assert_not_called()
        self.matches = {"B.md": "comment_media_analysis", "A.md": "note_media_analysis"}
        self.generation += 1
        self.rpc(**args)
        self.tick()
        event = self.send.call_args.args[1]
        self.assertEqual(event["name"], SEARCH)
        self.assertEqual(event["data"]["path"], "B.md")
        self.assertEqual(event["data"]["kind"], "entered")
        self.assertEqual(event["data"]["origin"], "comment_media_analysis")
        self.assertNotIn("private", json.dumps(event))
        self.matches.pop("A.md")
        self.generation += 1
        self.tick()
        self.tick()
        self.assertEqual(self.send.call_count, 2)
        row = self.send.call_args.args[1]["data"]
        self.assertEqual((row["kind"], row["path"], row["origin"]), ("left", "A.md", "note_media_analysis"))

    def test_saved_search_backpressure_and_overflow_never_emit_false_departures(self):
        self.rpc(name=GAP)
        self.rpc(name=SEARCH, search=dict(phrase="test"), aggregate=True, debounce_seconds=0)
        self.matches = {f"{i:03}.md": "note_text" for i in range(63)}
        self.generation += 1
        self.tick()
        self.overflow = True
        self.generation += 1
        for _ in range(4):
            self.tick(1)
        for _ in range(2):
            self.tick()
        sent = [c.args[1] for c in self.send.call_args_list]
        rows = [row for e in sent if e["name"] == SEARCH for row in e["data"]["changes"]]
        self.assertEqual([r["path"] for r in rows], sorted(self.matches))
        self.assertTrue(all(r["kind"] == "entered" for r in rows))
        gaps = [e for e in sent if e["name"] == GAP]
        self.assertEqual([e["data"]["reason"] for e in gaps], ["search_overflow"])
        self.overflow = False
        self.matches.clear()
        self.generation += 1
        self.tick()
        self.assertEqual(self.send.call_count, len(sent))
        self.matches["New.md"] = "note_text"
        self.generation += 1
        self.tick()
        self.assertTrue(self.send.call_args.args[1]["data"]["history_gap"])

    def test_blocked_provider_deduplicates_counts_and_clears_per_reason(self):
        self.blocks["gemini"]["daily_limit"] = 1
        self.rpc(name=PROVIDER, providers=["gemini"], include_existing=True)
        self.blocks["openai"]["missing_key"] = 1
        self.tick()
        self.blocks["gemini"]["daily_limit"] = 20
        self.tick()
        self.send.assert_called_once()
        self.blocks["gemini"].clear()
        self.tick()
        self.blocks["gemini"]["daily_limit"] = 3
        self.tick()
        rows = [c.args[1]["data"] for c in self.send.call_args_list]
        self.assertEqual([(r["kind"], r["affected_jobs"]) for r in rows],
                         [("blocked", 1), ("cleared", 0), ("blocked", 3)])
        self.assertTrue(all(r["provider"] == "gemini" for r in rows))

    def test_provider_baseline_stale_check_and_network_grace(self):
        self.blocks["openai"]["provider_access_denied"] = 2
        self.rpc(name=PROVIDER, kinds=["blocked"])
        self.blocks["youtube"]["transport_error"] = 3
        self.tick()
        self.blocks["youtube"].clear()
        self.tick()
        self.blocks["youtube"]["transport_error"] = 1
        self.tick()
        self.tick(55)
        self.send.assert_not_called()
        self.tick()
        self.send.assert_called_once()
        self.stale = True
        self.blocks["youtube"].clear()
        self.tick()
        self.assertIn("youtube/transport_error", self.subscriptions()[0]["cursor"])

    def test_gap_immediate_even_without_future_changes_and_selective(self):
        self.rpc(name=GAP, source_events=[COMMENT])
        source = self.rpc(name=COMMENT)
        self.rpc(name=GAP, subscription_id="unrelated")
        self.rpc(name=GAP, source_events=[VIDEO])
        def expired(tool, **args):
            if tool == "list_comment_changes":
                raise notes.ExpiredCursor
            return self.read(tool, **args)
        self.reader.side_effect = expired
        self.tick()
        self.send.assert_called_once()
        event = self.send.call_args.args[1]
        self.assertEqual(event["name"], GAP)
        self.assertEqual(event["data"]["reason"], "cursor_expired")
        self.assertEqual(event["data"]["subscription_id"], source["id"])
        self.reader.side_effect = self.read
        self.tick()
        self.send.assert_called_once()

    def test_delivery_gap_is_not_recursive(self):
        self.rpc()
        self.rpc(name=GAP)
        self.send.side_effect = CallbackError("http_413")
        self.changes.append(change())
        self.tick()
        self.tick()
        self.assertEqual([c.args[1]["name"] for c in self.send.call_args_list], [notes.NAME, GAP])
        self.assertEqual(self.send.call_args.args[1]["data"]["reason"], "delivery_failed")

    def test_aggregate_quiet_window_order_size_and_immutable_retry(self):
        self.rpc(aggregate=True, debounce_seconds=8, max_batch_size=3)
        self.changes.append(change())
        self.tick()
        self.changes.append(change(path="B.md"))
        self.tick()
        self.tick(4)
        self.send.assert_not_called()
        self.send.side_effect = [CallbackError("http_503"), None, None]
        self.changes.append(change(path="C.md"))
        self.tick(1)
        self.send.assert_called_once()
        self.changes.append(change(path="D.md"))
        self.tick()
        first, retry = [c.args[1] for c in self.send.call_args_list]
        self.assertEqual(first, retry)
        self.assertEqual(first["data"]["change_count"], 3)
        self.assertEqual([r["path"] for r in first["data"]["changes"]], ["Daily/Plan.md", "B.md", "C.md"])
        self.assertNotIn("never send", json.dumps(first))
        self.tick(8)
        self.assertEqual(self.send.call_args.args[1]["data"]["path"], "D.md")

    def test_debounce_delta_and_immediate_override(self):
        self.rpc(debounce_seconds=3)
        self.rpc(debounce_seconds=0)
        self.changes.append(change("modified", previous_revision="a", revision="b", delta={"tasks": 2, "body": 1}))
        self.tick()
        self.send.assert_called_once()
        self.assertIn("tasks +2", self.send.call_args.args[1]["data"]["summary"])
        self.assertNotIn("body", self.send.call_args.args[1]["data"]["delta"])
        self.tick(3)
        self.assertEqual(self.send.call_count, 2)

    def test_coalesced_edit_sums_net_counts(self):
        self.rpc()
        self.changes.append(change("modified", previous_revision="a", revision="b", delta={"tasks": 3}))
        self.tick()
        self.changes.append(change("modified", previous_revision="b", revision="c", delta={"tasks": -1}))
        self.tick()
        self.tick(10)
        self.send.assert_called_once()
        data = self.send.call_args.args[1]["data"]
        self.assertEqual(data["delta"]["tasks"], 2)
        self.assertEqual(data["change_count"], 2)
        self.assertIn("tasks +2", data["summary"])

    def test_attachment_review_and_retention_events_are_metadata_only(self):
        identifier = "12345678-1234-1234-1234-123456789abc"
        row = dict(attachment_id=identifier, client_reference="Stage-1", expires_at_unix=10000,
                   observed_at="2026-03-02T12:00:00Z", url="private", description="private", sha256="private")
        changes = [dict(row, status=s) for s in ("reviewing", "needs_review", "extended", "expiring")]
        changes += [dict(row, status="ready", client_reference="stage-1"),
                    dict(row, status="expired", attachment_id="0" + identifier[1:])]
        with patch.object(notes, "edit_page", side_effect=[
                dict(next_cursor="start"), dict(next_cursor="end", changes=changes, has_more=False)]) as fetch:
            self.rpc(name=ATTACHMENT, attachment_id=identifier, client_reference="Stage-1",
                     statuses=["ready", "needs_review", "expiring", "expired"], aggregate=True, debounce_seconds=0)
            self.tick()
            fetch.assert_called_with("Example", "start", attachments=True)
            self.send.assert_called_once()
            data = self.send.call_args.args[1]["data"]
            self.assertNotIn("private", json.dumps(data))
            self.assertIn("staged image needs review", data["summary"])
            self.assertEqual([c["status"] for c in data["changes"]], ["needs_review", "expiring"])
        for args in (dict(attachment_id="../../a"), dict(client_reference="bad!"), dict(path="A.md"),
                     dict(days_ahead=0), dict(statuses=["approved"])):
            with self.assertRaises(ValueError):
                events.filters({"vault": "Example", **args}, ATTACHMENT)

    def test_edit_reference_daily_outcomes_and_gap(self):
        proposal = "a"*64 + ".12345678-1234-1234-1234-123456789abc"
        stamp = event_store.iso(datetime(2026, 3, 1, 12).timestamp())
        row = dict(path="Journal/2026-03-02.md", observed_at=stamp, client_reference="Batch-1",
                   proposal_id=proposal, preview_version=1, rebased=False, operations={"copy_task": 2},
                   status="verified", previous_status="published", idempotency_key="private", preview="private")
        changes = [dict(row, status=s) for s in ("preview", "awaiting_approval", "saving", "publishing", "published")]
        changes.extend([dict(row, client_reference="batch-1"), dict(row, path="Other.md"), row])
        with patch.object(notes, "edit_page", side_effect=[
                dict(next_cursor="start"), dict(next_cursor="end", changes=changes, has_more=False),
                notes.ExpiredCursor(), dict(next_cursor="fresh")]):
            self.rpc(name=EDIT, client_reference="Batch-1", days_ahead=1, aggregate=True, debounce_seconds=0)
            self.rpc(name=GAP, source_events=[EDIT])
            self.tick()
            self.send.assert_called_once()
            message = self.send.call_args.args[1]
            self.assertNotIn("private", json.dumps(message))
            data = message["data"]
            self.assertIn("edit verified", data["summary"])
            self.assertEqual([(c["status"], c["days_ahead"]) for c in data["changes"]],
                             [("awaiting_approval", 1), ("verified", 1)])
            self.assertEqual(data["operations"], {"copy_task": 2})
            self.tick()
            self.assertEqual(self.send.call_args.args[1]["data"]["source_event"], EDIT)
            self.assertEqual(self.send.call_args.args[1]["data"]["reason"], "cursor_expired")

    def test_multi_note_edits_match_any_destination_once(self):
        paths = ["Other.md", "Plans/A.md", "Plans/B.md"]
        row = dict(path=paths[0], paths=paths, proposal_id="f"*64 + ".12345678-1234-1234-1234-123456789abc",
                   status="verified", previous_status="published", preview_version=2, rebased=True,
                   operations={"add_tag": 3}, observed_at="2026-03-02T12:00:00Z")
        with patch.object(notes, "edit_page", side_effect=[
                dict(next_cursor="a"), dict(next_cursor="b", changes=[row], has_more=False)]):
            self.rpc(name=EDIT, path="Plans/*.md")
            self.tick()
            self.send.assert_called_once()
            data = self.send.call_args.args[1]["data"]
            self.assertEqual((data["path"], data["paths"]), ("Plans/A.md", paths))

    def test_edit_transport_uses_only_the_read_only_route(self):
        with patch.object(notes.planner, "feed_token", return_value="fixture"), \
                patch.object(notes.http.client, "HTTPConnection") as connection:
            client = connection.return_value
            response = client.getresponse.return_value
            response.status = 200
            response.read.return_value = json.dumps(dict(vault="Example", baseline=True,
                                                         next_cursor="a", has_more=False, changes=[]))
            self.assertEqual(notes.edit_page("Example")["next_cursor"], "a")
            connection.assert_called_once_with("127.0.0.1", 8766, timeout=10)
            method, route, body, headers = client.request.call_args.args
            self.assertEqual((method, route), ("POST", "/edit-changes"))
            self.assertEqual(headers["Authorization"], "Bearer fixture")
            self.assertNotIn("fixture", body)
            self.assertEqual(notes.edit_page("Example", attachments=True)["next_cursor"], "a")
            self.assertEqual(client.request.call_args.args[1], "/attachment-changes")
            for code, error in [(409, notes.ExpiredCursor), (401, notes.ReaderUnavailable),
                                (302, notes.ReaderUnavailable), (503, notes.ReaderUnavailable)]:
                response.status = code
                with self.assertRaises(error):
                    notes.edit_page("Example", "a")
            self.assertEqual(client.close.call_count, 6)

    def test_edit_attention_and_scope(self):
        proposal = "a"*64 + ".12345678-1234-1234-1234-123456789abc"
        for args in [dict(attention_only=1), dict(attention_only=True, statuses=["verified"]),
                     dict(client_reference="bad ref"), dict(client_reference="a"*81),
                     dict(proposal_id="x"), dict(statuses=["missing"])]:
            with self.assertRaises(ValueError):
                events.filters({"vault": "Example", **args}, EDIT)
        row = dict(path="Plans/Sub/Plan.md", observed_at="2026-03-02T12:00:00Z", proposal_id=proposal,
                   preview_version=2, rebased=True, operations={}, status="uncertain")
        changes = [dict(row, status="verified"), dict(row, path="Plans2/X.md"),
                   dict(row, proposal_id=proposal.replace("a", "b")), row]
        with patch.object(notes, "edit_page", side_effect=[
                dict(next_cursor="a"), dict(next_cursor="b", changes=changes, has_more=False)]):
            self.rpc(name=EDIT, folder="Plans", proposal_id=proposal, attention_only=True)
            self.tick()
            self.send.assert_called_once()
            self.assertEqual(self.send.call_args.args[1]["data"]["status"], "uncertain")

    def test_daily_nested_tasks_keep_ordered_headings_and_omit_text(self):
        selector = dict(heading_path=["Tasks", "Home"], include_subheadings=False)
        self.rpc(name=TASK, days_ahead=1, marker="x", depth=1, kinds=["completed"],
                 aggregate=True, debounce_seconds=0, **selector)
        stamp = event_store.iso(datetime(2026, 3, 1, 12).timestamp())
        task = dict(path="Journal/2026-03-02.md", kind="completed", line=5, end_line=5, marker="x",
                    status="completed", depth=1, parent_line=4, previous_marker=" ", previous_status="open",
                    observed_at=stamp, text="private", heading_path=["private"])
        self.tasks.extend([dict(task, path="Other.md"), dict(task, depth=0), dict(task, marker="X"),
                           dict(task, kind="added"), task, dict(task, line=6, end_line=6)])
        self.tick()
        self.send.assert_called_once()
        message = self.send.call_args.args[1]
        self.assertEqual(message["name"], TASK)
        self.assertNotIn("private", json.dumps(message))
        data = message["data"]
        self.assertIn("task completed", data["summary"])
        self.assertEqual([(c["line"], c["days_ahead"]) for c in data["changes"]], [(5, 1), (6, 1)])
        self.assertEqual(self.subscriptions()[0]["cursor"], "6")
        calls = [c for c in self.reader.call_args_list if c.args[0] == "list_task_changes"]
        self.assertEqual([{k: c.kwargs[k] for k in selector} for c in calls], [selector, selector])

    def test_property_filters_typed_sides_and_never_delivers_values(self):
        selection = {"property": "state", "from": None, "to": {"next": ["private", False]}}
        self.rpc(name=PROPERTY, days_ahead=1, kinds=["updated"], aggregate=True, debounce_seconds=0, **selection)
        self.assertEqual(self.reader.call_args.kwargs["property_filter"], selection)
        stamp = event_store.iso(datetime(2026, 3, 1, 12).timestamp())
        detail = dict(property="state", kind="updated", previous_type="null", current_type="object",
                      current_value="private")
        self.changes.extend([
            change("modified", "Other.md", observed_at=stamp, property_change=detail),
            change("modified", "Journal/2026-03-03.md", observed_at=stamp, property_change=detail),
            change("modified", "Journal/2026-03-02.md", observed_at=stamp,
                   property_change=dict(property="state", kind="added", current_type="object")),
            change("renamed", "Other.md", previous_path="Journal/2026-03-02.md", previous_revision="old",
                   observed_at=stamp, property_change=detail, previous_value="private"),
            change("modified", "Journal/2026-03-01.md", observed_at=stamp, property_change=detail),
        ])
        self.tick()
        self.send.assert_called_once()
        message = self.send.call_args.args[1]
        self.assertEqual(message["name"], PROPERTY)
        self.assertNotIn("private", json.dumps(message))
        data = message["data"]
        self.assertEqual(data["change_count"], 2)
        self.assertIn("property updated", data["summary"])
        self.assertEqual((data["property"], data["previous_type"], data["current_type"]), ("state", "null", "object"))
        self.assertEqual([(c["note_kind"], c["days_ahead"]) for c in data["changes"]],
                         [("renamed", 1), ("modified", 0)])
        self.assertEqual(self.subscriptions()[0]["cursor"], "5")
        calls = [c for c in self.reader.call_args_list if c.args[0] == "list_changes"]
        self.assertEqual([c.kwargs["property_filter"] for c in calls], [selection, selection])

    def test_property_history_expiry_and_unfiltered_reader_response(self):
        self.rpc(name=PROPERTY, property="state", path="Daily/Plan.md")
        self.rpc(name=GAP, source_events=[PROPERTY])
        self.changes.append(change())
        self.tick()
        self.assertEqual(self.subscriptions()[0]["cursor"], "0")
        self.send.assert_not_called()
        original = self.read
        def expired(tool, **options):
            if tool == "list_changes" and options.get("cursor") is not None:
                raise notes.ExpiredCursor
            return original(tool, **options)
        self.reader.side_effect = expired
        self.tick()
        gap = self.send.call_args.args[1]["data"]
        self.assertEqual((gap["source_event"], gap["reason"]), (PROPERTY, "cursor_expired"))
        self.reader.side_effect = original
        self.changes.append(change(property_change=dict(property="state", kind="added", current_type="boolean")))
        self.tick()
        row = self.send.call_args.args[1]["data"]
        self.assertEqual(row["kind"], "added")
        self.assertTrue(row["history_gap"])

    def test_comments_include_lifecycle_and_both_paths_without_bodies(self):
        row = dict(comment_id="c", version="v", old_path="Inbox/Plan.md", new_path="Other/Plan.md",
                   observed_at=event_store.iso(1), cursor="internal", source="private", body="private")
        self.comments.append(dict(row, kind="created"))
        self.rpc(name=COMMENT, folder="Inbox", comment_id="c")
        self.rpc(name=COMMENT, path="Other/Plan.md", kinds=["renamed"], comment_id="c")
        self.comments.append(dict(row, kind="renamed", comment_id="d"))
        self.comments.extend(dict(row, kind=kind) for kind in COMMENT_KINDS)
        for _ in COMMENT_KINDS:
            self.tick()
        messages = [call.args[1] for call in self.send.call_args_list]
        self.assertCountEqual([m["data"]["kind"] for m in messages], COMMENT_KINDS + ["renamed"])
        for m in messages:
            self.assertEqual(m["name"], COMMENT)
            self.assertEqual(m["data"]["comment_id"], "c")
            self.assertFalse(set(m["data"]) & {"body", "source", "cursor"})
        self.assertNotIn("private", json.dumps(messages))

    def test_sync_heartbeat_is_silent_and_filters_track_intermediate_states(self):
        self.rpc(name=SYNC)
        self.rpc(name=SYNC, states=["offline"], ready=False)
        self.sync.update(observed_at=event_store.iso(2), index=dict(generation=100), image_analysis=dict(pending=2))
        self.tick()
        self.send.assert_not_called()
        self.sync.update(state="offline")
        self.tick()
        self.send.assert_called_once()
        self.sync.update(ready=False)
        self.tick()
        self.tick()
        self.assertEqual(self.send.call_count, 3)
        event = self.send.call_args.args[1]
        self.assertEqual(event["name"], SYNC)
        self.assertIn("ready True to False", event["data"]["summary"])
        self.assertEqual(event["data"], dict(vault="Example", state="offline", previous_state="offline",
                                             summary=event["data"]["summary"], change_count=1, last_observed_at=event_store.iso(10015),
                                             ready=False, previous_ready=True, observed_at=event_store.iso(10015)))
        self.sync.update(state="synced", ready=True)
        self.tick()
        self.assertEqual(self.send.call_count, 4)

    def test_health_only_discovery_and_existing_subscription_identity(self):
        catalog = {event["name"]: event["inputSchema"]["properties"] for event in self.rpc("list")["events"]}
        self.assertEqual({name for name, fields in catalog.items() if "health_only" in fields},
                         {SYNC, PROVIDER, IMAGE, VIDEO})
        for name in (SYNC, PROVIDER, IMAGE, VIDEO):
            self.assertIs(catalog[name]["health_only"]["default"], False)
            original = self.rpc(name=name)["id"]
            self.assertEqual(original, self.rpc(name=name, health_only=False)["id"])
            self.assertNotEqual(original, self.rpc(name=name, health_only=True)["id"])
            self.rpc("unsubscribe", name=name, health_only=True)
        self.assertEqual(len(self.subscriptions()), 4)

    def test_sync_health_ignores_ordinary_cycles_and_failed_retries(self):
        self.rpc(name=SYNC, health_only=True)
        for state in ["syncing", "synced"] * 3:
            self.sync.update(state=state, index=dict(generation=304))
            self.tick()
        self.send.assert_not_called()
        self.sync.update(state="error")
        self.tick()
        for state in ("offline", "paused", "unknown", "stale", "unconfigured", "syncing", "error", "syncing"):
            self.sync.update(state=state)
            self.tick()
        self.send.assert_called_once()
        self.rpc(name=SYNC, health_only=True)  # renewing during retry preserves the failure
        self.sync.update(state="synced")
        self.tick()
        rows = [call.args[1]["data"] for call in self.send.call_args_list]
        self.assertEqual([row["health_changes"] for row in rows], [["sync_failed"], ["sync_recovered"]])
        self.assertEqual(rows[1]["previous_state"], "syncing")
        self.assertIn("sync recovered", rows[1]["summary"])
        self.assertNotIn("failed", rows[1])

    def test_sync_health_tracks_readiness_and_filtered_aggregated_recovery(self):
        self.rpc(name=SYNC, health_only=True, aggregate=True, debounce_seconds=30)
        self.rpc(name=SYNC, health_only=True, ready=True, states=["synced"])
        for state, ready in [("syncing", False), ("error", False), ("syncing", False), ("synced", True)]:
            self.sync.update(state=state, ready=ready)
            self.tick()
        self.send.assert_called_once()
        both = ["readiness_restored", "sync_recovered"]
        self.assertEqual(self.send.call_args.args[1]["data"]["health_changes"], both)
        self.tick(30)
        rows = self.send.call_args.args[1]["data"]["changes"]
        self.assertEqual([r["health_changes"] for r in rows], [["readiness_lost"], ["sync_failed"], both])

    def test_sync_health_unconfigured_baseline_and_observer_loss(self):
        self.sync.update(state="unconfigured")
        self.rpc(name=SYNC, health_only=True)
        self.tick()
        self.sync.update(state="synced")
        self.tick()
        self.send.assert_not_called()
        self.sync.update(state="unconfigured")
        self.tick()
        self.assertEqual(self.send.call_args.args[1]["data"]["health_changes"], ["sync_failed"])

    def test_media_health_filters_failures_and_advances_past_successes(self):
        self.rpc(name=IMAGE, health_only=True)
        self.rpc(name=VIDEO, health_only=True, statuses=["failed", "failed_permanently", "retrying", "ready"])
        for kind, stage, statuses in [
            ("image", "analysis", ["ready", "failed", "failed_permanently"]),
            ("video", "metadata", ["ready", "skipped", "failed"]),
            ("video", "analysis", ["ready", "deferred", "retrying", "skipped", "failed_permanently"]),
        ]:
            for status in statuses:
                self.media.append(dict(media_kind=kind, media_index=0, revision="r", path="A.md", stage=stage,
                                       status=status, observed_at=event_store.iso(1)))
        self.tick()
        self.tick()
        self.tick()
        rows = [call.args[1]["data"] for call in self.send.call_args_list]
        self.assertCountEqual([(r["media_kind"], r["stage"], r["status"]) for r in rows],
                              [("image", "analysis", "failed"), ("image", "analysis", "failed_permanently"),
                               ("video", "metadata", "failed"), ("video", "analysis", "failed_permanently")])
        self.assertTrue(all(s["cursor"] == str(len(self.media)) for s in self.subscriptions()))

    def test_provider_health_groups_reason_churn_and_excludes_configured_budgets(self):
        self.rpc(name=PROVIDER, health_only=True)
        self.blocks["gemini"] = {"daily_limit": 5, "daily_duration_limit": 3}
        self.tick()
        self.send.assert_not_called()
        self.blocks["gemini"].update(key_unavailable=1, authorization_or_quota=2)
        self.tick()
        self.blocks["gemini"] = {"daily_limit": 8, "provider_paused": 9}
        self.tick()
        self.send.assert_called_once()
        self.blocks["gemini"] = {"daily_limit": 8}
        self.tick()
        rows = [call.args[1]["data"] for call in self.send.call_args_list]
        self.assertEqual([(r["kind"], r["affected_jobs"]) for r in rows], [("blocked", 3), ("cleared", 0)])
        self.assertEqual(rows[0]["reason"], rows[1]["reason"])

    def test_provider_health_preserves_grace_and_escalates_real_failures(self):
        self.rpc(name=PROVIDER, health_only=True, kinds=["blocked"])
        self.blocks["youtube"] = {"transport_error": 1}
        self.tick()
        self.blocks["youtube"] = {"provider_error": 1}
        self.tick(55)
        self.send.assert_not_called()
        self.tick()
        self.send.assert_called_once()
        self.blocks["openai"] = {"provider_network_error": 1}
        self.tick()
        self.blocks["openai"] = {"missing_key": 1}
        self.tick()
        self.assertEqual(self.send.call_count, 2)
        self.assertEqual(self.send.call_args.args[1]["data"]["reason"], "missing_key")

    def test_media_stages_owners_and_filtered_checkpoints(self):
        image = dict(media_kind="image", media_index=0, revision="r", path="A.md",
                     stage="analysis", status="ready", observed_at=event_store.iso(1), target="private")
        video = dict(image, media_kind="video", comment_id="c", comment_version="v", analysis_offset=3,
                     description="private")
        self.media.append(image)
        self.rpc(name=IMAGE, owner="note", media_index=0)
        self.rpc(name=VIDEO, owner="comment", comment_id="c", stages=["analysis"],
                 statuses=["ready", "failed_permanently"])
        self.rpc(name=VIDEO, stages=["metadata"])
        self.media.extend([dict(image, media_index=1), dict(image, comment_id="c"),
                           dict(video, stage="metadata"), dict(video, status="deferred"),
                           dict(video, comment_id="d"), dict(video, status="failed_permanently",
                                                           reason="provider_denied"), image, video])
        self.tick()
        self.tick()
        self.tick()
        messages = [c.args[1] for c in self.send.call_args_list]
        self.assertEqual(len(messages), 4)
        self.assertNotIn("private", json.dumps(messages))
        self.assertEqual([m["data"]["status"] for m in messages if m["name"] == IMAGE], ["ready"])
        results = [m["data"] for m in messages if m["name"] == VIDEO]
        self.assertCountEqual([(r["stage"], r["status"]) for r in results],
                              [("analysis", "failed_permanently"), ("analysis", "ready"), ("metadata", "ready")])
        self.assertIn("provider_denied", [r.get("reason") for r in results])
        self.assertTrue(all(r["analysis_offset"] == 3 and r["comment_version"] == "v" for r in results))
        self.assertTrue(all(s["cursor"] == str(len(self.media)) for s in self.subscriptions()))

    def test_comment_and_media_gaps_rebaseline_independently(self):
        self.rpc(name=COMMENT)
        self.rpc(name=VIDEO)
        def expired(tool, **args):
            if "cursor" in args:
                raise notes.ExpiredCursor
            return self.read(tool, **args)
        self.reader.side_effect = expired
        self.tick()
        self.send.assert_not_called()
        self.reader.side_effect = self.read
        self.comments.append(dict(kind="deleted", comment_id="c", version="v", observed_at=event_store.iso(1)))
        self.media.append(dict(media_kind="video", media_index=0, revision="r", path="A.md",
                               stage="metadata", status="ready", observed_at=event_store.iso(1)))
        self.tick()
        self.assertEqual(self.send.call_count, 2)
        self.assertTrue(all(c.args[1]["data"]["history_gap"] for c in self.send.call_args_list))

    def test_daily_subscription_is_distinct_and_has_no_fixed_path(self):
        normal = self.rpc()
        daily = self.rpc(name=notes.DAILY)
        self.assertNotEqual(normal["id"], daily["id"])
        self.assertEqual(self.rpc(name=notes.DAILY, days_ahead=0), daily)
        for args in [dict(folder="Daily"), dict(path="Static.md"), dict(kinds=["renamed"])]:
            self.assertIn("error", events.rpc("events/subscribe", request(name=notes.DAILY, **args)))
        self.rpc("unsubscribe", name=notes.DAILY)
        self.assertEqual([s["id"] for s in self.subscriptions()], [normal["id"]])

    def test_daily_lookahead_calendar_boundaries_aggregation_and_rename(self):
        self.rpc(name=notes.DAILY, days_ahead=2, aggregate=True, debounce_seconds=0)
        self.reader.reset_mock()
        stamp = event_store.iso(datetime(2026, 12, 31, 23, 59).timestamp())
        self.changes.extend([
            change(path="Journal/2026-12-30.md", observed_at=stamp),
            change(path="Journal/2026-12-31.md", observed_at=stamp),
            change("renamed", "Journal/2027-01-02.md", previous_path="Journal/2027-01-01.md",
                   observed_at=stamp, previous_revision="old"),
            change(path="Journal/2027-01-03.md", observed_at=stamp),
        ])
        self.tick()
        rows = self.send.call_args.args[1]["data"]["changes"]
        self.assertEqual([(r["kind"], r["date"], r["days_ahead"]) for r in rows], [
            ("created", "2026-12-31", 0), ("removed", "2027-01-01", 1), ("created", "2027-01-02", 2)])
        self.assertNotIn("revision", rows[1])
        self.assertNotIn("previous_revision", rows[2])
        self.assertEqual(sum(c.args[0] == "list_daily_notes" for c in self.reader.call_args_list), 1)

    def test_same_path_edits_across_midnight_keep_distinct_offsets(self):
        self.rpc(name=notes.DAILY, days_ahead=1)
        midnight = datetime(2026, 6, 1).timestamp()
        path = "Journal/2026-06-01.md"
        self.changes.extend([
            change("modified", path, observed_at=event_store.iso(midnight - 1), previous_revision="start"),
            change("modified", path, observed_at=event_store.iso(midnight), previous_revision="new"),
        ])
        self.tick()
        self.tick(10)
        self.tick(1)
        self.assertEqual([c.args[1]["data"]["days_ahead"] for c in self.send.call_args_list], [1, 0])

    def test_daily_filter_matches_same_side_of_note_and_comment_moves(self):
        self.now.return_value = datetime(2028, 2, 28, 12).timestamp()
        self.rpc(name=COMMENT, days_ahead=1)
        # This exact path becomes eligible later in the subscription, but is
        # outside both windows when these moves are observed.
        self.rpc(name=COMMENT, days_ahead=1, path="Journal/2028-03-01.md")
        self.rpc(name=notes.NAME, days_ahead=0)
        self.rpc(name=notes.NAME, days_ahead=0, path="Journal/2028-03-01.md")
        stamp = event_store.iso(datetime(2028, 2, 28, 12).timestamp())
        row = dict(comment_id="c", version="v", observed_at=stamp, date="bogus", days_ahead=20)
        self.comments.extend([
            dict(row, kind="updated", new_path="Journal/2028-03-01.md"),
            dict(row, kind="deleted", new_path=None, old_path=None),
            dict(row, kind="reattached", old_path="Journal/2028-02-29.md", new_path="Journal/2028-03-01.md"),
            dict(row, kind="renamed", old_path="Journal/2028-02-28.md", new_path="Journal/2028-02-29.md"),
        ])
        self.changes.append(change("renamed", "Journal/2028-03-01.md", previous_path="Journal/2028-02-28.md",
                                   observed_at=stamp, rename_basis="exact", similarity=1.0))
        self.tick()
        self.tick()
        self.assertCountEqual([(c.args[1]["name"], c.args[1]["data"]["date"]) for c in self.send.call_args_list],
                              [(COMMENT, "2028-02-29"), (COMMENT, "2028-02-29"), (notes.NAME, "2028-02-28")])

    def test_daily_filter_media_and_comment_owners(self):
        self.rpc(name=IMAGE, days_ahead=30)
        self.rpc(name=VIDEO, days_ahead=30, owner="comment")
        row = dict(media_index=0, revision="r", stage="analysis", status="ready",
                   observed_at=event_store.iso(datetime(2026, 1, 1, 12).timestamp()))
        for path in ("Journal/2026-01-31.md", "Journal/2026-02-01.md", "Other.md"):
            self.media.extend([dict(row, path=path, media_kind="image"),
                               dict(row, path=path, media_kind="video", comment_id="c")])
        self.tick()
        self.tick()
        self.assertCountEqual([(c.args[1]["name"], c.args[1]["data"]["days_ahead"])
                               for c in self.send.call_args_list], [(IMAGE, 30), (VIDEO, 30)])

    def test_daily_search_rollover_is_silent_until_membership_changes(self):
        midnight = datetime(2026, 1, 2).timestamp()
        self.now.return_value = midnight - 10
        self.rpc(name=SEARCH, search={"query": "plan"}, days_ahead=1)
        self.matches = {"Journal/2026-01-02.md": "note_text", "Journal/2026-01-03.md": "comment_text"}
        self.generation += 1
        self.tick()
        self.generation += 1
        self.tick()
        self.send.assert_called_once()
        self.matches = {}
        self.generation += 1
        self.tick()
        self.tick()
        rows = [c.args[1]["data"] for c in self.send.call_args_list]
        self.assertEqual([(r["kind"], r["days_ahead"]) for r in rows],
                         [("entered", 1), ("left", 0), ("left", 1)])

    def test_incomplete_or_ambiguous_daily_layout_rejected(self):
        start = date(2026, 1, 1)
        first = dict(date="2026-01-01", path="A.md")
        for other in ([], [first], [dict(date="2026-01-02", path="A.md")],
                      [dict(date="2026-01-02", path="../outside.md")]):
            with patch.object(notes, "read", return_value=dict(vault="Example", days=[first, *other])):
                with self.assertRaises(notes.ReaderUnavailable):
                    event_paths.daily_paths("Example", start, 1)
        with self.assertRaises(notes.ReaderUnavailable):
            event_paths.observation_day("2026-01-01T00:00:00")

    def test_midnight_is_silent_even_with_tomorrows_note_already_present(self):
        midnight = datetime(2026, 7, 2).timestamp()
        self.now.return_value = midnight - 10
        self.rpc(name=notes.DAILY)
        tomorrow = "Journal/2026-07-02.md"
        self.changes.append(change(path=tomorrow, observed_at=event_store.iso(midnight - 10)))
        self.tick(5)
        self.tick(5)
        self.tick(5)
        self.send.assert_not_called()
        self.changes.extend([
            change("modified", "Journal/2026-07-01.md", observed_at=event_store.iso(midnight + 1)),
            change("modified", tomorrow, observed_at=event_store.iso(midnight + 2)),
        ])
        self.tick()
        self.tick(10)
        self.send.assert_called_once()
        message = self.send.call_args.args[1]
        self.assertEqual(message["name"], notes.DAILY)
        self.assertEqual(message["data"]["date"], "2026-07-02")
        self.assertEqual(message["data"]["kind"], "modified")

    def test_delayed_page_uses_observation_day_and_missing_path(self):
        self.rpc(name=notes.DAILY)
        before = datetime(2026, 1, 1, 23, 59, 59).astimezone(timezone.utc).isoformat()
        after = datetime(2026, 1, 2).astimezone(timezone.utc).isoformat()
        self.changes.extend([
            change(path="Journal/2026-01-01.md", observed_at=before),
            change(path="Journal/2026-01-02.md", observed_at=before),
            change("removed", "Journal/2026-01-02.md", revision=None, observed_at=after),
        ])
        self.reader.reset_mock()
        self.tick()
        self.tick(1)
        self.assertEqual([c.args[1]["data"]["date"] for c in self.send.call_args_list],
                         ["2026-01-01", "2026-01-02"])
        self.assertEqual(sum(c.args[0] == "list_daily_notes" for c in self.reader.call_args_list), 2)

    def test_rename_into_or_out_of_daily_path_and_retry_layout_failure(self):
        self.rpc(name=notes.DAILY, kinds=["removed", "created"])
        target = "Journal/2026-01-01.md"
        stamp = event_store.iso(datetime(2026, 1, 1, 12).timestamp())
        self.changes.extend([
            change("renamed", target, previous_path="Other.md", observed_at=stamp, previous_revision="old"),
            change("renamed", "Other.md", previous_path=target, observed_at=stamp, previous_revision="old"),
        ])
        with patch.object(event_paths, "daily_paths", side_effect=notes.ReaderUnavailable):
            self.tick()
        self.assertEqual(self.subscriptions()[0]["cursor"], "0")
        self.send.assert_not_called()
        self.tick()
        self.tick(1)
        rows = [c.args[1]["data"] for c in self.send.call_args_list]
        self.assertEqual([row["kind"] for row in rows], ["created", "removed"])
        self.assertNotIn("Other.md", json.dumps(rows))
        self.assertNotIn("previous_revision", rows[0])
        self.assertNotIn("revision", rows[1])

    def test_validate_before_callback_and_reject_failed_challenge(self):
        for args in [dict(path="../Secret.md"), dict(folder=".hidden"), dict(folder="A\\B"),
                     dict(path="C:/Note.md"), dict(folder="/A"), dict(kinds=["delete"]),
                     dict(kinds=[]), dict(kinds=["created"] * 2), dict(vault=""),
                     dict(folder="A", path="A/Note.md"), dict(unknown=True)]:
            result = events.rpc("events/subscribe", request(**args))
            self.assertEqual(result["error"]["code"], -32602)
        self.verify.assert_not_called()
        self.verify.side_effect = CallbackError("challenge_failed")
        self.assertEqual(events.rpc("events/subscribe", request())["error"]["code"], -32015)
        self.assertEqual(self.subscriptions(), [])

    def test_no_history_on_subscribe_and_duplicate_refresh_preserves_progress(self):
        self.changes.append(change())
        first = self.rpc(kinds=["renamed", "removed"])
        self.changes.append(change("removed", revision=None, previous_revision="old"))
        self.assertEqual(first, self.rpc(kinds=["removed", "renamed"]))
        self.verify.assert_called_once()
        self.tick()
        self.send.assert_called_once()
        payload = self.send.call_args.args[1]["data"]
        self.assertEqual(payload["previous_revision"], "old")
        self.assertNotIn("body", payload)
        self.assertNotIn("revision", payload)
        self.tick()
        self.send.assert_called_once()
        self.assertEqual(self.subscriptions()[0]["cursor"], "2")
        if os.name == "nt":
            raw = events.DATABASE.read_bytes()
            for value in (SECRET, URL, "Example"):
                self.assertNotIn(value.encode(), raw)

    def test_all_path_subscriptions_share_writer_glob_semantics(self):
        names = {e["name"] for e in EVENTS if "path" in e["inputSchema"]["properties"]}
        self.assertEqual(names, {notes.NAME, COMMENT, EDIT, TASK, PROPERTY, IMAGE, VIDEO})
        for name in names:
            with self.subTest(name=name):
                args = request(name, path="Plans/**/Week-??.md")["arguments"]
                if name == PROPERTY:
                    args["property"] = "state"
                args = events.filters(args, name)
                field = event_paths.PATH_FIELDS[name][0]
                rows = [{field: p} for p in ("Plans/Week-01.md", "Plans/2026/Jan/Week-02.md",
                                              "Plans/Week-1.md", "plans/Week-01.md", "Other/Week-01.md")]
                self.assertEqual(list(event_paths.filter_paths(name, args, rows)), rows[:2])

    def test_path_glob_components_are_case_sensitive_and_literal_except_stars_and_questions(self):
        for pattern, yes, no in [
            ("*.md", "Plan.md", "A/Plan.md"),
            ("**/*.md", "Plan.md", "Plan.MD"),
            ("**", "A/Plan.MD", None),
            ("Plans/**", "Plans/A/B.md", "Plans2/B.md"),
            ("**/A/**/B?.md", "x/A/y/A/z/B\u2600.md", "A/B12.md"),
            ("A[1]/{draft}*.md", "A[1]/{draft}.md", "A1/{draft}X.md"),
            ("A/*-*.m?", "A/-.md", "A/b/c-d.md"),
            ("**/202?-*/Plan.md", "2026-01/Plan.md", "20261-01/Plan.md"),
        ]:
            with self.subTest(pattern=pattern):
                args = events.filters(dict(vault="Example", path=pattern), notes.NAME)
                self.assertTrue(event_paths.matches_location(args, yes))
                if no:
                    self.assertFalse(event_paths.matches_location(args, no))

    def test_invalid_path_globs_fail_before_baseline_or_callback(self):
        for pattern in ("../*.md", "**/.private/*.md", "/**", "**//*.md", "a\\\\*.md",
                        "A:**", "Plans/**.md", "a**/Plan.md", "***", "A/**/", "**/*.png",
                        "**/File", "a"*4096+"*", 1, None):
            with self.subTest(pattern=pattern):
                result = events.rpc("events/subscribe", request(path=pattern))
                self.assertEqual(result["error"]["code"], -32602)
                self.assertIn("path", result["error"]["message"])
        for args in [dict(folder="Plans/*"), dict(path="**", folder="Plans")]:
            self.assertIn("error", events.rpc("events/subscribe", request(**args)))
        self.reader.assert_not_called()
        self.verify.assert_not_called()

    def test_glob_on_both_sides_of_move_emits_once_and_unsubscribes(self):
        args = dict(path="**/Plan*.md", kinds=["renamed"])
        self.rpc(**args)
        self.changes.append(change("renamed", "Elsewhere/Plan-B.md", previous_path="Plan-A.md",
                                   previous_revision="old", rename_basis="exact", similarity=1))
        self.tick()
        self.send.assert_called_once()
        self.assertEqual(self.send.call_args.args[1]["data"]["path"], "Elsewhere/Plan-B.md")
        self.rpc("unsubscribe", **args)
        self.assertFalse(self.subscriptions())

    def test_daily_glob_requires_same_side_of_comment_move(self):
        self.now.return_value = datetime(2026, 1, 31, 12).timestamp()
        bad = request(COMMENT, path="Journal/**/2026-03-*.md", days_ahead=1)
        self.assertIn("days_ahead", events.rpc("events/subscribe", bad)["error"]["message"])
        self.rpc(name=COMMENT, path="**/2026-02-??.md", days_ahead=1)
        row = dict(comment_id="c", version="v", kind="renamed", observed_at=event_store.iso(time.time()),
                   old_path="Journal/2026-01-31.md", new_path="Other/2026-02-01.md")
        self.comments.extend([row, dict(row, old_path="Journal/2026-02-01.md")])
        self.tick()
        self.send.assert_called_once()
        data = self.send.call_args.args[1]["data"]
        self.assertEqual((data["date"], data["days_ahead"]), ("2026-02-01", 1))
        self.assertEqual(data["old_path"], "Journal/2026-02-01.md")
        self.assertFalse(self.subscriptions()[0]["queue"])

    def test_matching_both_rename_paths_and_folder_boundaries(self):
        self.rpc(folder="Daily")
        self.rpc(path="Daily/Plan.md")
        self.rpc(path="Elsewhere/Plan.md")
        self.changes.extend([change(path="DailyBackup/X.md"), change(
            "renamed", "Elsewhere/Plan.md", previous_path="Daily/Plan.md", previous_revision="old",
            rename_basis="similar", similarity=0.99)])
        self.tick()
        self.assertEqual(self.send.call_count, 3)
        for call in self.send.call_args_list:
            self.assertEqual(call.args[1]["data"]["kind"], "renamed")
            self.assertEqual(call.args[1]["data"]["previous_path"], "Daily/Plan.md")

    def test_coalesce_until_quiet_and_preserve_original_revision(self):
        self.rpc()
        self.changes.append(change("modified", previous_revision="a", revision="b"))
        self.tick()
        self.changes.append(change("modified", previous_revision="b", revision="c"))
        self.tick()
        self.tick()
        self.send.assert_not_called()
        self.tick()
        self.send.assert_called_once()
        payload = self.send.call_args.args[1]["data"]
        self.assertEqual((payload["previous_revision"], payload["revision"]), ("a", "c"))

    def test_sustained_editing_has_a_maximum_wait(self):
        self.rpc()
        for i in range(13):
            self.changes.append(change("modified", previous_revision=str(i), revision=str(i + 1)))
            self.tick()
        self.send.assert_called_once()
        self.assertEqual(self.send.call_args.args[1]["data"]["revision"], "12")

    def test_interrupted_send_has_a_lease_and_retries_the_same_message(self):
        self.rpc()
        self.changes.append(change())
        self.send.side_effect = RuntimeError("simulated shutdown")
        with self.assertRaises(RuntimeError):
            self.tick()
        self.send.side_effect = None
        self.tick()
        self.send.assert_called_once()
        self.tick(60)
        a, b = self.send.call_args_list
        self.assertEqual(a.args[1], b.args[1])
        self.assertEqual(self.subscriptions()[0]["queue"], [])

    def test_retries_survive_reopen_and_rotation_and_stop_on_revocation(self):
        self.rpc()
        self.changes.append(change())
        self.send.side_effect = [CallbackError("http_503"), CallbackError("http_410")]
        self.tick()
        params = request()
        params["delivery"]["secret"] = "whsec_" + base64.b64encode(b"z" * 32).decode()
        events.subscribe(params)
        self.tick(1)
        self.send.assert_called_once()
        self.tick()
        a, b = self.send.call_args_list
        self.assertEqual(a.args[1], b.args[1])
        self.assertEqual(b.args[0]["previous_secret"], SECRET)
        self.assertEqual(self.subscriptions(), [])

    def test_inflight_unauthorized_response_cannot_revoke_rotated_secret(self):
        self.rpc()
        self.changes.append(change())
        def rotate(*_):
            params = request()
            params["delivery"]["secret"] = "whsec_" + base64.b64encode(b"r" * 32).decode()
            events.subscribe(params)
            raise CallbackError("http_401")
        self.send.side_effect = rotate
        self.tick()
        self.assertEqual(len(self.subscriptions()), 1)
        self.send.side_effect = None
        self.tick()
        a, b = self.send.call_args_list
        self.assertEqual(a.args[1], b.args[1])
        self.assertNotEqual(a.args[0]["secret"], b.args[0]["secret"])
        self.assertEqual(self.subscriptions()[0]["delivered"], 1)

    def test_renewal_cannot_resurrect_unsubscribed_callback(self):
        self.rpc()
        self.tick(301)
        self.verify.side_effect = lambda *_: self.rpc("unsubscribe")
        self.assertIn("error", events.rpc("events/subscribe", request()))
        self.assertFalse(self.subscriptions())

    def test_pending_delivery_survives_its_journal_being_unavailable(self):
        self.rpc()
        self.changes.append(change())
        self.send.side_effect = [CallbackError("http_503"), None]
        self.tick()
        with patch.object(worker, "collect", side_effect=notes.ReaderUnavailable):
            self.tick()
        self.assertEqual(self.subscriptions()[0]["delivered"], 1)
        self.assertEqual(self.send.call_args_list[0].args[1], self.send.call_args_list[1].args[1])

    def test_bad_page_does_not_repeat_events_or_advance_the_checkpoint(self):
        self.rpc()
        self.changes.append(change())
        for page in [dict(changes=[change()], has_more=False, next_cursor="0"),
                     dict(changes=[], has_more=True, next_cursor="0"),
                     dict(changes=[change()], has_more="true", next_cursor="1"),
                     {}]:
            self.reader.side_effect = [{"vaults": ["Example"]}, dict(vault="Example", baseline=False, **page)]
            self.tick()
            self.send.assert_not_called()
            self.assertEqual(self.subscriptions()[0]["cursor"], "0")
        self.reader.side_effect = self.read
        self.tick()
        self.assertEqual(self.subscriptions()[0]["delivered"], 1)

    def test_incomplete_scan_and_history_eviction(self):
        self.rpc()
        self.reader.side_effect = notes.ReaderUnavailable
        self.tick()
        self.reader.side_effect = [{"vaults": ["Example"]}, notes.ExpiredCursor,
                                   self.read("list_changes", "Example")]
        self.tick()
        self.send.assert_not_called()
        self.reader.side_effect = self.read
        self.changes.append(change())
        self.tick()
        self.assertTrue(self.send.call_args.args[1]["data"]["history_gap"])

    def test_unsubscribe_expiry_and_vault_revocation(self):
        self.rpc()
        self.rpc("unsubscribe")
        self.rpc("unsubscribe")
        events.subscribe(dict(request(), ttlMs=1000))
        self.changes.append(change())
        self.tick()
        self.assertEqual(self.subscriptions(), [])
        self.rpc()
        self.reader.side_effect = [{"vaults": ["Other"]}]
        self.tick()
        self.assertEqual(self.subscriptions(), [])
        self.send.assert_not_called()

    def test_filtered_pages_and_ordered_recovery(self):
        self.rpc(folder="Daily")
        self.changes.extend([change(path="Other/X.md")] * 50)
        self.changes.extend([change(), change(path="Daily/Second.md")])
        self.tick()
        self.send.assert_not_called()
        self.send.side_effect = [CallbackError("http_413"), None]
        self.tick(1)
        self.tick(1)
        self.assertEqual(self.send.call_count, 2)
        self.assertTrue(self.send.call_args.args[1]["data"]["history_gap"])
        self.assertEqual(self.subscriptions()[0]["failed"], 1)


DOCKER = "--docker" in sys.argv


class Reader(Fixture):
    @unittest.skipUnless(DOCKER,
                         "pass --docker to start a local synthetic reader")
    def test_disposable_reader(self):
        import smoke
        (self.root / "config.yaml").write_text("vaults: [Example]\n")
        vault = self.root / "vaults" / "Example"
        (vault / ".obsidian").mkdir(parents=True)
        (vault / ".obsidian" / "daily-notes.json").write_text(
            json.dumps({"folder": "Planner", "format": "YYYY/MM/DD"}))
        fixture = smoke.LocalMcp()
        self.addCleanup(fixture.doCleanups)
        fixture.fixture_image = "obsidian-mcp:local"
        status = self.root / "status"
        status.mkdir()
        port, _ = fixture.start_docker_reader(self.root, sync_status=status)
        self.enterContext(patch.object(notes, "READER_PORT", port))
        self.enterContext(patch.object(worker, "POLL_SECONDS", 0))
        self.enterContext(patch.object(notes, "QUIET", 0))

        def wait(check):
            end = time.monotonic() + 25
            while time.monotonic() < end:
                try:
                    if check():
                        return
                except notes.ReaderUnavailable:
                    pass
                time.sleep(0.3)
            self.fail("Timed out waiting for synthetic journal")

        wait(lambda: notes.page("Example"))
        with self.assertRaises(notes.ExpiredCursor):
            notes.page("Example", "expired")
        with self.assertRaises(notes.ExpiredCursor):
            notes.page("Example", "expired", "list_media_changes")
        with self.assertRaises(notes.ExpiredCursor):
            notes.page("Example", "expired", "list_task_changes")
        def observe(state):
            (status / "Example.json").write_text(json.dumps(dict(
                vault="Example", version=1, source="desktop", state=state, observed_at=event_store.iso(time.time() - 2))))
            wait(lambda: notes.read("get_sync_status", vault="Example")["state"] == state)
            worker.tick()

        observe("synced")
        self.rpc(name=SYNC, health_only=True)
        for state in ("syncing", "synced", "offline", "syncing", "error", "synced"):
            observe(state)
        self.assertEqual([call.args[1]["data"]["health_changes"] for call in self.send.call_args_list],
                         [["sync_failed"], ["sync_recovered"]])
        self.rpc("unsubscribe", name=SYNC, health_only=True)
        self.send.reset_mock()
        for name in (SYNC, IMAGE, VIDEO, PROVIDER, GAP):
            self.rpc(name=name)
        worker.tick()
        self.send.assert_not_called()
        self.rpc()

        def received(number):
            worker.tick()
            return self.send.call_count == number

        note = vault / "Plan.md"
        note.write_text("# Synthetic example\n")
        wait(lambda: received(1))
        note.write_text("# Edited synthetic example\n")
        wait(lambda: received(2))
        note = note.rename(vault / "Renamed.md")
        wait(lambda: received(3))
        note.unlink()
        wait(lambda: received(4))
        messages = [call.args[1] for call in self.send.call_args_list]
        self.assertEqual([m["data"]["kind"] for m in messages], ["created", "modified", "renamed", "removed"])
        self.assertNotIn("Synthetic example", json.dumps(messages))
        self.assertEqual(messages[1]["data"]["delta"]["bytes"], 7)

        self.rpc("unsubscribe")
        self.rpc(name=notes.DAILY)
        day = datetime.now().date()
        relative = day.strftime("Planner/%Y/%m/%d.md")
        daily = vault / relative
        daily.parent.mkdir(parents=True)
        daily.write_text("First entry")
        wait(lambda: received(5))
        self.assertEqual(notes.read("read_daily_note", vault="Example", date=day.isoformat()),
                         notes.read("read_file", vault="Example", path=relative))
        daily.write_text("Second entry")
        wait(lambda: received(6))
        daily.unlink()
        wait(lambda: received(7))
        daily_events = [c.args[1] for c in self.send.call_args_list[4:]]
        self.assertEqual([e["data"]["kind"] for e in daily_events], ["created", "modified", "removed"])
        for event in daily_events:
            self.assertEqual(event["name"], notes.DAILY)
            self.assertEqual(event["data"]["date"], day.isoformat())
            self.assertEqual(event["data"]["path"], relative)

        self.rpc("unsubscribe", name=notes.DAILY)
        rejected = events.rpc("events/subscribe", request(COMMENT, days_ahead=1, folder="Other"))
        self.assertEqual(rejected["error"]["code"], -32602)
        self.assertIn("days_ahead", rejected["error"]["message"])
        self.rpc(name=notes.DAILY, days_ahead=2)
        future = day + timedelta(days=2)
        relative = future.strftime("Planner/%Y/%m/%d.md")
        (vault / relative).parent.mkdir(parents=True, exist_ok=True)
        (vault / relative).write_text("Upcoming entry")
        wait(lambda: received(8))
        upcoming = self.send.call_args.args[1]["data"]
        self.assertEqual((upcoming["date"], upcoming["days_ahead"], upcoming["path"]),
                         (future.isoformat(), 2, relative))
        self.assertEqual(notes.read("read_daily_note", vault="Example", date=future.isoformat()),
                         notes.read("read_file", vault="Example", path=relative))
        self.rpc("unsubscribe", name=notes.DAILY, days_ahead=2)
        self.rpc(name=SEARCH, search={"tags": ["fixture"], "properties": {"active": True}})
        note.write_text("---\nactive: true\n---\n#fixture\n")
        wait(lambda: received(9))
        note.write_text("---\nactive: false\n---\n#fixture\n")
        wait(lambda: received(10))
        self.assertEqual([c.args[1]["data"]["kind"] for c in self.send.call_args_list[8:]], ["entered", "left"])
        self.rpc("unsubscribe", name=SEARCH, search={"tags": ["fixture"], "properties": {"active": True}})
        self.send.reset_mock()
        selection = {"property": "active", "from": False, "to": "ready"}
        self.rpc(name=PROPERTY, path="**/Renam?d*.md", **selection)
        baseline = notes.read("list_changes", vault="Example")["next_cursor"]
        note.write_text("---\nactive: false\n---\nunrelated edit\n")
        wait(lambda: notes.read("list_changes", vault="Example", cursor=baseline)["changes"])
        worker.tick()
        self.send.assert_not_called()
        note.write_text("---\nactive: ready\n---\nunrelated edit\n")
        wait(lambda: received(1))
        message = self.send.call_args.args[1]
        self.assertEqual(message["name"], PROPERTY)
        self.assertNotIn("ready", json.dumps(message))
        data = message["data"]
        self.assertEqual((data["kind"], data["previous_type"], data["current_type"]),
                         ("updated", "boolean", "string"))
        first = notes.read("list_changes", vault="Example", cursor=baseline, limit=1, property_filter=selection)
        self.assertEqual(first["changes"], [])
        self.assertTrue(first["has_more"])
        second = notes.read("list_changes", vault="Example", cursor=first["next_cursor"], property_filter=selection)
        self.assertEqual(second["changes"][0]["revision"], data["revision"])
        self.assertFalse(notes.read("list_changes", vault="Example", cursor=baseline,
                                    property_filter={**selection, "from": "false"})["changes"])
        self.rpc("unsubscribe", name=PROPERTY, path="**/Renam?d*.md", **selection)
        self.send.reset_mock()
        self.rpc(name=TASK, path=note.name, heading_path=["Tasks", "Home"], depth=1)
        body = "# Tasks\n## Home\n- [ ] Parent\n\t- [ ] Child\n## Other\n- [ ] Parent\n\t- [ ] Unrelated\n"
        note.write_text(body)
        wait(lambda: received(1))
        note.write_text(body.replace("[ ] Child", "[x] Child"))
        wait(lambda: received(2))
        messages = [call.args[1] for call in self.send.call_args_list]
        self.assertEqual([m["name"] for m in messages], [TASK, TASK])
        self.assertEqual([m["data"]["kind"] for m in messages], ["added", "completed"])
        row = messages[-1]["data"]
        self.assertEqual((row["line"], row["parent_line"], row["heading_line"]), (4, 3, 2))
        self.assertEqual((row["previous_marker"], row["marker"]), (" ", "x"))
        self.assertNotIn("Child", json.dumps(messages))


if __name__ == "__main__":
    if "--docker" in sys.argv:
        sys.argv.remove("--docker")
    unittest.main()
