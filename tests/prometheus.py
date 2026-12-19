"""Compare a fresh Prometheus scrape with the deployed reader without logging vault data."""
from contextlib import ExitStack
import json
import subprocess
import time
from urllib.parse import urlencode
from urllib.request import urlopen

import smoke


def query(port, expression):
    url = f"http://127.0.0.1:{port}/api/v1/query?" + urlencode({"query": expression})
    with urlopen(url, timeout=8) as response:
        data = json.load(response)
    assert data["status"] == "success"
    return data["data"]["result"]


def sample(port, expression):
    rows = query(port, expression)
    assert len(rows) == 1, f"Expected one series for {expression}"
    return float(rows[0]["value"][1])


def wait(predicate):
    deadline = time.monotonic() + 70
    while not predicate():
        assert time.monotonic() < deadline, "Timed out waiting for fresh Prometheus samples"
        time.sleep(1)


def check(port, call):
    job = 'job="obsidian-mcp"'
    up = f'up{{{job}}}'
    wait(lambda: query(port, up) and sample(port, up) == 1)
    assert sample(port, f"time() - timestamp({up})") < 30
    calls = 'obsidian_mcp_tool_calls_total'
    success = f'sum({calls}{{{job},tool="list_vaults",result="success",vault="global"}}) or vector(0)'
    errors = f'sum({calls}{{{job},tool="list_directory",result="error",vault="unknown"}}) or vector(0)'
    before = sample(port, success), sample(port, errors)
    vaults = call("list_vaults")["structuredContent"]["vaults"]
    assert call("list_directory", vault="../invalid")["isError"]
    expected = {}
    for n, vault in enumerate(vaults, 1):
        scope = f'{job},vault="{n}"'
        index = call("get_index_status", vault=vault)["structuredContent"]
        status = call("get_sync_status", vault=vault)["structuredContent"]
        images = status["image_analysis"]
        expected[f'indexed_files{{{scope}}}'] = index["eligible_files"]
        expected[f'vault_ready{{{scope}}}'] = int(status["ready"])
        expected[f'index_stale{{{scope}}}'] = int(status["index"]["stale"])
        expected[f'image_analysis_enabled{{{scope}}}'] = int(images["enabled"])
        expected[f'image_references{{{scope}}}'] = images["references"]
        for state in ("completed", "pending", "failed", "skipped"):
            expected[f'image_analysis_embeds{{{scope},state="{state}"}}'] = images[state]
    wait(lambda: sample(port, success) > before[0] and sample(port, errors) > before[1])
    assert sample(port, up) == 1
    assert sample(port, f'obsidian_mcp_tool_duration_seconds_count{{{job},tool="list_vaults"}}') > 0
    print("Fresh scrape captured successful and rejected MCP calls and latency.")
    for expression, value in expected.items():
        measured = sample(port, "obsidian_mcp_" + expression)
        assert measured == value, f"{expression} changed between the reader and the scrape. Retry on a stable index."
    for n in range(1, len(vaults) + 1):
        scope = f'{job},vault="{n}"'
        pages = sample(port, f'obsidian_mcp_indexed_pages{{{scope}}}')
        assert 0 <= pages <= expected[f'indexed_files{{{scope}}}']
        assert sample(port, f'obsidian_mcp_sync_state{{{scope}}}') == 1
        for metric in ("image_cache_hits_total", "image_provider_attempts_total", "image_provider_errors_total"):
            assert sample(port, f'obsidian_mcp_{metric}{{{scope}}}') >= 0
        print(f"Vault {n}: {int(pages)} Markdown pages. Index, Sync and image metrics verified.")
    if any(c["name"] == "redis" for c in smoke.deployment()["containers"]):
        for metric in ("up", "aof_last_write_ok", "memory_used_bytes", "commands_processed_total"):
            assert sample(port, f'obsidian_mcp_redis_{metric}{{{job}}}') > 0
        assert sample(port, f'obsidian_mcp_redis_keys{{{job}}}') >= 0
        print("Redis availability, memory, key count, command count and AOF verified.")


def main():
    with ExitStack() as cleanup:
        forward = cleanup.enter_context(subprocess.Popen([
            "kubectl", "--context", "docker-desktop", "-n", "mcp", "port-forward",
            "--address=127.0.0.1", "deployment/obsidian-prometheus", ":9090",
        ], stdout=subprocess.PIPE, text=True))
        cleanup.callback(forward.terminate)
        port = int(forward.stdout.readline().split()[2].split(":")[1])
        test = smoke.LocalMcp()
        cleanup.callback(test.doCleanups)
        check(port, test.connect_mcp())


if __name__ == "__main__":
    main()
