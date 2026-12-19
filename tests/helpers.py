"""Offline lifecycle and configuration tests. Never touch the live listener or credentials."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import forward
import set_toolkit_secret as toolkit


class ForwardTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.marker = Path(folder.name) / "control"
        self.enter_patch(patch.object(forward, "CONTROL", self.marker))

    def enter_patch(self, mock):
        self.addCleanup(mock.stop)
        return mock.start()

    def test_removed_and_replaced_markers_stop_delayed_children(self):
        with patch.object(subprocess, "Popen") as launch:
            forward.supervise("old")
            self.marker.write_text("new")
            forward.supervise("old")
            launch.assert_not_called()

    def test_start_waits_for_http_and_passes_its_own_generation(self):
        with (patch.object(sys, "argv", ["forward.py", "start"]),
              patch.object(subprocess, "Popen") as launch,
              patch.object(forward, "listening", return_value=False),
              patch.object(forward.time, "sleep"),
              patch.object(forward, "reader_live", side_effect=[False, True]) as probe,
              redirect_stdout(StringIO())):
            launch.return_value.poll.return_value = None
            forward.main()
            self.assertEqual(probe.call_count, 2)
            self.assertEqual(launch.call_args.args[0][-2:], ["--token", self.marker.read_text()])

    def test_failed_start_does_not_stop_a_replacement(self):
        def replace(*args, **kwargs):
            self.marker.write_text("replacement")

        with (patch.object(sys, "argv", ["forward.py", "start"]),
              patch.object(subprocess, "Popen", side_effect=replace),
              patch.object(forward, "listening", return_value=False),
              self.assertRaises(SystemExit)):
            forward.main()
        self.assertEqual(self.marker.read_text(), "replacement")

    def test_misleading_open_port_is_not_an_http_success(self):
        with patch.object(forward.http.client, "HTTPConnection") as connect:
            connection = connect.return_value
            connection.getresponse.side_effect = ConnectionResetError()
            self.assertFalse(forward.reader_live())
            connection.close.assert_called_once()
            connection.getresponse.side_effect = None
            connection.getresponse.return_value.status = 503
            self.assertFalse(forward.reader_live())
            connection.getresponse.return_value.status = 200
            self.assertTrue(forward.reader_live())


class ToolkitTest(unittest.TestCase):
    @staticmethod
    def config(token):
        name = "chatgpt-mcp"
        return json.dumps({
            "current-context": name,
            "clusters": [{"name": "docker-desktop", "cluster": {
                "server": "https://kubernetes.docker.internal:6443",
                "certificate-authority-data": "fixture",
            }}],
            "contexts": [{"name": name, "context": {"cluster": "docker-desktop", "user": name}}],
            "users": [{"name": name, "user": {"token": token}}],
        }).encode()

    def test_rotated_and_empty_tokens_are_never_saved(self):
        identity = b"system:serviceaccount:default:chatgpt-mcp"
        for replies in ([self.config("")], [self.config("old"), identity, self.config("new")]):
            with (patch.object(subprocess, "check_output", side_effect=replies),
                  patch.object(subprocess, "run") as store, self.assertRaises(SystemExit)):
                toolkit.main()
            store.assert_not_called()

    def test_verified_config_is_sent_only_on_stdin(self):
        config = self.config("example-token")
        replies = [config, b"system:serviceaccount:default:chatgpt-mcp", config]
        with (patch.object(subprocess, "check_output", side_effect=replies),
              patch.object(subprocess, "run") as store, redirect_stdout(StringIO()) as output):
            toolkit.main()
        self.assertEqual(json.loads(store.call_args.kwargs["input"]), json.loads(config))
        self.assertNotIn("example-token", str(store.call_args.args))
        self.assertNotIn("example-token", output.getvalue())


if __name__ == "__main__":
    unittest.main(verbosity=2)
