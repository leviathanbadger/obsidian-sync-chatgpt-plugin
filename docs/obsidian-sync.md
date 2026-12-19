# Connecting real Obsidian Sync

**Implemented** — the [isolated Headless proof](headless-proof.md) passed on
Docker Desktop using a disposable remote vault. The reader now supports
`get_sync_status`. Keep desktop Sync as the owner of each Windows vault.
The optional Windows helper below remains a proposal. Neither design requires
implementing the private Sync protocol or running a graphical desktop in Rust.

The service today reads local files. Its watcher sees changes that have already
reached disk. A successful search, a running Obsidian process and a recent file
timestamp each say something different from “this vault has synced.”

## Which files does each client own?

| Situation | Client | What the server can safely report |
| --- | --- | --- |
| Existing desktop vaults | The desktop app owns Sync. Helm mounts each existing directory read-only. | Local index freshness, plus a timestamped desktop status when the helper is installed. |
| Always-on replica | A [Headless sidecar](helm-headless.md) owns a private replica and exports Markdown to a shared volume. | Last successful sync attempt, current client state when available, and local indexing progress. |
| Local vault or no account | No Sync dependency. | Local freshness only. Report Sync as unconfigured. |

The [Headless Sync guide](https://obsidian.md/help/sync/headless) recommends
one Sync method per device. It does not define how containers count. A
[reply on the Obsidian forum](https://forum.obsidian.md/t/headless-sync-sync-core-plugin-can-both-be-used-on-the-same-vault/113758/3)
identifies the same local directory on the same computer as the conflict
case. A separate device follows the published guidance most closely.

### Docker Desktop on the same PC

- Never point Headless at the Windows vault that desktop Sync manages.
  A bind mount gives those same files another path. The current read-only
  MCP mount is fine because the reader does not run Sync.
- For a same-PC experiment, let desktop Sync keep its Windows folder. Give
  Headless a fresh [Docker named volume](https://docs.docker.com/engine/storage/volumes/),
  private client state and a distinct device name. Connect both clients to
  the same remote **test** vault, with Headless in pull-only mode. Let the
  MCP reader see only the isolated replica read-only. Never synchronize the
  two local copies with a separate copying job.
- This avoids two clients managing the same files. It remains an experiment
  because the guide does not explicitly endorse this Docker setup. Run the
  [unattended pilot](#unattended-pilot) checks before considering real data.

Back up the vault before any Sync test.
Both Sync options require an [active subscription and a linked remote
vault](https://obsidian.md/help/sync/setup). Confirm that separately for each
vault. A local folder name does not prove a remote association.

## First experiment

1. Use a backed-up, disposable vault and a second device. Check **Settings →
   General** for the installer version. At planning time the Windows executable
   reported `1.9.14.0` and this shell had no `obsidian` command. The
   [desktop CLI guide](https://obsidian.md/help/cli) recommends installer
   1.12.7 or later and enabling **Command line interface**. An in-app update
   can leave the installer behind. Confirm `obsidian help` before building the
   helper. No installer or account changes were made for this plan.
2. Open the test vault and verify desktop Sync manually. Target the configured
   vault explicitly as the first CLI argument. Never fall back to the active
   vault. Capture the status vocabulary, exit codes and response times for
   the installed version. Keep raw output local.

   ```powershell
   obsidian vault="Example" sync:status
   ```

3. Add a unique, harmless test phrase on the second device. Record the times
   of the remote save, desktop status observation, successful local `read_file`
   and matching `search_notes` hit. Repeat for edit, rename and deletion. Check
   an excluded folder, offline mode and recovery. A successful status with a
   missing file can be a selective Sync setting. Do not silently change it.
4. Test the documented `obsidian vault="Example" sync on` **locally** only
   when a person intends to resume paused Sync. This resumes syncing and may
   upload pending local changes. The CLI documents no force-pull or completion
   barrier. Never cycle `off` and `on` as a refresh trick. Leave a deliberate
   pause intact. The CLI can start a closed app, so a passive helper should
   skip polling when the app or target vault is unavailable.

### Status helper contract

Run an optional host process in the signed-in Windows session. Map configured
vault names to pinned desktop vault IDs locally. Allow only the fixed status
command, invoked as an argument vector with a timeout and no shell. A poll
must never accept an MCP-supplied command, path, plugin ID or executable.
If the target cannot be identified unambiguously, report it unavailable.

Publish only a small, versioned status document per vault by atomic replacement
in a dedicated directory outside the vaults. Mount that directory read-only
into the reader. Bound input size, validate its schema, reject symlinks, expire
stale observations and suppress raw errors, usernames, paths and remote IDs.
The helper needs no inbound network listener. Keep the existing YAML format
working when no helper is configured.

This example shows an offline desktop with a healthy local index. See the
[snapshot contract](headless-proof.md#status-contract) for the separate input format.

```json
{
  "vault": "Example",
  "source": "desktop",
  "state": "offline",
  "observed_at": "2026-01-15T18:42:00Z",
  "last_success_at": null,
  "index": { "last_complete_scan_at": "2026-01-15T18:42:04Z", "generation": 37, "stale": false }
}
```

Normalize only states the client can substantiate. Use `unknown` for unrecognized
output, `stale` for an expired snapshot and `null` when the client provides no
last-success time. Never infer cloud completion from a scan. Index generation
numbers are local to a running server.

For history, the [desktop CLI](https://obsidian.md/help/cli) provides
`sync:history` and `sync:read`. Prototype these separately from the status
snapshot with an authenticated local request channel, explicit vault and path,
version and byte limits. Apply the same visibility checks as current reads.
Historical text can contain deliberately removed data, so require per-vault
opt-in. Keep restore, deleted-file search and arbitrary CLI access out of scope.

## Unattended pilot

The [Helm pilot](helm-headless.md) implements the worker pattern below with
one private claim and Secret per vault. It has passed a simulated two-vault
deployment. The live remote proof used Compose. The remaining checks below
apply before enabling the chart with a real account.

[Obsidian Headless](https://obsidian.md/help/headless) is an official open-beta
client requiring Node.js 22 or later. Pin a tested package and base image for
the experiment. Use one isolated worker per approved vault. Avoid an Electron
container, a shared Windows user profile and third-party Sync protocol clients.

```text
Obsidian Sync
    ↕ authenticated client
Headless worker ── owns private client state and credentials
    ├── writes local replica ───┐
    └── publishes status ──────┤
                               ↓ read-only volumes
                         Rust MCP → local Gateway → outbound tunnel
```

Run the reader and Gateway on the replica host for this topology. The current
[Windows launcher](../tools/toolkit_gateway.py) targets Docker Desktop's Windows
pipe and the Kubernetes server targets the local cluster. Before relocating
anything, test a separate local reader with no tunnel. A Linux deployment
needs its own Gateway configuration. Preserve the existing Kubernetes boundary
and keep the unauthenticated HTTP endpoint private.

Inside the worker, use a fresh empty volume and an interactive setup session.
These are proposed pilot commands from the [Headless Sync
reference](https://obsidian.md/help/sync/headless). Supply credentials and the
encryption password only at the private prompts.

```sh
ob login
ob sync-list-remote
ob sync-setup --vault "Example" --path /replica --device-name mcp-reader
ob sync-config --path /replica --mode pull-only
ob sync-config --path /replica
ob sync --path /replica
ob sync-status --path /replica --json
```

- **Before the first download**, verify the selected vault, pull-only mode,
  [selective Sync settings](https://obsidian.md/help/sync/settings) and excluded
  folders. The default is bidirectional. Fail closed on missing or unexpected
  configuration. Avoid mirroring over an existing folder. Verify JSON support
  against the [pinned client](https://github.com/obsidianmd/obsidian-headless).
- Mount private client state only into the worker. Inspect where the tested
  version stores account and vault credentials. If any are under the replica
  root, export only approved content into a clean volume before sharing it.
  The reader sees decrypted files. Protect the host storage and backups.
- Mount the approved replica at `/vaults/Example` read-only. The current
  [vault loader](../crates/obsidian-vaults/src/vault.rs) requires `.obsidian`.
  Verify its presence before startup. If configuration sync is disabled, use
  a clean settings directory and explicit daily-note layout in the export.
  Keep community plugins, private state and scripts out of the export.
- After the initial sync, choose `ob sync --path /replica --continuous` **or**
  serialized one-shot runs. One-shot runs offer a real on-demand refresh.
  Never overlap clients for a vault. Use backoff, a timeout and a separate
  worker status snapshot. Any future remote refresh request belongs behind
  explicit authorization and rate limits, outside the wildcard reader.
- **Pass criteria:** verify remote edits, deletes and renames, interrupted
  downloads, offline restart, expired login and recovery. In a disposable
  replica, prove a local-only edit never reaches the remote vault. Verify the
  reader cannot change the volume, inspect credentials or report an empty
  first sync as current. On failure stop the worker, preserve the replica for
  diagnosis and return to the prior reader configuration. Never upload a
  replica as a recovery step.

Pull-only mode cannot publish edits. Future [approved writes](limited-writes.md)
should first run through the desktop that already owns Sync. Keep the replica
pull-only even if a separate device gains write capability.
