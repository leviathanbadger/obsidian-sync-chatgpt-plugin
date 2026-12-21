"""Exercise note event discovery, subscription, journaling and signed delivery boundaries."""
import base64
from datetime import datetime, timezone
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
import event_delivery as worker
import event_probe
import event_relay as relay
import event_store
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


class Lifecycle(Fixture):
    def setUp(self):
        super().setUp()
        self.now = self.enterContext(patch.object(time, "time", return_value=10000))
        self.changes = []
        self.reader = self.enterContext(patch.object(notes, "read", side_effect=self.read))

    def read(self, tool, vault=None, cursor=None, **options):
        if tool == "list_vaults":
            return {"vaults": ["Example"]}
        if tool == "list_daily_notes":
            day = options["start_date"]
            self.assertEqual(day, options["end_date"])
            return dict(vault=vault, days=[dict(date=day, path="Journal/" + day + ".md", status="missing")])
        self.assertEqual((tool, vault), ("list_changes", "Example"))
        start = len(self.changes) if cursor is None else int(cursor)
        end = min(start + notes.PAGE, len(self.changes))
        return dict(vault=vault, baseline=cursor is None, changes=self.changes[start:end],
                    has_more=end < len(self.changes), next_cursor=str(end))

    def tick(self, seconds=5):
        self.now.return_value += seconds
        worker.tick()

    def test_catalog_and_disabled_state(self):
        self.assertEqual(self.rpc("list")["events"], [notes.EVENT, notes.TODAY_EVENT])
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

    def test_daily_subscription_is_distinct_and_has_no_fixed_path(self):
        normal = self.rpc()
        daily = self.rpc(name=notes.TODAY)
        self.assertNotEqual(normal["id"], daily["id"])
        self.assertEqual(self.rpc(name=notes.TODAY), daily)
        for args in [dict(folder="Daily"), dict(path="Static.md"), dict(kinds=["renamed"])]:
            self.assertIn("error", events.rpc("events/subscribe", request(name=notes.TODAY, **args)))
        self.rpc("unsubscribe", name=notes.TODAY)
        self.assertEqual([s["id"] for s in self.subscriptions()], [normal["id"]])

    def test_midnight_is_silent_even_with_tomorrows_note_already_present(self):
        midnight = datetime(2026, 7, 2).timestamp()
        self.now.return_value = midnight - 10
        self.rpc(name=notes.TODAY)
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
        self.assertEqual(message["name"], notes.TODAY)
        self.assertEqual(message["data"]["date"], "2026-07-02")
        self.assertEqual(message["data"]["kind"], "modified")

    def test_delayed_page_uses_observation_day_and_missing_path(self):
        self.rpc(name=notes.TODAY)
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
        self.rpc(name=notes.TODAY, kinds=["removed", "created"])
        target = "Journal/2026-01-01.md"
        stamp = event_store.iso(datetime(2026, 1, 1, 12).timestamp())
        self.changes.extend([
            change("renamed", target, previous_path="Other.md", observed_at=stamp, previous_revision="old"),
            change("renamed", "Other.md", previous_path=target, observed_at=stamp, previous_revision="old"),
        ])
        with patch.object(notes, "daily_path", side_effect=notes.ReaderUnavailable):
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
        port, _ = fixture.start_docker_reader(self.root)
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

        self.rpc("unsubscribe")
        self.rpc(name=notes.TODAY)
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
            self.assertEqual(event["name"], notes.TODAY)
            self.assertEqual(event["data"]["date"], day.isoformat())
            self.assertEqual(event["data"]["path"], relative)


if __name__ == "__main__":
    if "--docker" in sys.argv:
        sys.argv.remove("--docker")
    unittest.main()
