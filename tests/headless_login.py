"""Offline tests using synthetic login material only."""
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import headless_login as helper


def document(name):
    return f"""apiVersion: v1
kind: Secret
metadata:
  name: {name}
  namespace: mcp
stringData:
  email: 'example@example.invalid'
  password: 'private'
  # preserve this comment
  remoteVaultId: 'remote-{name}'
  encryptionPassword: 'vault-{name}'
  mfa: '000000'
"""


class LoginTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "secrets.yaml"
        self.original = (document("first") + "---\n" + document("second")).replace("\n", "\r\n")
        self.path.write_bytes(self.original.encode())

    def test_migrate_and_rotate_only_the_selected_secret(self):
        helper.save(self.path, self.original, "second", "test'account")
        updated = self.path.read_bytes().decode()
        self.assertEqual(updated.split("---\r\n")[0], self.original.split("---\r\n")[0])
        self.assertIn("# preserve this comment\r\n", updated)
        fields = list(helper.yaml_parser().safe_load_all(updated))[1]["stringData"]
        self.assertEqual(fields, {"authToken": "test'account", "remoteVaultId": "remote-second",
                                  "encryptionPassword": "vault-second"})
        helper.save(self.path, updated, "second", "rotated")
        self.assertIn("authToken: 'rotated'", self.path.read_text())
        self.assertNotIn("test''account", self.path.read_text())

    def test_template(self):
        example = (helper.deploy.ROOT / "secrets.example.yaml").read_text()
        self.assertEqual(list(helper.entries(example)), ["obsidian-headless-proof"])

    def test_reject_ambiguous_inputs_without_showing_private_data(self):
        for bad in (document("a") + "---\n" + document("a"), document("a") + "  mfa: 'private'",
                    document("a").replace("mcp", "default"), "invalid: [private"):
            with self.assertRaises(SystemExit) as error:
                helper.entries(bad)
            self.assertNotIn("private", str(error.exception))

    def test_concurrent_edit(self):
        self.path.write_text("changed")
        with self.assertRaises(SystemExit):
            helper.save(self.path, self.original, "first", "replacement")
        self.assertEqual(self.path.read_text(), "changed")
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])

    def test_disposable_session(self):
        for outcome in (None, KeyboardInterrupt(), subprocess.CalledProcessError(1, "login")):
            with (patch.object(helper.deploy, "build", return_value="fixture"),
                  patch.object(subprocess, "check_output", side_effect=["container-id\n", "test-token\n"]) as get,
                  patch.object(subprocess, "run", side_effect=[outcome, None]) as run,
                  redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()) as err):
                if outcome:
                    with self.assertRaises(type(outcome)):
                        helper.login()
                    self.assertEqual(get.call_count, 1)
                else:
                    self.assertEqual(helper.login(), "test-token")
                self.assertEqual(run.call_args_list[0].args[0][-5:], ["exec", "-it", "container-id", "ob", "login"])
                self.assertEqual(run.call_args.args[0][-3:], ["rm", "-f", "container-id"])
                self.assertNotIn("test-token", out.getvalue() + err.getvalue())


if __name__ == "__main__":
    unittest.main(verbosity=2)
