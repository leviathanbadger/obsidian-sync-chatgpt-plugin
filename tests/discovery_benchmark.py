"""Measure discovery refresh or warm MCP calls on disposable synthetic vaults."""
import argparse
from pathlib import Path
import random
import statistics
import string
import tempfile
import time

from smoke import LocalMcp, docker, reader


def query_fixture(vault):
    rng = random.Random(741)
    for i in range(700):
        words = " ".join("".join(rng.choices(string.ascii_lowercase, k=9)) for _ in range(24))
        (vault / f"{i}.md").write_text(
            f"---\naliases: [Report {i}, Budget]\ntags: [work, project-{i % 50}]\n---\n"
            f"# Title {i}\nThe shared bicycle\n{words}\n![[Demo.png]] [[0#Title 0]]",
            encoding="utf-8",
        )
    (vault / "Demo.png").write_bytes(b"\x89PNG\r\n\x1a\nfixture")
    return 700


def measure_queries(call):
    cases = [
        ("list_vaults", {}),
        ("list_recent_notes", {"limit": 5}),
        ("find_notes", {"query": "Report", "limit": 5}),
        ("list_tags", {"limit": 5}),
        ("search_notes", {"query": "bicycle", "limit": 5}),
        ("search_notes", {"query": "bicylces", "limit": 5}),
        ("read_image", {"path": "1.md", "image_index": 0}),
    ]
    for tool, args in cases:
        scope = {} if tool == "list_vaults" else {"vault": "Example"}
        timings = []
        for _ in range(15):
            start = time.perf_counter()
            result = call(tool, **scope, **args)
            timings.append(1000 * (time.perf_counter() - start))
            assert not result.get("isError"), tool
            if tool == "search_notes":
                assert len(result["structuredContent"]["results"]) == 5
            if tool == "read_image":
                assert result["content"][0]["type"] == "image"
        label = f"{tool} {args.get('query', '')}".strip()
        print(f"{label} median {statistics.median(timings[2:]):.3f} ms")


def refresh_fixture(vault):
    sections = "".join(
        f"## Section {n}\nA paragraph ^p{n}\n![[a.png]] ![figure](b.png)\n"
        for n in range(6)
    )
    for i in range(500):
        (vault / f"{i}.md").write_text(
            f"---\naliases: [Document {i}, Report]\n---\n# Title {i}\n{sections}", encoding="utf-8")
    return 500


def measure(image, queries=False):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        vault = root / "vaults" / "Example"
        (vault / ".obsidian").mkdir(parents=True)
        config = root / "config.yaml"
        config.write_text("vaults: [Example]\n")
        count = query_fixture(vault) if queries else refresh_fixture(vault)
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
            assert status["eligible_files"] == count and not status["stale"]
            startup = time.monotonic() - start
            if queries:
                measure_queries(call)
            rss = next(line for line in docker("exec", container, "cat", "/proc/1/status").splitlines()
                       if line.startswith("VmRSS:"))
            if queries:
                print(rss)
                return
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
    parser.add_argument("--queries", action="store_true", help="Measure warm requests on a 700-note vault")
    args = parser.parse_args()
    measure(args.image or reader()["image"], args.queries)
