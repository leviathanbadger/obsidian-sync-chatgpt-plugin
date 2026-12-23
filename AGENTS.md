# Obsidian MCP contributor guide

This Rust workspace provides a reader, optional edit planner and Redis-backed
[agent comments](README.md#agent-comments) to ChatGPT. Start with
[README.md](README.md) for commands and [the roadmap](docs/roadmap.md) for
planned work. Keep working changes in focused local commits.

## Runtime boundaries

- The [Helm chart](charts/obsidian-mcp) runs a single reader in namespace
  `mcp` on Docker Desktop, with Redis in the reader pod and a separate optional
  writer Deployment. Use `python tools/deploy.py` to upgrade the configured
  releases, or `--only obsidian-mcp` for the reader and writer alone.
  Add `--no-forward` when the Windows service owns the forwards.
  Compose remains available for fallback and the isolated Sync proof.
- Each vault uses either a read-only desktop directory or a pull-only
  [Headless sidecar](docs/helm-headless.md). Each sidecar owns a separate
  private claim and Secret. Keep raw replicas, credentials and plugin code
  outside the reader. Never run Headless on a desktop-managed directory.
- [Daily note layouts](docs/helm-headless.md#daily-note-layout) for replicas
  use projected core plugin settings, with Helm values as a fallback if
  missing. The reader loads the layout once per request. Compare the
  resolved path and contents with `read_file` when testing changes.
- The Windows port-forward exposes `127.0.0.1:8765/mcp` without HTTP auth.
  Keep both ends on loopback. The [Gateway](tools/toolkit_gateway.py) exposes
  reader tools, an explicit Kubernetes allowlist and nine planner tools on
  authenticated loopback port 8766 when writes are enabled. Keep approval
  and publication private to the [author](docs/headless-writer.md). The
  signed verification API on 9092 is internal. A tool annotation alone
  cannot prevent writes. Keep [limited writes](docs/limited-writes.md)
  to vault files separate from this reader.
  Only the four comment mutations may write agent annotations.
  Use synthetic, isolated Redis fixtures to test them.
- Keep private names, paths, note contents, tokens, kubeconfigs and actual
  IDs out of tracked files, logs, test fixtures and chat. Use synthetic notes
  and example configuration. The operator handles interactive authentication.

## Verification

Run [workspace checks](README.md#rust-workspace) for Rust changes. Use
`python -B tests/helm_sidecars.py` for synthetic replica tests and
`python -B tests/smoke.py` and `python -B tests/toolkit_gateway.py` for a
deployed reader. The [live Sync proof](docs/headless-proof.md) writes to a
disposable remote and requires explicit authorization. Never edit real notes
for tests.

Local checks do not prove a chat on chatgpt.com can use the tunnel. The
[standalone echo probe](README.md#secure-mcp-tunnel-probe) runs independently
of vaults, Kubernetes and the Gateway. Keep it isolated. For an end-to-end
test, match a new web chat's echo receipt ID to the local receipt log.
See the [Toolkit instructions](README.md#secure-mcp-tunnel-with-docker-mcp-toolkit)
for restarting the client and refreshing tool discovery.
