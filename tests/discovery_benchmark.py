"""Compare startup, resident memory and refresh on the same disposable fixture."""
import argparse
from pathlib import Path
import tempfile
import time

from smoke import LocalMcp, docker, reader


def measure(image):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        vault = root / "vaults" / "Example"
        (vault / ".obsidian").mkdir(parents=True)
        config = root / "config.yaml"
        config.write_text("vaults: [Example]\n")
        sections = "".join(
            f"## Section {n}\nA paragraph ^p{n}\n![[a.png]] ![figure](b.png)\n"
            for n in range(6)
        )
        for i in range(500):
            (vault / f"{i}.md").write_text(
                f"---\naliases: [Document {i}, Report]\n---\n# Title {i}\n{sections}", encoding="utf-8")
        test = LocalMcp()
        start = time.monotonic()
        container = docker(
            "run", "--rm", "-d", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
            "-p", "127.0.0.1::8765", "-e", "MCP_BIND_IP=0.0.0.0",
            "--mount", f"type=bind,source={config},target=/etc/obsidian-mcp/config.yaml,readonly",
            "--mount", f"type=bind,source={root / 'vaults'},target=/vaults,readonly", image,
        )
        try:
            port = int(docker("port", container, "8765/tcp").rsplit(":", 1)[1])
            call = test.connect_mcp(port)
            status = call("get_index_status", vault="Example")["structuredContent"]
            assert status["eligible_files"] == 500 and not status["stale"]
            startup = time.monotonic() - start
            rss = next(line for line in docker("exec", container, "cat", "/proc/1/status").splitlines()
                       if line.startswith("VmRSS:"))
            start = time.monotonic()
            with (vault / "0.md").open("a") as f:
                f.write("\nrefreshmarker\n")
            while not call("search_notes", query="refreshmarker")["structuredContent"]["results"]:
                assert time.monotonic() - start < 15
                time.sleep(0.1)
            print(f"Startup {startup:.2f}s, {rss}, refresh {time.monotonic()-start:.2f}s")
        finally:
            test.doCleanups()
            docker("stop", "-t", "1", container)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", help="Reader image (defaults to the deployed tag)")
    measure(parser.parse_args().image or reader()["image"])
