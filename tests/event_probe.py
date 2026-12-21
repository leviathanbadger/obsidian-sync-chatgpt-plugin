"""Synthetic MCP event lifecycle. Never contacts the Internet or a real vault."""
import base64
import hashlib
import hmac
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import event_probe as probe
import event_relay as relay
import event_webhook as hook
import event_store
import note_events

URL = "https://chatgpt.com/callback/test?key=fixture"
KEY = b"synthetic" * 4
SECRET = "whsec_" + base64.b64encode(KEY).decode()


def subscription(**extra):
    return dict(name=probe.NAME, arguments={}, delivery=dict(mode="webhook", url=URL,
                secret=SECRET)) | extra


class Events(unittest.TestCase):
    def setUp(self):
        folder = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.object(note_events, "DATABASE", Path(folder) / "notes.db"))
        self.enterContext(patch.object(probe, "DATABASE", Path(folder) / "test.db"))
        if os.name != "nt":
            self.enterContext(patch.object(event_store, "protect", lambda data, **kw: data))
        self.now = self.enterContext(patch.object(probe.time, "time", return_value=10000))
        self.post = self.enterContext(patch.object(probe, "post"))
        self.assertFalse(relay.active())
        with probe.state() as state:
            state["until"] = 20000

    def call(self, method, params=None):
        return relay.local({"method": method, "params": params or {}})

    def test_discovery_leaves_other_tools_alone(self):
        resp = {"result": {"capabilities": {"tools": {}}}}
        relay.augment("initialize", resp)
        self.assertEqual(resp["result"]["capabilities"], {"tools": {}, "events": {}})
        tools = {"result": {"tools": [{"name": "fixture"}]}}
        relay.augment("tools/list", tools)
        self.assertEqual(tools["result"]["tools"], [{"name": "fixture"}, probe.READ])
        self.assertIsNone(self.call("tools/call", {"name": "fixture"}))
        self.assertEqual(self.call("events/list")["result"]["events"], [probe.EVENT])
        self.post.assert_not_called()

    def test_single_delivery_and_followup(self):
        params = subscription(ttlMs=60000)
        first = self.call("events/subscribe", params)
        self.assertEqual(first["result"]["refreshBefore"], probe.iso(10060))
        self.assertEqual(first, self.call("events/subscribe", params))
        self.post.assert_called_once()
        self.assertEqual(self.post.call_args.args[1]["type"], "verification")
        if os.name == "nt":
            raw = probe.DATABASE.read_bytes()
            for value in (SECRET, URL):
                self.assertNotIn(value.encode(), raw)
        with probe.state() as state:
            probe.fire(state)
            self.assertTrue(state["accepted"])
            event = self.post.call_args.args[1]
            with self.assertRaises(SystemExit):
                probe.fire(state)
        args = dict(name=probe.TOOL, arguments={"nonce": "wrong"})
        self.assertTrue(self.call("tools/call", args)["result"]["isError"])
        args["arguments"]["nonce"] = event["data"]["nonce"]
        result = self.call("tools/call", args)["result"]
        with probe.state() as state:
            self.assertTrue(state["read"])
            self.assertIn(state["receipt"], result["content"][0]["text"])
        del params["delivery"]["secret"]
        for _ in range(2):
            self.assertEqual(self.call("events/unsubscribe", params)["result"], {})
        with probe.state() as state:
            self.assertNotIn("subscription", state)

    def test_verification_failure_and_expiry(self):
        self.post.side_effect = hook.CallbackError("challenge_failed")
        result = self.call("events/subscribe", subscription())
        self.assertEqual(result["error"]["code"], -32015)
        with probe.state() as state:
            self.assertNotIn("subscription", state)
        self.post.side_effect = None
        self.call("events/subscribe", subscription(ttlMs=2000))
        self.now.return_value += 3
        with probe.state() as state:
            with self.assertRaises(SystemExit):
                probe.fire(state)
        self.now.return_value = 20000
        self.assertFalse(relay.active())
        self.assertIn("error", self.call("events/list"))

    def test_retry_preserves_event_and_stops_on_permanent_rejection(self):
        self.call("events/subscribe", subscription())
        self.post.side_effect = [hook.CallbackError("timeout"), hook.CallbackError("http_410")]
        with probe.state() as state:
            probe.fire(state)
            first = self.post.call_args.args[1]
            with self.assertRaises(SystemExit):
                probe.fire(state)
            self.now.return_value += 30
            probe.fire(state)
            self.assertEqual(self.post.call_args.args[1], first)
            self.assertTrue(state["permanent"])

    def test_invalid_subscriptions_cannot_send_webhooks(self):
        params = subscription()
        for url in ("http://chatgpt.com", "https://chatgpt.com.invalid/", "https://127.0.0.1",
                    "https://user@chatgpt.com", "https://chatgpt.com:8000", URL + "\r\n"):
            params["delivery"]["url"] = url
            self.assertIn("error", self.call("events/subscribe", params))
        for field, value in [("arguments", {"path": "anything"}), ("name", "other"), ("ttlMs", -1)]:
            self.assertIn("error", self.call("events/subscribe", subscription(**{field: value})))
        for secret in ("bad", "whsec_@@@@", "whsec_YQ=="):
            params = subscription()
            params["delivery"]["secret"] = secret
            self.assertIn("error", self.call("events/subscribe", params))
        self.post.assert_not_called()


