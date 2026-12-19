"""Deploy two isolated synthetic Headless clients in mcp without any real secrets."""
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import sys
import uuid

import smoke

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import deploy

KUBE = ["kubectl", "--context", "docker-desktop", "-n", "mcp"]


def validate_chart(cli, vaults):
    def render(entries):
        return subprocess.run(
            [cli, "template", "fixture", deploy.CHART, "-f", "-"], text=True,
            input=json.dumps({"vaults": entries}), capture_output=True,
        ).returncode

    first, second = vaults
    assert render(vaults) == 0
    for invalid in [
        [], [dict(first, hostPath="/tmp")], [dict(first, name="../unsafe")],
        [first, dict(second, name=first["name"])],
        [dict(first, password="test")],
    ]:
        assert render(invalid) != 0
    for key in ("secretName", "claimName"):
        duplicate = {**second["headless"], key: first["headless"][key]}
        assert render([first, dict(second, headless=duplicate)]) != 0


def main():
    cli = deploy.helm()
    release = "obsidian-fixture-" + uuid.uuid4().hex[:10]
    helm = [cli, "--kube-context", "docker-desktop", "-n", "mcp"]
    vaults = []
    for name in ("First", "Second"):
        resource = release + "-" + name.lower()
        vaults.append({"name": name, "headless": {"secretName": resource, "claimName": resource}})
    validate_chart(cli, vaults)
    deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    worker = deploy.build("obsidian-headless-fixture", Path(__file__).parent / "headless-fixture")
    with ExitStack() as cleanup:
        for vault in vaults:
            resource = vault["headless"]["claimName"]
            for kind, data in [
                ("Secret", {"stringData": {
                    "email": "test@example.invalid", "password": "test-login", "mfa": "000000",
                    "remoteVaultId": "remote-" + vault["name"],
                    "encryptionPassword": "key-" + vault["name"],
                }}),
                ("PersistentVolumeClaim", {"spec": {
                    "accessModes": ["ReadWriteOnce"],
                    "resources": {"requests": {"storage": "64Mi"}},
                }}),
            ]:
                spec = {"kind": kind, "apiVersion": "v1", "metadata": {"name": resource}, **data}
                subprocess.run([*KUBE, "create", "-f", "-"], input=json.dumps(spec), text=True, check=True)
                cleanup.callback(subprocess.run, [*KUBE, "delete", kind, resource, "--timeout=90s"], check=True)
        values = {"vaults": vaults, "headlessImage": worker, "image": smoke.reader()["image"]}
        subprocess.run([*helm, "install", release, deploy.CHART, "-f", "-", "--wait",
                        "--timeout", "2m", "--rollback-on-failure"],
                       input=json.dumps(values), text=True, check=True)
        cleanup.callback(subprocess.run, [*helm, "uninstall", release, "--wait"], check=True)
        deployment = "deployment/" + release
        pod = json.loads(smoke.kube("get", deployment, "-o", "json"))["spec"]["template"]["spec"]
        mounts = pod["containers"][0]["volumeMounts"]
        assert all(m["readOnly"] for m in mounts)
        assert {m["name"] for m in mounts} == {"config", "vault-0", "vault-1", "status"}
        assert len(pod["initContainers"]) == 2
        forward = cleanup.enter_context(subprocess.Popen(
            [*KUBE, "port-forward", "--address=127.0.0.1", deployment, ":8765"],
            stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port = int(forward.stdout.readline().split()[2].split(":")[1])
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        call = test.connect_mcp(port)
        for vault in vaults:
            name = vault["name"]
            def read(tool, **params):
                return call(tool, vault=name, **params)["structuredContent"]
            assert read("get_sync_status")["state"] == "synced"
            assert read("get_index_status")["eligible_files"] == 1
            assert read("read_file", path="Notes/Example.md")["content"] == "Synthetic " + name
            assert [e["path"] for e in read("list_directory")["entries"]] == ["Notes"]
        print("Two isolated replicas, distinct passwords, read-only exports and status verified.")


if __name__ == "__main__":
    main()
