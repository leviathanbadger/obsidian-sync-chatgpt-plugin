"""Offline deployment tests with synthetic credentials and a simulated kubectl."""
import base64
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
import deploy


def document(name, **fields):
    return {"apiVersion": "v1", "kind": "Secret", "stringData": fields,
            "metadata": {"name": name, "namespace": "mcp"}}


PROVIDER = {"name": "gemini", "secret": {"secretName": "custom", "items": [{"key": "apiKey"}]}}
HEADLESS = {"name": "credentials-0", "secret": {"secretName": "replica"}}


class DeployTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "secrets.yaml"
        self.enterContext(patch.object(deploy, "MEDIA_VALUES", Path(folder.name) / "media.yaml"))
        self.enterContext(patch.object(deploy, "MONITORING_VALUES", Path(folder.name) / "monitoring.yaml"))
        secrets = patch.object(deploy, "SECRETS", self.path)
        secrets.start()
        self.addCleanup(secrets.stop)
        self.calls = []
        self.external = b""
        self.output = StringIO()
        self.docs = [document("custom", apiKey="first"), document("unused", apiKey="second")]
        self.path.write_bytes(b"synthetic")

    def run_command(self, command, *, input, capture_output):
        self.assertEqual(command[:len(deploy.KUBE)], deploy.KUBE)
        self.assertTrue(capture_output)
        args = command[len(deploy.KUBE):]
        self.calls.append((args, input))
        if "--dry-run=client" in args:
            self.assertEqual(input, b"synthetic")
            output = b"\n".join(json.dumps(d).encode() for d in self.docs)
        elif args[:2] == ["get", "deployment"]:
            output = json.dumps([PROVIDER]).encode()
        elif args[:2] == ["get", "secret"]:
            output = self.external
        else:
            output = b""
        return subprocess.CompletedProcess(command, 0, output)

    def sync(self, *volumes):
        with patch.object(subprocess, "run", self.run_command), redirect_stdout(self.output):
            deploy.sync_secrets(volumes)

    def test_creates_namespace_and_syncs_all_documents_including_rotations(self):
        self.docs.append(document("replica", remoteVaultId="example", authToken="token",
                                  encryptionPassword=""))
        self.docs[0]["metadata"]["annotations"] = {"ignored": "annotation"}
        for value in ["first", "rotated"]:
            self.calls.clear()
            self.docs[0]["stringData"]["apiKey"] = value
            self.sync(PROVIDER, HEADLESS)
            self.assertEqual(self.calls[-3][0], ["create", "namespace", "mcp"])
            preview, actual = self.calls[-2:]
            self.assertEqual(preview[0], actual[0] + ["--dry-run=server"])
            self.assertEqual(preview[1], actual[1])
            self.assertEqual(actual[0][0], "apply")
            self.assertIn("--server-side", actual[0])
            self.assertNotIn(value, str(actual[0]) + self.output.getvalue())
            items = json.loads(actual[1])["items"]
            self.assertEqual([i["metadata"]["name"] for i in items], ["custom", "unused", "replica"])
            self.assertNotIn("annotations", items[0]["metadata"])
            self.assertEqual(base64.b64decode(items[0]["data"]["apiKey"]), value.encode())
            self.assertEqual(items[2]["data"]["encryptionPassword"], "")

    def test_missing_file_supports_external_secrets_and_checks_mounted_keys(self):
        self.path.unlink()
        self.sync()
        self.assertFalse(self.calls)
        for self.external in [b"", b"wrongKey"]:
            with self.assertRaisesRegex(SystemExit, "gemini"):
                self.sync(PROVIDER)
        self.external = b"apiKey"
        self.sync(PROVIDER)
        self.assertTrue(all(args[:2] == ["get", "secret"] for args, _ in self.calls))

    def test_secrets_only_never_builds_or_restarts_the_release_or_forward(self):
        with (patch.object(sys, "argv", ["deploy.py", "--secrets-only"]),
              patch.object(deploy, "helm") as helm,
              patch.object(subprocess, "run", self.run_command), redirect_stdout(self.output)):
            deploy.main()
            helm.assert_not_called()
            self.assertEqual(self.calls[-1][0][0], "apply")
            self.path.unlink()
            with self.assertRaises(SystemExit):
                deploy.main()

    def test_author_requires_token_before_upgrade_and_rotation(self):
        volume = {"name": "author-0", "persistentVolumeClaim": {"claimName": "example"}}
        self.docs = [document("replica", remoteVaultId="example", email="example", password="secret")]
        self.sync(HEADLESS)
        self.calls.clear()
        with self.assertRaisesRegex(SystemExit, "credentials-0"):
            self.sync(HEADLESS, volume)
        self.assertFalse(any(cmd[0] == "apply" for cmd, _ in self.calls))
        self.docs = [document("replica", remoteVaultId="example", authToken="rotated")]
        self.sync(HEADLESS, volume)
        self.path.unlink()
        self.external = b"remoteVaultId"
        with self.assertRaisesRegex(SystemExit, "credentials-0"):
            self.sync(HEADLESS, volume)

    def test_invalid_document_stops_before_any_write(self):
        for bad in [document("unused", apiKey="REPLACE_ME"), document("unused", apiKey=""),
                    document("custom", apiKey="duplicate"), dict(self.docs[1], kind="ConfigMap"),
                    dict(self.docs[1], type="kubernetes.io/service-account-token"),
                    dict(self.docs[1], metadata={"name": "other", "namespace": "default"}),
                    dict(self.docs[1], data={"invalid": "!"})]:
            self.docs[-1] = bad
            with self.assertRaises(SystemExit):
                self.sync(PROVIDER)
        self.docs[-1] = document("replica", remoteVaultId="example")
        with self.assertRaisesRegex(SystemExit, "credentials-0"):
            self.sync(PROVIDER, HEADLESS)
        self.assertTrue(all("--dry-run=client" in args for args, _ in self.calls))

    def test_rejected_preview_stops_deploy_and_suppresses_provider_details(self):
        def reject(command, **kwargs):
            if "--dry-run=server" in command:
                return subprocess.CompletedProcess(command, 1, b"", b"private details")
            return self.run_command(command, **kwargs)

        with (patch.object(subprocess, "run", side_effect=reject),
              self.assertRaises(SystemExit) as stopped):
            deploy.sync_secrets([PROVIDER])
        self.assertNotIn("private details", str(stopped.exception))
        self.assertFalse(any(args[0] == "apply" for args, _ in self.calls))

    def test_storage_reminder_counts_only_displaced_reader_claims(self):
        def volume(label, claim):
            return {"name": label, "persistentVolumeClaim": {"claimName": claim}}

        before = [volume("private-0", "first"), volume("private-1", "second"),
                  volume("author-0", "journal"), volume("redis", "cache")]
        with patch.object(deploy, "kubectl", return_value=json.dumps(before).encode()):
            self.assertEqual(deploy.displaced_readers([volume("private-2", "second"),
                                                       volume("private-1", "first")]), 0)
            self.assertEqual(deploy.displaced_readers([volume("private-0", "new"),
                                                       volume("private-1", "second")]), 1)
            self.assertEqual(deploy.displaced_readers([]), 2)
        with patch.object(deploy, "kubectl", return_value=b""):
            self.assertEqual(deploy.displaced_readers(before), 0)

    def test_legacy_migration_requires_owned_deployment_and_preserves_volume_roles(self):
        def volume(name, claim):
            return {"name": name, "persistentVolumeClaim": {"claimName": claim}}

        previous = [volume("private-0", "reader"), volume("redis-data", "cache")]
        with (patch.object(deploy, "volumes_for", return_value=previous),
              patch.object(deploy, "kubectl", return_value=b"other") as kube):
            for invalid in (previous[:1], [volume("author-0", "reader"), previous[1]]):
                with self.assertRaisesRegex(SystemExit, "Retained"):
                    deploy.stop_legacy(invalid)
            kube.assert_not_called()
            with self.assertRaisesRegex(SystemExit, "outside"):
                deploy.stop_legacy(previous)
            kube.return_value = b"obsidian-mcp"
            self.assertTrue(deploy.stop_legacy(previous))
            self.assertEqual([call.args[0] for call in kube.call_args_list],
                             ["get", "get", "scale", "wait"])

    def test_redis_handoff_stops_only_the_sidecar_owner_and_preserves_the_claim(self):
        volume = {"name": "redis-data", "persistentVolumeClaim": {"claimName": "retained"}}
        with (patch.object(deploy, "volumes_for", side_effect=lambda n: [volume] if n == deploy.READER else []),
              patch.object(deploy, "kubectl", return_value=deploy.OBSIDIAN.encode()) as kube):
            with self.assertRaisesRegex(SystemExit, "Retained"):
                deploy.stop_legacy([dict(volume, persistentVolumeClaim={"claimName": "empty"})])
            kube.assert_not_called()
            self.assertTrue(deploy.stop_legacy([volume]))
            self.assertEqual(kube.call_args_list[1].args[:2], ("scale", "deployment/" + deploy.READER))
            self.assertEqual(kube.call_args.args[0], "wait")
        with (patch.object(deploy, "volumes_for", side_effect=lambda n: [volume] if n == deploy.REDIS else []),
              patch.object(deploy, "kubectl") as kube):
            self.assertFalse(deploy.stop_legacy([volume]))
            kube.assert_not_called()

    def test_only_planner_credential_goes_to_docker_stdin(self):
        with (patch.object(deploy, "kubectl", return_value=b"") as kube,
              patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as docker):
            deploy.configure_access()
            created = json.loads(kube.call_args.kwargs["payload"])["stringData"]
            self.assertNotEqual(created["token"], created["verification"])
            self.assertEqual(docker.call_args.kwargs["input"], created["token"].encode())
            self.assertNotIn(created["token"], str(docker.call_args.args))
            self.assertNotIn(created["verification"], str(docker.call_args))
            data = {k: base64.b64encode(v.encode()).decode() for k, v in created.items()}
            kube.return_value = json.dumps({"data": data}).encode()
            deploy.configure_access()
            self.assertEqual(docker.call_args.kwargs["input"], created["token"].encode())
            data["verification"] = data["token"]
            kube.return_value = json.dumps({"data": data}).encode()
            with self.assertRaisesRegex(SystemExit, "Invalid writer access"):
                deploy.configure_access()
            self.assertEqual(docker.call_count, 2)

    def test_local_overrides_select_releases_in_dependency_order(self):
        self.assertEqual(deploy.selected(None), [deploy.OBSIDIAN])
        deploy.MONITORING_VALUES.touch()
        deploy.MEDIA_VALUES.touch()
        self.assertEqual(deploy.selected(None), [deploy.MEDIA, deploy.OBSIDIAN, deploy.MONITORING])
        for name in deploy.ORDER:
            self.assertEqual(deploy.selected(name), [name])

    def test_media_preserves_export_before_local_overrides(self):
        deploy.MEDIA_VALUES.touch()
        doc = {"kind": "Deployment", "metadata": {"name": deploy.MEDIA},
               "spec": {"template": {"spec": {"volumes": []}}}}
        with (patch.object(deploy, "VALUES", self.path),
              patch.object(deploy, "helm", return_value="helm"),
              patch.object(deploy, "export_media", return_value={"profiles": {"test": {}}}) as export,
              patch.object(subprocess, "run") as run,
              patch.object(subprocess, "check_output", return_value=b"rendered") as render,
              patch.object(deploy, "documents", return_value=[doc])):
            snapshots = {}
            deploy.MEDIA_VALUES.write_bytes(b"\xef\xbb\xbfstorage: 1Gi\n")
            release = deploy.prepare(deploy.MEDIA, snapshots=snapshots)
            deploy.MEDIA_VALUES.write_bytes(b"storage: 2Gi\n")
            self.path.write_bytes(b"changed")
            release.upgrade()
            self.assertEqual(release.files, ["-f", "-"])
            self.assertEqual(release.payload, b'---\n{"profiles": {"test": {}}}\n---\nstorage: 1Gi\n')
            for call in [render.call_args, *run.call_args_list]:
                self.assertEqual(call.kwargs["input"], release.payload)
                self.assertNotIn(deploy.MEDIA_VALUES, call.args[0])
            doc["metadata"]["name"] = deploy.READER
            self.assertEqual(deploy.prepare(deploy.OBSIDIAN, snapshots=snapshots).payload, b"synthetic")
            doc["metadata"]["name"] = deploy.MEDIA
            standalone = deploy.prepare(deploy.MEDIA, standalone=True)
            self.assertEqual(standalone.payload, b"storage: 2Gi\n")
            self.assertEqual(standalone.files, ["-f", "-"])
            export.assert_called_once()

    def test_check_validates_all_mounts_before_any_build_or_write(self):
        def prepared(name, **kwargs):
            mounts = {deploy.MEDIA: [PROVIDER], deploy.OBSIDIAN: [HEADLESS], deploy.MONITORING: []}
            return deploy.Release(name, Path(), [], None, b"", {name: {"volumes": mounts[name]}})
        with (patch.object(deploy, "prepare", side_effect=prepared),
              patch.object(deploy, "kubectl", return_value=b""),
              patch.object(deploy, "sync_secrets") as sync,
              patch.object(deploy, "build") as build,
              patch.object(deploy.Release, "upgrade") as upgrade):
            deploy.deploy_releases(deploy.ORDER, check=True)
            sync.assert_called_once_with([PROVIDER, HEADLESS], check_only=True)
            build.assert_not_called()
            upgrade.assert_not_called()

    def test_secrets_only_checks_live_media_without_reader(self):
        with (patch.object(deploy, "volumes_for", side_effect=lambda n: [PROVIDER] if n==deploy.MEDIA else []),
              patch.object(sys, "argv", ["deploy.py", "--secrets-only"]),
              patch.object(deploy, "sync_secrets") as sync):
            deploy.main()
            sync.assert_called_once_with([PROVIDER], check_only=False)

    def test_reject_shared_storage_and_legacy_collector(self):
        volume = {"name":"data","persistentVolumeClaim":{"claimName":"fixture"}}
        media = deploy.Release(deploy.MEDIA, Path(), [], None, b"", {"one":{"volumes":[volume]}})
        monitor = deploy.Release(deploy.MONITORING, Path(), [], None, b"", {"two":{"volumes":[volume]}})
        with self.assertRaisesRegex(SystemExit, "dedicated"):
            deploy.check_storage([media, monitor])
        with patch.object(deploy, "kubectl", return_value=b"1"), self.assertRaisesRegex(SystemExit, "legacy"):
            deploy.check_storage([monitor])

    def test_one_release_still_checks_unselected_workload_mounts(self):
        volume = {"name": "data", "persistentVolumeClaim": {"claimName": "fixture"}}
        media = deploy.Release(deploy.MEDIA, Path(), [], None, b"", {deploy.MEDIA: {"volumes": [volume]}})
        with patch.object(deploy, "kubectl", return_value=b"media-service data fixture"):
            deploy.check_storage([media])
        for owner in (b"monitoring data fixture", b"obsidian-mcp private-0 fixture", b"<nil> data fixture"):
            with patch.object(deploy, "kubectl", return_value=owner), self.assertRaisesRegex(SystemExit, "mounted"):
                deploy.check_storage([media])

    def test_only_build_the_default_monitoring_dashboard(self):
        for image in (None, "monitoring-dashboard:local", "example/dashboard:v1"):
            containers = [{"name": "prometheus"}]
            if image:
                containers.append({"name": "dashboard", "image": image})
            pod = {"volumes": [], "containers": containers}
            release = deploy.Release(deploy.MONITORING, Path(), [], None, b"",
                                     {"monitoring-prometheus": pod})
            with (patch.object(deploy, "prepare", return_value=release),
                  patch.object(deploy, "check_storage"),
                  patch.object(deploy, "build", return_value="dashboard:abc") as build,
                  patch.object(release, "upgrade") as upgrade):
                deploy.deploy_releases([deploy.MONITORING])
                if image == "monitoring-dashboard:local":
                    build.assert_called_once_with("monitoring-dashboard", deploy.ROOT / "apps/dashboard")
                    upgrade.assert_called_once_with(["--set-string", "dashboard.image=dashboard:abc"])
                else:
                    build.assert_not_called()
                    upgrade.assert_called_once_with([])

    def test_release_order_and_forwarding(self):
        actions = []
        def plan(name, **kwargs):
            pod = "monitoring-prometheus" if name == deploy.MONITORING else name
            return deploy.Release(name, Path(), [], None, b"", {pod: {"volumes": [], "containers": []}})
        with (patch.object(deploy, "prepare", side_effect=plan),
              patch.object(deploy, "kubectl", return_value=b""),
              patch.object(deploy, "build", return_value="image"),
              patch.object(deploy, "sync_secrets", side_effect=lambda *a, **kw: actions.append("sync")),
              patch.object(deploy, "deploy_obsidian", side_effect=lambda release: actions.append(release.name)),
              patch.object(deploy.Release, "upgrade", lambda self, *args: actions.append(self.name)),
              patch.object(subprocess, "run") as run):
            deploy.deploy_releases(deploy.ORDER, no_forward=True)
            self.assertEqual(actions, ["sync", *deploy.ORDER])
            actions.clear()
            deploy.deploy_releases([deploy.MONITORING])
            self.assertEqual(actions, [deploy.MONITORING])
            run.assert_not_called()

    def test_routes_follow_successful_upgrades_only(self):
        pod = {"volumes": [], "containers": [{"name": "author-0"}, {"name": "planner"}],
               "initContainers": [{"name": "prepare-0"}]}
        deployment = {"kind":"Deployment", "metadata":{"name":deploy.READER},"spec": {"template": {"spec": pod}}}
        with (patch.object(deploy, "VALUES", self.path),
              patch.object(deploy, "helm", return_value="helm"),
              patch.object(sys, "argv", ["deploy.py", "--no-forward"]),
              patch.object(subprocess, "run") as run,
              patch.object(subprocess, "check_output", return_value=b"rendered"),
              patch.object(deploy, "documents", return_value=[deployment,dict(deployment,metadata={"name":deploy.WRITER})]),
              patch.object(deploy, "sync_secrets"),
              patch.object(deploy, "displaced_readers", return_value=2),
              redirect_stdout(self.output),
              patch.object(deploy, "build", side_effect=lambda name, *_: name + ":fixture"),
              patch.object(deploy, "stop_legacy", return_value=False),
              patch.object(deploy, "configure_access"),
              patch.object(deploy.planner, "install") as install):
            run.side_effect = [None, subprocess.CalledProcessError(1, "helm"), None, None]
            with self.assertRaises(subprocess.CalledProcessError):
                deploy.main()
            install.assert_not_called()
            self.assertNotIn("Storage cleanup reminder", self.output.getvalue())
            deploy.main()
            self.assertIn("Retained 2 previous", self.output.getvalue())
            install.assert_called_once()
            self.assertEqual(len(install.call_args.args[0]),64)

    def test_failed_sync_prevents_build_and_upgrade(self):
        deployment = {"kind":"Deployment", "metadata":{"name":deploy.READER},"spec": {"template": {"spec": {"volumes": [PROVIDER]}}}}
        with (patch.object(deploy, "VALUES", self.path),
              patch.object(deploy, "helm", return_value="helm"),
              patch.object(sys, "argv", ["deploy.py", "--no-forward"]),
              patch.object(subprocess, "run") as run,
              patch.object(subprocess, "check_output", return_value=b"rendered"),
              patch.object(deploy, "documents", return_value=[deployment]),
              patch.object(deploy, "sync_secrets", side_effect=SystemExit("failed")) as sync,
              patch.object(deploy, "build") as build,
              self.assertRaises(SystemExit)):
            deploy.main()
        sync.assert_called_once_with([PROVIDER], check_only=False)
        build.assert_not_called()
        run.assert_called_once()
        self.assertEqual(run.call_args.args[0][1], "lint")


if __name__ == "__main__":
    unittest.main()
