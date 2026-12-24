# Optional Headless replicas under Helm

The [Helm deployment](../README.md#run-and-verify) in `mcp` uses existing
desktop vaults by default. For each vault, choose **one** source. A `hostPath`
mount stays read-only and desktop Sync owns it. A `headless` entry starts a
dedicated [native sidecar](https://kubernetes.io/docs/concepts/workloads/pods/sidecar-containers/)
in the reader pod, with this data flow.

```text
Obsidian Sync  →  pull-only worker  →  private PVC (keys, raw replica)
                         │
                         ├── Markdown and raster images → shared emptyDir → reader (read-only)
                         └── sanitized status  → shared emptyDir → get_sync_status
```

[Optional reviewed writes](headless-writer.md) use a separate author claim
and an authenticated planner in the writer Deployment. They never change the pull direction above.

Use Kubernetes 1.29+ with native sidecars enabled. One pod per Deployment and
`Recreate` avoid concurrent workers during normal upgrades. Never scale either
Deployment above one, force-delete active workers or share a claim across
releases. The Toolkit account's scale permission in `default` does not extend
to `mcp`.

**Test on a disposable remote first.** [Obsidian's guidance](https://obsidian.md/help/sync/headless)
warns against desktop and Headless Sync on the same device. A container shares
the host. A separate copy prevents competing writes to the same folder, but
does not establish vendor support. See [device considerations](obsidian-sync.md#docker-desktop-on-the-same-pc).
Back up the vault. Use another device for unattended Sync when in doubt.

## Sign in for one vault

Use a private PowerShell terminal with Docker Desktop running. Prepare one
Secret document per vault in the gitignored `secrets.yaml` at the repository
root. Separate documents with `---` and assign distinct `metadata.name` values
in namespace `mcp`. Keep your existing file if you already have one.

```powershell
if (!(Test-Path secrets.yaml)) { Copy-Item secrets.example.yaml secrets.yaml }
# Install once per checkout, and again after cleaning target
python -m pip install --only-binary=:all: --no-deps --target target/token-helper PyYAML==6.0.3
python tools/headless_login.py
```

Select the Secret by number, or use `--secret obsidian-headless-proof`.
Confirm the selection, then enter the **account for that vault** and any
requested MFA code directly at the [Headless login prompt](https://obsidian.md/help/headless).
Each run starts a new container with an empty in-memory home and no vault
mounts. The [helper](../tools/headless_login.py) captures the new session
privately, removes the container and updates only the selected document.
It replaces `email`, `password`, `mfa` or an old `authToken` with one
`stringData.authToken` entry. It preserves the remote ID, encryption password
and other documents. It does not apply Secrets or start Sync.

For manual copy and paste, `python tools/headless_login.py --show` prints
a sensitive `authToken` line without opening the YAML file or needing PyYAML.
Use this only in a private terminal without transcripts. Indent the line under
`stringData` in the chosen document and remove the old login fields.
Keep tokens out of chat, logs and Helm values. Treat each token as a session
with account access. Selecting a vault does not restrict its account permissions.

## Provision a replica

1. [Sign in](#sign-in-for-one-vault) separately for each Secret. In
   `secrets.yaml`, set `remoteVaultId` to the ID from `ob sync-list-remote`
   in a private signed-in session. Follow the [example](../secrets.example.yaml)
   and set `encryptionPassword` independently for each remote,
   leaving it empty for standard encryption.
2. Helm provisions one private `ReadWriteOnce` claim per Headless worker
   using the default storage class. The default is `2Gi`. Set
   `headless.storage` before provisioning to change the size. Only the
   worker mounts this claim. To supply a dedicated external claim, set
   `headless.claimName` instead of `storage`. See the optional
   [storage example](../kubernetes/headless-storage.example.yaml).
3. In `values.local.yaml`, replace the selected entry's `hostPath` with
   `headless`. Use the exact Secret name. Retain any other vaults
   you want to keep serving. The list replaces the chart default.

```yaml
vaults:
  - name: Proof
    headless:
      secretName: obsidian-headless-proof
```

4. For the single Proof example, after the [normal deployment](../README.md#run-and-verify)
   has created `mcp`, run the following commands. Review `secrets.yaml` first.
   The deployment helper creates or updates **all** listed Secrets before
   upgrading the release. Remove unused examples. Never pass `secrets.yaml` to
   Helm or put passwords on a command line.

```bash
python tools/deploy.py
python -B tests/smoke.py
```

5. Check `get_sync_status` and `get_index_status` for each vault. Once the
   claim is configured you can clear `encryptionPassword` in its document.
   Retain **both** `authToken` and `remoteVaultId`. The worker reads the token
   before each pull and supplies `OBSIDIAN_AUTH_TOKEN` only to child processes.
   Existing password-based deployments can keep using their saved session
   until migrated. After switching to token mode, missing tokens fail closed.

For an expired session, sign in again for the affected vault. Review all
Secret documents and run `python tools/deploy.py --secrets-only` to sync the
updated token without a Helm upgrade.
The worker picks up the token when Kubernetes
updates the mount. No pod restart or fresh claim is needed for token rotation.
Changing the remote vault requires a new private claim. Replacing a token
locally does not revoke the previous session.

[Secrets](https://kubernetes.io/docs/concepts/configuration/secret/) and
decrypted replicas require trusted cluster administration and protected
storage. Git exclusion does not encrypt a local file. Restrict access to
`secrets.yaml` and clear unnecessary bootstrap passwords after provisioning. The
chart stores references only. No Secret or client directory is mounted into
the reader. The pinned Node bootstrap supplies CLI flags in process memory
and suppresses CLI output. A trusted sidecar can reach the reader on pod
loopback. Pods are not an isolation boundary between their containers.

## Changing replica storage

The release name, exact vault name and role determine each generated PVC
name. Reordering vaults preserves their storage. Renaming a vault or release
selects new storage. An explicit `claimName` always references an existing
claim in the release namespace. Helm neither creates nor adopts that claim.

Generated claims have `helm.sh/resource-policy: keep`. Uninstalling the
release or disabling a writer can leave claims behind with private data.
Back them up and check bindings before reuse. Each remote and role needs its
own claim. Never share a reader replica with an author or Redis.

When migrating from external claims, record the previous reader claim names
privately before removing `headless.claimName`. Remove `writes.claimName`
only for a fresh author. **Keep an existing author claim with its journal,
backups and recovery state** unless you have separately migrated them.
Make sure each fresh replica can authenticate and decrypt on first pull.
Allow room for both sets of replicas during migration.

Removing a claim override selects a new volume. The helper never copies data
automatically. For an offline copy, stop the previous owner, wait for its pod
to terminate, mount the original read-only and copy into an empty destination
dedicated to the same vault and role. Verify the files before starting the
new owner. Keep the old claim detached for rollback. A rollback to an older
reader copy needs a fresh pull. Never roll back a journal with pending edits
without reconciling the author state.

After a successful upgrade, `tools/deploy.py` reports the number of previous
reader claims no longer mounted. Check `get_sync_status` and `get_index_status`
for each vault, confirm expected note reads and check the new volume mounts.
Once rollback is no longer needed, delete only the old reader claims you
verified are unused. The deploy script never deletes PVCs.

## Daily note layout

Enable **Settings → Sync → Vault configuration sync → Core plugin settings**
on the device where you configure Daily Notes. Follow the
[Obsidian Sync instructions](https://obsidian.md/help/sync/settings) for
reloading after changing sync options. The worker pulls `core-plugin-data`
into its private replica. It publishes only `folder` and `format` from
`.obsidian/daily-notes.json` into the reader's read-only export. Changes take
effect on the next request after a successful pull. The reader never exposes
the hidden folder to MCP tools. No template, plugin code or other settings
files are copied into the export.

Omit `headless.dailyNotes` when syncing these settings. If the remote
settings file is absent, existing entries in `values.local.yaml` still
provide a fallback. For example, the following fallback resolves
`2024-02-29` to `Daily Notes/2024-02-29.md`.

```yaml
vaults:
  - name: Proof
    headless:
      secretName: obsidian-headless-proof
      dailyNotes:
        folder: Daily Notes
        format: YYYY-MM-DD
```

Both fields are optional. The defaults are the vault root and `YYYY-MM-DD`.
Use a visible, vault-relative folder and a [supported numeric date pattern](../README.md#daily-notes).
An existing synced file takes precedence as a whole, including empty settings.
Malformed or unsafe settings disable date-based reads. Manual file reads
remain available. Only changes to Helm fallback values require a redeploy.
Verify that `read_daily_note` returns the same path and content as `read_file`.

## Behavior and failure modes

The [worker](../tools/headless/worker.mjs) checks remote ID, path, device
and pull-only mode before every one-shot sync. It checks the CLI result
and completion message, then [exports](../tools/headless/export.mjs) only
visible UTF-8 Markdown up to 256 KiB and PNG, JPEG, GIF and WebP attachments
up to 8 MiB, plus the filtered daily layout. A one-time configuration upgrade
enables image downloads and core plugin settings for existing replicas.
Allow space for image downloads on each claim and for the exported copy.
Filesystem links, all other hidden files and other attachments stay private.
The export is atomic per file. Only text participates in the required search
digest. [Image analysis](../README.md#optional-image-analysis) runs separately
when explicitly configured for that vault.
Status describes the last attempt. Search can lag a completed pull.

After success the worker waits 30 seconds. Failures back off to 90 seconds
and retain the last export after a failed pull. Each CLI call has a 90-second
timeout. Large initial pulls may exceed it. Each new pod must complete an
initial export for **every** worker before the reader starts. A missing Secret,
unavailable remote or bad password can block all vaults on a cold start.
The deployment helper requests rollback if the release fails. To revert
manually, restore the original desktop `hostPath` entries and redeploy.
Neither path uploads edits. The reader cannot trigger a pull.

## Health checks

On cold start each native sidecar must complete a pull, see the exact
`Fully synced` line from a successful `ob sync`, and finish exporting before
Kubernetes starts the next container. Each startup probe allows about six
minutes. The reader builds the first index before opening its listener.
This confirms what the [Headless client](https://obsidian.md/help/sync/headless)
reported for that pull. It cannot prove that another device has uploaded
its latest edits. A confirmed empty export and matching empty index are valid.

| Check | Success condition | Failure behavior |
| --- | --- | --- |
| Sidecar readiness | Latest attempt succeeded or a normal poll is in progress with the previous confirmed export intact. Both observation and success are under 120 seconds old. | A failed pull, missing confirmation or export change withdraws readiness. A retry must succeed before serving resumes. |
| Reader readiness, `GET /readyz` | Every vault has a complete recent scan and every configured Headless export matches its index. | HTTP 503 until the next matching successful scan and fresh report. Desktop mounts need only the local scan. |
| Sidecar liveness | Worker made progress within 150 seconds, allowing for the CLI deadline and retry delay. | Restart a stalled worker. A retrying worker stays live during an outage. |
| Reader liveness, `GET /livez` | HTTP responds and the watcher finished a scan for each vault within 60 seconds. | Restart a stalled reader. A scan reporting file errors still counts as progress. |

Kubernetes checks readiness every five seconds and liveness every ten
seconds. The first successful readiness check is required at startup.
After that, two consecutive readiness failures mark a container unready,
so a brief export and index refresh can finish between probes. Three
consecutive liveness failures trigger a restart. The probes run inside the
containers to keep the listener on loopback. Both HTTP checks return empty
responses with status 200 or 503.

The worker withdraws confirmation before its first visible export change.
Both processes hash each relative UTF-8 path, a zero byte and the exact file
contents with SHA-256, then hash the sorted binary digests together. This
catches renames and same-size edits. Unchanged polls keep the previous
confirmation while the worker checks the remote. Failures take effect as
soon as reported, so a network interruption can take until the next pull or
timeout to detect.

The port-forward can reach an unready pod. Data tools check their vaults
before and after each operation and return a temporary error if a required
export is unavailable or changed. An unscoped search requires every vault.
Once the reader starts, discovery, `list_vaults`, `echo_probe`,
`get_index_status` and `get_sync_status` remain available during Sync outages.
Check `get_sync_status.ready` for a single vault. The probes cover the pod
and its pulls. Test the Windows forward, Gateway and tunnel separately.

## Pod shutdown

On SIGTERM the reader closes its listener and allows up to five seconds
for accepted HTTP requests to finish. It wakes the index watcher and bounds
the wait for blocking filesystem operations. [Kubernetes stops native sidecars](https://kubernetes.io/docs/concepts/workloads/pods/pod-termination/)
after the reader exits, in reverse order. Keep the default 30-second pod
grace period as a fallback for the whole pod.

Each worker cancels the next poll, forwards SIGTERM to an active CLI process
and waits for cleanup. A child still running after two seconds receives
SIGKILL. Interrupted pulls leave the last success timestamp unchanged and
report `unknown`. The disposable export is rebuilt from the private replica
after the next successful pull. Pod startup includes that pull and initial
indexing, so total rollout time can exceed shutdown time.

## Verification

```powershell
python -B tests/headless_login.py
node --test tests/headless-export.test.mjs
python -B tests/shutdown.py
python -B tests/helm_sidecars.py
```

The shutdown test signals disposable Docker containers during normal and
stalled requests, an idle poll and simulated CLI pulls. The Kubernetes
test builds the local reader image and runs it with two synthetic
clients in a temporary release with separate fake credentials and PVCs.
It checks distinct session tokens and encryption passwords, exports, hidden
files, symlinks, per-vault daily layouts, status and invalid chart configurations.
It also simulates an index mismatch and an unconfirmed pull, checks that
reads fail safely, and waits for recovery without container restarts.
A separate disposable image server verifies pinned remote embeds,
redirect rejection, size and decoder limits, and cached failures. The test
checks that pod replacement drops remote image files while preserving
comments and change cursors across independent reader and Redis restarts.
It times pod termination and removes its own resources.
It never uses `secrets.yaml` or contacts Obsidian. The separate
[Compose proof](headless-proof.md) exercises the real remote Sync protocol.
The Helm deployment has also been verified with live pull-only replicas,
including a desktop edit reaching the export and the search index. Check
authentication, layout and sync behavior again for each new deployment.