class Shutdown(unittest.TestCase):
    def test_gateway_exiting_before_client_does_not_crash_python(self):
        script = """
import os, sys, tempfile
if os.name == "nt":
    import ctypes
    ctypes.WinDLL("kernel32").SetErrorMode(0x8003)  # Don't display crash dialogs in tests.
sys.path.insert(0, sys.argv[1])
from event_relay import relay, note_events
with tempfile.TemporaryDirectory() as folder:
    note_events.DATABASE = note_events.Path(folder) / "notes.db"
    sys.exit(relay([sys.executable, "-I", "-c", "import time; time.sleep(0.2)"], os.environ))
"""
        with subprocess.Popen(
            [sys.executable, "-I", "-B", "-c", script, str(Path(probe.__file__).parent)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        ) as process:
            # Keep stdin open until the process has exited.
            try:
                self.assertEqual(process.wait(timeout=8), 0, process.stderr.read()[:300])
            finally:
                if process.poll() is None:
                    process.kill()


class Webhook(unittest.TestCase):
    def test_signed_verification_and_delivery(self):
        sub = dict(url=URL, secret=SECRET, id="fixture")
        with patch.object(hook, "PublicHTTPS") as connection:
            client = connection.return_value
            response = client.getresponse.return_value
            response.status = 200
            response.read.return_value = b'{"challenge":"fixture"}'
            hook.post(sub, {"type": "verification", "challenge": "fixture"})
            with self.assertRaisesRegex(hook.CallbackError, "challenge_failed"):
                hook.post(sub, {"type": "verification", "challenge": "different"})
            hook.post(sub, {"eventId": "fixture", "data": {}})
            method, path, body, headers = client.request.call_args.args
            self.assertEqual((method, path), ("POST", "/callback/test?key=fixture"))
            stamp = headers["webhook-timestamp"]
            sig = hmac.digest(KEY, f"fixture.{stamp}.".encode() + body, hashlib.sha256)
            self.assertEqual(headers["webhook-signature"], "v1," + base64.b64encode(sig).decode())
            self.assertEqual(headers["webhook-id"], json.loads(body)["eventId"])
            self.assertEqual(headers["X-MCP-Subscription-Id"], sub["id"])
            response.status = 302
            with self.assertRaisesRegex(hook.CallbackError, "http_302"):
                hook.post(sub, {"eventId": "fixture"})
            self.assertEqual(client.request.call_count, 4)
            response.status = 200
            sub.update(previous_secret="whsec_" + base64.b64encode(b"a" * 32).decode(),
                       rotation_until=hook.time.time() + 300)
            hook.post(sub, {"eventId": "new", "data": {}})
            self.assertEqual(len(client.request.call_args.args[3]["webhook-signature"].split()), 2)
            response.read.return_value = b'{"challenge":"fixture"}' + b' ' * 4096
            with self.assertRaisesRegex(hook.CallbackError, "challenge_failed"):
                hook.post(sub, {"type": "verification", "challenge": "fixture"})

    def test_block_private_dns_and_pin_public_connection(self):
        context = Mock()
        conn = hook.PublicHTTPS("chatgpt.com", context=context)
        with patch.object(socket, "getaddrinfo") as lookup, patch.object(socket, "socket") as connect:
            for address in ["127.0.0.1", "10.1.1.1", "169.254.169.254", "::1", "::ffff:127.0.0.1"]:
                lookup.return_value = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, 443))]
                with self.assertRaises(hook.CallbackError):
                    conn.connect()
            connect.assert_not_called()
            lookup.return_value = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("1.1.1.1", 443))]
            conn.connect()
            connect.return_value.connect.assert_called_once_with(("1.1.1.1", 443))
            context.wrap_socket.assert_called_once_with(connect.return_value, server_hostname="chatgpt.com")


if __name__ == "__main__":
    unittest.main()
