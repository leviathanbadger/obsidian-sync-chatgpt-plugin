# Isolated Headless Sync proof

Two official [Obsidian Headless](https://obsidian.md/help/sync/headless)
clients ran against one empty disposable remote vault on Docker Desktop.
The author uploaded a synthetic Markdown file. A separate pull-only client
downloaded it and exported only the known fixture bytes. A third container
served the export through the regular Rust MCP server on a random loopback
port. No personal vault, Docker socket, client state or tunnel was mounted
into that reader.

## Results

The following times are from one run of [the integration test](../tests/headless_sync.py)
with `obsidian-headless@0.0.14`. Each operation starts a one-shot client.
Publish and pull include Docker startup and the remote transfer. Index time
starts after the pull returns and ends when search reflects both terms
correctly. A rounded zero means the first check already matched.

| Change | Publish | Pull and export | Search convergence |
| --- | ---: | ---: | ---: |
| Create `Proof.md` | 1.1 s | 1.1 s | 1.4 s |
| Replace its contents | 8.2 s | 1.0 s | 1.4 s |
| Rename to `Moved.md` | 1.2 s | 1.1 s | 0.0 s |
| Delete the fixture | 1.0 s | 1.1 s | 0.0 s |

- The reader-only sentinel never appeared on the author after a pull and
  a subsequent author sync. The reader did not publish local changes.
- Running a pull without a network produced `error`, preserved the previous
  success time and left local search healthy. The next connected pull succeeded.
- After two minutes without another pull, the reader returned `stale` for
  Sync while the independent search index remained healthy.
- This CLI version's `sync-status --json` returned configuration, including
  direction and vault identity. The [worker](../tools/headless/proof.mjs)
  requires successful exit and the explicit completion message from `ob sync`
  before publishing a successful observation.
- In the tested version a second setup of the same remote vault in one client
  profile replaced its local path. Use independent state volumes and sign in
  separately. Never reuse desktop vault folders or copy login state.

The result covers a synthetic remote vault with managed encryption and two
isolated profiles. It does not establish production readiness, encrypted
passphrase handling, plugin behavior, continuous operation or vendor support
for a same-host desktop/Headless deployment. See [deployment choices](obsidian-sync.md).

## Status contract

Mount an optional status directory **read-only** at `/sync-status`. A trusted
worker writes `<configured vault name>.json` via atomic replacement. For
`Proof`, the worker writes the following document to `Proof.json`.

```json
{
  "version": 1,
  "vault": "Proof",
  "source": "headless",
  "state": "synced",
  "observed_at": "2026-01-15T18:42:00Z",
  "last_success_at": "2026-01-15T18:42:00Z"
}
```

Use actual observation times. The example above will expire. Accepted sources
are `desktop` and `headless`. A worker can report `synced`, `syncing`, `paused`,
`offline`, `error` or `unknown`. Use `null` for an unavailable last success.
The reader returns normalized, validated fields, a `ready` decision and an
independent `index` object with the last complete scan time, generation and stale flag.
The optional Compose observer above is diagnostic only. For
[Helm Headless vaults](helm-headless.md#health-checks) the worker also sends
`export_revision`, a lowercase SHA-256 digest of the export, or `null` while
unconfirmed. The reader compares this value internally and omits it from MCP.
The tool accepts only the configured vault name. No request can launch a client.

A missing mount or missing report returns `unconfigured`. Malformed, oversized
(over 4 KiB), mismatched, unrecognized or future-dated reports return `unknown`.
Symlinks are rejected. Reports expire to `stale` at 120 seconds. No raw client
messages, vault IDs or account information belong in snapshots. Treat them
as assertions by the local writer, never as proof that a particular note is
already indexed. Use `get_note_info` to compare revisions.

## Repeat the opt-in test

This procedure consumes a remote vault slot and writes **only synthetic data**
to that vault. Use a new disposable vault on an existing subscription. Keep
the user vaults and the normal Compose project out of this test. Follow
[Obsidian's device warning](obsidian-sync.md#docker-desktop-on-the-same-pc).
Use a dedicated test host when in doubt. The test creates, edits, renames and
deletes a fixture in the remote vault. Sync version history may retain it.

From PowerShell at the repository root, start with fresh proof volumes. If
reusing the dedicated test project, inspect existing state before provisioning.
The separate [Compose file](../compose.sync-test.yaml) declares its own project
name. Use it explicitly for every command. Never paste credentials into shell
arguments, configuration files or chat.

```powershell
$proof = @('compose', '-f', 'compose.sync-test.yaml', '-p', 'obsidian-mcp-proof')
docker @proof build headless reader
docker @proof run --rm headless login
docker @proof run --rm author login
$name = 'MCP-Proof-' + [guid]::NewGuid().ToString('N').Substring(0,8)
docker @proof run --rm headless sync-create-remote --name $name --encryption standard
```

Stop on any error. Check that the vault is new and empty. Pin the replica to
pull-only **before** any download. Only the author uses bidirectional Sync.
The test validates the two client mappings, modes, shared remote ID and name
pattern. The author accepts only fixed filenames and fixture transitions.

```powershell
docker @proof run --rm headless sync-setup --vault $name --path /replica --device-name mcp-proof-reader
docker @proof run --rm headless sync-config --mode pull-only
docker @proof run --rm author sync-setup --vault $name --path /author --device-name mcp-proof-author
docker @proof run --rm --entrypoint node headless /opt/proof.mjs $name pull
docker @proof up -d reader
python -B tests/headless_sync.py --disposable-vault $name
```

The isolated HTTP port is shown by `docker @proof port reader 8765`. The
`Proof` alias and test notes are exclusive to that reader. After interruption,
inspect the test state before retrying. A partially completed run deliberately
fails the empty-fixture check.

### Retire the proof

Run the following only for a completed disposable project. Unlinking removes
local associations. The final command discards all six **local test volumes**,
including the client sessions. No desktop paths are mounted. Remote vault
deletion is separate and requires an explicit decision in Obsidian.

```powershell
docker @proof run --rm headless sync-unlink --path /replica
docker @proof run --rm author sync-unlink --path /author
docker @proof run --rm headless logout
docker @proof run --rm author logout
docker @proof --profile proof down --volumes
```
