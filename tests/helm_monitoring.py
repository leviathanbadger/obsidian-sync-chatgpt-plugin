"""Verify independent scraping, config rollouts and PVC reuse with isolated fixtures."""
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import tempfile
import uuid
from urllib.request import urlopen

from helm_sidecars import KUBE, deploy, smoke
import prometheus

CHART = deploy.ROOT / "charts/monitoring"


def validate(cli):
    def render(settings, valid=True, dashboard=None):
        result = subprocess.run([cli, "template", "monitoring", CHART, "-f", "-"],
                                input=json.dumps({"prometheus": settings, "dashboard": dashboard or {}}),
                                text=True, capture_output=True)
        assert (result.returncode == 0) == valid, result.stderr
        return result.stdout

    subprocess.run([cli, "lint", "--strict", CHART], check=True)
    default = render({})
    assert "kind: Service" not in default and "127.0.0.1:9090" in default
    assert "obsidian-mcp-metrics:9091" in default and "media-service:8080" in default
    assert "helm.sh/resource-policy: keep" in default
    assert "monitoring-dashboard:local" in default and "127.0.0.1:8080/healthz" in default
    assert "name: dashboard" not in render({}, dashboard={"enabled": False})
    render({}, False, {"image": ""})
    external = render({"existingClaim": "previous-data", "jobs": {
        "obsidian-mcp": {"enabled": False}, "media-service": {"enabled": False},
        "other": {"targets": ["other.monitoring.svc:8443"], "scheme": "https", "path": "/stats"}}})
    assert "kind: PersistentVolumeClaim" not in external and 'claimName: "previous-data"' in external
    assert "obsidian-mcp" not in external and "media-service" not in external
    assert "metrics_path: /stats" in external and "scheme: https" in external
    for invalid in [{"scrapeIntervalSeconds": 1}, {"jobs": {"other": {"targets": []}}},
                    {"jobs": {"demo": {"targets": ["http://example.org:80"]}}},
                    {"jobs": {"demo": {"targets": ["bad:65536"]}}}, {"existingClaim": "../data"}]:
        render(invalid, False)


def main():
    cli = deploy.helm()
    validate(cli)
    helm = [cli, "--kube-context", "docker-desktop", "-n", "mcp"]
    release = "metrics-test-" + uuid.uuid4().hex[:10]
    reader, media = release + "-reader", release + "-media"
    collector = release + "-prometheus"
    reader_image = deploy.build("monitoring-reader-fixture", deploy.ROOT)
    media_image = deploy.build("monitoring-media-fixture", deploy.ROOT, "--target", "media")
    dashboard = deploy.build("monitoring-dashboard-fixture", deploy.ROOT / "apps/dashboard")

    def apply(name, chart, values):
        if chart == CHART:
            values["dashboard"] = {"image": dashboard}
        subprocess.run([*helm, "upgrade", "--install", name, chart, "-f", "-", "--wait", "--timeout=120s"],
                       input=json.dumps(values), text=True, check=True)

    def uninstall(name):
        subprocess.run([*helm, "uninstall", name, "--ignore-not-found", "--wait"], check=True)

    with ExitStack() as cleanup:
        folder = Path(cleanup.enter_context(tempfile.TemporaryDirectory(dir=deploy.ROOT / "target")))
        (folder / ".obsidian").mkdir()
        (folder / "Example.md").write_text("Synthetic note", encoding="utf-8")
        mount = "/run/desktop/mnt/host/" + folder.drive[0].lower() + folder.as_posix()[2:]
        for claim in [collector, media + "-data", reader + "-redis"]:
            cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", claim,
                                               "--ignore-not-found", "--timeout=90s"], check=True)
        for name in [media, reader, release]:
            cleanup.callback(uninstall, name)
        apply(reader, deploy.CHART, {"image": reader_image, "metrics": {"enabled": True},
                                    "redis": {"storage": "128Mi"},
                                    "vaults": [{"name": "Fixture", "hostPath": mount}]})
        apply(media, deploy.ROOT / "charts/media-service",
              {"image": media_image, "profiles": {"fixture": {}}, "storage": "128Mi"})
        jobs = {"obsidian-mcp": {"targets": [reader + "-metrics:9091"]},
                "media-service": {"targets": [media + ":8080"]}}
        settings = {"jobs": jobs, "storage": "256Mi", "retentionSize": "64MB",
                    "scrapeIntervalSeconds": 2, "scrapeTimeoutSeconds": 1}
        apply(release, CHART, {"prometheus": settings})
        with ExitStack() as ports:
            port = prometheus.forward_port(ports, collector, 9090)
            prometheus.check_media(port)
            test = smoke.LocalMcp()
            ports.callback(test.doCleanups)
            call = test.connect_mcp(prometheus.forward_port(ports, reader, 8765))
            prometheus.check(port, call, True)
            ui = prometheus.forward_port(ports, collector, 8080)
            with urlopen(f"http://127.0.0.1:{ui}/api/overview/1h", timeout=20) as response:
                report = json.load(response)
            assert not report["failed"] and len(report["data"]["targets"]) == 2
            assert report["data"]["pages"][0]["points"][-1][1] == 1
            stamp = prometheus.sample(port, 'timestamp(up{job="obsidian-mcp"})')

        # Change targets without manually restarting Prometheus.
        jobs["self"] = {"targets": ["127.0.0.1:9090"]}
        jobs["obsidian-mcp"]["enabled"] = False
        apply(release, CHART, {"prometheus": settings})
        with ExitStack() as ports:
            port = prometheus.forward_port(ports, collector, 9090)
            prometheus.wait(lambda: prometheus.query(port, 'up{job="self"}'))
            assert prometheus.sample(port, 'up{job="self"}') == 1
        uninstall(release)
        assert smoke.kube("get", "pvc", collector, "-o", "name").strip()
        settings["existingClaim"] = collector
        apply(release, CHART, {"prometheus": settings})
        port = prometheus.forward_port(cleanup, collector, 9090)
        assert prometheus.sample(port, f'up{{job="obsidian-mcp"}} @ {stamp}') == 1
        print("Scrape job change rolled out and historical samples survived reinstall.")


if __name__ == "__main__":
    main()
