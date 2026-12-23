# Obsidian Sync and local indexing

Choose the source for each vault independently. The Rust reader only sees
files available on its local mounts. A successful `get_sync_status` report
describes a completed pull. To verify a particular note, compare the expected
revision with both `revision` and `indexed_revision` from `get_note_info`.
The [Helm worker](helm-headless.md) publishes Sync observations. The optional
desktop helper below remains a proposal.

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
  A bind mount gives those same files another path. The reader can mount
  them read-only because it never runs Sync.
- Give each Headless worker a fresh private claim and a distinct device
  name. For testing, use a disposable remote and pull-only mode. Share
  only the read-only Markdown and raster image export and sanitized status with the reader.
  Never synchronize the two local copies with a separate copying job.
- This avoids two clients managing the same files. It remains an experiment
  because the guide does not explicitly endorse this Docker setup. Run the
  [unattended pilot](#unattended-pilot) checks before considering real data.

Back up the vault before any Sync test.
Both Sync options require an [active subscription and a linked remote
vault](https://obsidian.md/help/sync/setup). Confirm that separately for each
vault. A local folder name does not prove a remote association.

## Proposed desktop status helper

1. Use a backed-up, disposable vault and a second device. Check the
   [desktop CLI guide](https://obsidian.md/help/cli) for installer requirements.
   Enable the command line interface and verify `obsidian help` before
   building a helper. An in-app update can leave the installer behind.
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

The [Helm deployment](helm-headless.md) uses one pull-only Headless
sidecar, private claim and Secret per vault. The [isolated Compose proof](headless-proof.md)
has a separate author client to exercise remote writes on disposable data.
Keep it separate from the deployed reader and Gateway.

```text
Obsidian Sync → Headless sidecar → private replica
                    ├── Markdown export and daily note layout ──┐
                    └── sanitized status ───────────────────────┤
                                                       read-only mounts
                                                               ↓
                                                        Rust MCP reader
                                                               ↑
ChatGPT → secure tunnel → Docker MCP Gateway → loopback port-forward
```

The worker checks the remote identity and direction before each serialized
pull. It syncs core plugin settings privately and exports only the
[daily note layout](helm-headless.md#daily-note-layout). The reader never mounts the private replica,
account credentials, or community plugins. Treat the decrypted export and
backups as sensitive.

For a new deployment, use the [provisioning and verification steps](helm-headless.md#provision-a-replica).
Check creation, edits, deletes, renames, interrupted downloads, expired
sessions and recovery on disposable data. Confirm that local-only changes
never reach the remote, and compare `read_daily_note` with `read_file`
for a known date. Test Sync freshness independently of search freshness.
On failure, preserve the private claim for diagnosis and restore the prior
reader configuration. Never upload the replica as a recovery step.

Keep the reader's replicas pull-only. The [optional Headless author](headless-writer.md)
uses a separate private replica per opted-in vault. It publishes only after
terminal approval and verifies against an independent pull. The reader
receives no Sync credentials or writable vault mounts.
