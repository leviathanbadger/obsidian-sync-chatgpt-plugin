"""Offline lifecycle tests. No Windows account, runtime credential or live tunnel needed."""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import tunnel_service as service


def tool(name):
    return {"name": name, "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}}


class ForwardTest(unittest.TestCase):
    def test_kubectl_stays_hidden_on_start_and_reconnect(self):
        forward = service.forward
        with (
            patch.object(forward.subprocess, "CREATE_NO_WINDOW", 0x08000000, create=True),
            patch.object(forward.subprocess, "Popen") as launch,
            patch.object(forward, "active", side_effect=[True, True, True, True, False]),
            patch.object(forward.time, "sleep"),
        ):
            launch.return_value.__enter__.return_value.poll.return_value = 1
            forward.supervise("test")
        self.assertEqual(launch.call_count, 2)
        for call in launch.call_args_list:
            self.assertEqual(call.args, (forward.COMMAND,))
            self.assertTrue(call.kwargs["creationflags"] & 0x08000000)


class DiscoveryTest(unittest.TestCase):
    def setUp(self):
        folder = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.object(service.planner, "MARKER", Path(folder) / "routes.json"))

    @unittest.skipUnless(sys.platform == "win32", "Requires Windows DPAPI")
    def test_feed_credential_is_encrypted_rotatable_and_removed_with_planner(self):
        planner = service.planner
        for letter in (b"a", b"b"):
            token = letter * 64
            key = planner.feed_key(token)
            planner.install("fixture", key)
            self.assertTrue(planner.feed_enabled())
            self.assertEqual(planner.feed_token(), key.decode())
            self.assertNotIn(token, planner.feed_file().read_bytes())
            self.assertNotIn(key, planner.feed_file().read_bytes())
        planner.install(None)
        self.assertFalse(planner.feed_enabled())
        self.assertFalse(planner.feed_file().exists())

    def test_planner_only_changes_trigger_discovery(self):
        initial = self.schema(tool("read"))
        service.planner.install("image1")
        self.assertEqual(service.forward.commands(), [service.forward.COMMAND, service.forward.WRITER])
        enabled = self.schema(tool("read"))
        self.assertNotEqual(enabled, initial)
        service.planner.install("image2")
        self.assertNotEqual(enabled, self.schema(tool("read")))
        service.planner.install(None)
        self.assertEqual(initial, self.schema(tool("read")))

    def schema(self, *tools, **fields):
        body = json.dumps({"result": {"tools": tools, **fields}})
        with patch.object(service, "request", return_value=body):
            return service.reader_schema()

    def test_only_comment_mutations_may_be_writable(self):
        for name in {"create_comment", "update_comment", "delete_comment", "reattach_comment"}:
            self.assertTrue(self.schema(dict(tool(name), annotations={"readOnlyHint": False})))
            self.assertIsNone(self.schema(tool(name)))
        self.assertIsNone(self.schema(dict(tool("edit_file"), annotations={"readOnlyHint": False})))

    def test_order_independent_but_includes_metadata(self):
        a, b = tool("list"), tool("read")
        before = self.schema(a, b)
        self.assertTrue(before)
        self.assertEqual(before, self.schema(b, dict(reversed(list(a.items())))))
        for field, value in (("inputSchema", {}), ("outputSchema", {}), ("description", "updated")):
            self.assertNotEqual(before, self.schema(dict(a, **{field: value}), b))
        self.assertNotEqual(before, self.schema(a))

    def test_incomplete_or_unsafe_discovery_is_not_a_new_tool_set(self):
        self.assertIsNone(self.schema())
        self.assertIsNone(self.schema(tool("list"), nextCursor="more"))
        self.assertIsNone(self.schema(tool("list"), tool("list")))
        self.assertIsNone(self.schema(dict(tool("write"), annotations={})))
        with patch.object(service, "request", side_effect=TimeoutError):
            self.assertIsNone(service.reader_schema())

    def test_health_file_cannot_redirect_requests(self):
        with tempfile.TemporaryDirectory() as directory:
            health = Path(directory) / "url"
            with patch.object(service, "HEALTH", health), patch.object(service, "request") as request:
                for url in ["http://example.org:443", "http://127.0.0.1@example.org:80", "http://[::1"]:
                    health.write_text(url)
                    self.assertFalse(service.ready())
                request.assert_not_called()
                health.write_text("http://127.0.0.1:1234")
                self.assertTrue(service.ready())
                request.assert_called_once_with(1234, "GET", "/readyz")


class WorkerTest(unittest.TestCase):
    def setUp(self):
        def mock(target, name, **kwargs):
            return self.enterContext(patch.object(target, name, **kwargs))
        mock(service, "bind_process_tree")
        mock(service, "RESTART").exists.return_value = False
        mock(service, "report")
        mock(service.time, "sleep")
        mock(service.forward, "listening", return_value=True)
        self.load = mock(service.tunnel_key, "load_key", return_value="test")
        self.verify = mock(service, "verified_forward", return_value=True)
        self.schema = mock(service, "reader_schema", return_value="first")
        self.ready = mock(service, "ready", return_value=True)
        self.launch = mock(service, "launch", return_value=Mock(poll=lambda: None))

    def test_debounce_and_recover_during_deploy(self):
        sequence = ["first", None, "second", None, "second", "first", "second", "second"]
        self.schema.side_effect = sequence
        self.assertEqual(service.worker(), "tool definitions changed")
        self.assertEqual(self.schema.call_count, len(sequence))
        self.launch.assert_called_once_with("test")

    def test_recheck_listener_after_outage(self):
        self.schema.side_effect = ["first", None, "first"]
        self.verify.side_effect = [True, False]
        self.assertEqual(service.worker(), "unexpected loopback listener")

    def test_cold_start_recovers_forward_then_checks_reader(self):
        self.load.side_effect = ["test", "test", None]
        self.schema.side_effect = [None, "first"]
        with patch.object(service.forward, "listening", return_value=False), \
                patch.object(service.subprocess, "run") as start:
            self.assertEqual(service.worker(), "restarting")
        start.assert_called_once()
        self.assertEqual(start.call_args.args[0][-2:], [service.TOOLS / "forward.py", "start"])
        self.launch.assert_called_once_with("test")

    def test_revocation_stops_client(self):
        self.load.side_effect = ["test", None]
        self.assertEqual(service.worker(), "restarting")

    def test_no_launch_until_saved_key_and_verified_forward(self):
        self.load.side_effect = [None, "test", "test", "rotated"]
        self.verify.side_effect = [False, True]
        self.assertEqual(service.worker(), "restarting")
        self.assertEqual(self.verify.call_count, 2)
        self.launch.assert_called_once_with("test")

    def test_recycle_only_after_sustained_unreadiness(self):
        self.ready.side_effect = [False] * 5 + [True] + [False] * 6
        self.assertEqual(service.worker(), "tunnel unready")
        self.assertEqual(self.ready.call_count, 12)


class CredentialTest(unittest.TestCase):
    def test_no_ambient_override_or_admin_keys(self):
        with patch.dict(os.environ, CONTROL_PLANE_API_KEY="example", OTHER_SECRET="private"):
            env = service.client_environment()
        self.assertNotIn("CONTROL_PLANE_API_KEY", env)
        self.assertNotIn("OTHER_SECRET", env)
        for key in ("", "sk-admin-" + "x" * 20, "sk-" + "x" * 20 + "\n"):
            self.assertFalse(service.tunnel_key.valid(key))


if __name__ == "__main__":
    unittest.main()
