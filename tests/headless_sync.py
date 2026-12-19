"""Opt-in, mutating Obsidian Sync test. Only for a fresh disposable remote vault."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time

from smoke import LocalMcp


ROOT = Path(__file__).resolve().parents[1]
COMPOSE = ["docker", "compose", "-f", "compose.sync-test.yaml", "-p", "obsidian-mcp-proof"]


def compose(*args):
    return subprocess.check_output([*COMPOSE, *args], cwd=ROOT, timeout=80, text=True,
                                   stderr=subprocess.DEVNULL).strip()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def operation(name, action):
    client = "headless" if action in {"pull", "sentinel"} else "author"
    compose("run", "--rm", "--no-deps", "-T", "--entrypoint", "node", client,
            "/opt/proof.mjs", name, action)


def verify_clients(name):
    ids = set()
    for client, path, mode in [("author", "/author", "bidirectional"),
                               ("headless", "/replica", "pull-only")]:
        raw = compose("run", "--rm", "--no-deps", "-T", client, "sync-status", "--json")
        config = json.loads(raw)
        require((config["vaultName"], config["vaultPath"], config["syncMode"]) ==
                (name, path, mode), "Unexpected test vault or direction")
        ids.add(config["vaultId"])
    require(len(ids) == 1, "Test clients point at different remote vaults")


def run(name, test):
    verify_clients(name)
    address, port = compose("port", "reader", "8765").rsplit(":", 1)
    require(address == "127.0.0.1", "Use the isolated loopback reader")
    call = test.connect_mcp(int(port))
    require(call("list_vaults")["structuredContent"]["vaults"] == ["Proof"],
            "Wrong MCP reader")

    def read(tool, **args):
        return call(tool, vault="Proof", **args)["structuredContent"]

    def check_pull():
        operation(name, "pull")
        report = read("get_sync_status")
        require(report["state"] == "synced" and report["source"] == "headless"
                and report["observed_at"] == report["last_success_at"],
                "Missing successful Headless observation")

    operation(name, "check")
    check_pull()
    require(not read("list_directory")["entries"], "Expected an empty fixture")
    previous = read("get_sync_status")["last_success_at"]
    try:
        compose("run", "--rm", "--no-deps", "-T", "--entrypoint", "node", "disconnected",
                "/opt/proof.mjs", name, "pull")
    except subprocess.CalledProcessError:
        pass
    else:
        raise RuntimeError("A disconnected pull reported success")
    failed = read("get_sync_status")
    require(failed["state"] == "error" and failed["last_success_at"] == previous
            and not failed["index"]["stale"], "Expected failed Sync and a healthy index")
    check_pull()
    print("Disconnected pull failed safely and recovered", flush=True)
    operation(name, "sentinel")
    check_pull()
    operation(name, "check")
    print("Reader-only file did not reach the author", flush=True)

    for action, path, word in [
        ("create", "Proof.md", "hummingbirds"), ("edit", "Proof.md", "strawberries"),
        ("rename", "Moved.md", "strawberries"), ("delete", None, None),
    ]:
        start = time.monotonic()
        operation(name, action)
        published = time.monotonic()
        check_pull()
        pulled = time.monotonic()
        expected = [path] if path else []
        require([item["path"] for item in read("list_directory")["entries"]] == expected,
                f"{action}: unexpected exported files")
        if path:
            require(read("read_file", path=path)["content"] == f"Sync proof: {word}\n",
                    f"{action}: unexpected content")
        while True:
            matches = {term: [hit["path"] for hit in read("search_notes", query=term)["results"]]
                       for term in ("hummingbirds", "strawberries")}
            if all(paths == (expected if term == word else []) for term, paths in matches.items()):
                break
            require(time.monotonic() - pulled < 15, f"{action}: search did not converge")
            time.sleep(0.2)
        indexed = time.monotonic()
        print(f"{action}: publish {published-start:.1f}s, pull {pulled-published:.1f}s, "
              f"index {indexed-pulled:.1f}s", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable-vault", required=True)
    name = parser.parse_args().disposable_vault
    if not re.fullmatch(r"MCP-Proof-[a-f0-9]{8}", name):
        parser.error("Expected a fresh MCP-Proof-xxxxxxxx vault with eight lowercase hex digits")
    case = LocalMcp()
    try:
        run(name, case)
    finally:
        case.doCleanups()
