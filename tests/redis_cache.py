"""Exercise the Rust cache with synthetic data in an isolated local Redis."""
import os
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import deploy


def docker(*args):
    return subprocess.check_output([*deploy.DOCKER, *args], text=True, timeout=90).strip()


def main():
    # Use a temporary loopback port so native Windows cargo tests can run.
    # The Helm deployment uses a Unix socket and disables TCP altogether.
    values = (deploy.CHART / "values.yaml").read_text(encoding="utf-8")
    image = next(line.split()[1] for line in values.splitlines() if line.startswith("  image: redis:"))
    container = docker("run", "--rm", "-d", "--read-only", "--tmpfs", "/data:uid=999",
                       "--user", "999:1000", "--cap-drop=ALL", "-p", "127.0.0.1::6379",
                       image, "redis-server", "--save", "", "--appendonly", "yes",
                       "--appendfsync", "always", "--maxmemory-policy", "noeviction")
    try:
        port = docker("port", container, "6379/tcp").rsplit(":", 1)[1]
        deadline = time.monotonic() + 10
        while True:
            try:
                if docker("exec", container, "redis-cli", "ping") == "PONG":
                    break
            except subprocess.CalledProcessError:
                pass
            if time.monotonic() > deadline:
                raise TimeoutError("Temporary Redis failed to start")
            time.sleep(0.2)

        def run_test(name, package="obsidian-cache"):
            subprocess.run(["cargo", "test", "--locked", "-p", package, name, "--", "--ignored"],
                           env={**os.environ, "TEST_REDIS_PORT": port}, cwd=deploy.ROOT, check=True)

        run_test("redis_reservations_and_results")
        run_test("redis_remembers_image_rejections", "obsidian-images")
        keys = docker("exec", container, "redis-cli", "--scan", "--pattern", "obsidian:result:v1:*")
        rejection, = [key for key in keys.splitlines()
                      if docker("exec", container, "redis-cli", "GET", key) == "ready:http_400"]
        assert 86300 <= int(docker("exec", container, "redis-cli", "TTL", rejection)) <= 86400
        response = docker("exec", container, "redis-cli", "CONFIG", "SET", "maxmemory", "1")
        assert response == "OK"
        run_test("redis_full_cache")
    finally:
        docker("stop", container)


if __name__ == "__main__":
    main()
