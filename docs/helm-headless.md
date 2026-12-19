# Optional Headless replicas under Helm

The [Helm deployment](../README.md#run-and-verify) in `mcp` uses existing
desktop vaults by default. For each vault, choose **one** source. A `hostPath`
mount stays read-only and desktop Sync owns it. A `headless` entry starts a
dedicated [native sidecar](https://kubernetes.io/docs/concepts/workloads/pods/sidecar-containers/)
in the reader pod, with this data flow.

```text
Obsidian Sync  →  pull-only worker  →  private PVC (login, keys, raw replica)
                         │
                         ├── approved Markdown → shared emptyDir → reader (read-only)
                         └── sanitized status  → shared emptyDir → get_sync_status
```

Use Kubernetes 1.29+ with native sidecars enabled. A single pod and
`Recreate` avoid concurrent workers during normal upgrades. Never scale this
deployment above one, force-delete active workers or share a claim across
releases. The Toolkit account's scale permission in `default` does not extend
to `mcp`.

**Test on a disposable remote first.** [Obsidian's guidance](https://obsidian.md/help/sync/headless)
warns against desktop and Headless Sync on the same device. A container shares
the host. A separate copy prevents competing writes to the same folder, but
does not establish vendor support. See [device considerations](obsidian-sync.md#docker-desktop-on-the-same-pc).
Back up the vault. Use another device for unattended Sync when in doubt.

## Provision a replica

1. Prepare one Kubernetes Secret per vault in the gitignored `secrets.yaml`
   at the repo root. Use [secrets.example.yaml](../secrets.example.yaml) for
   the field names. Separate documents with `---` and give each a unique
   `metadata.name`. The login may be identical across documents. **Set
   `encryptionPassword` independently for each remote** or leave it empty
   for standard encryption. The [pinned CLI](https://github.com/obsidianmd/obsidian-headless)
   takes the vault encryption password, not a derived binary key. Use the
   remote ID from `ob sync-list-remote` in a private signed-in session.
   Do not use a display name. If MFA is required, bootstrap one vault at a
   time with a fresh code. A code can expire during image builds or startup.
2. Create a new claim for each worker using the
   [storage example](../kubernetes/headless-storage.example.yaml). Adjust its
   name and capacity for each replica. Only the worker mounts this claim.
   Keep both the claim and the Secret outside Helm so upgrades and uninstalls
   leave them in place. The example uses the default storage class.
3. In `values.local.yaml`, replace the selected entry's `hostPath` with
   `headless`. Use the exact Secret and claim names. Retain any other vaults
   you want to keep serving. The list replaces the chart default.

```yaml
vaults:
  - name: Proof
    headless:
      secretName: obsidian-headless-proof
      claimName: obsidian-headless-proof
```

4. For the single Proof example, after the [normal deployment](../README.md#run-and-verify)
   has created `mcp`, run these from PowerShell. Review the Secret documents
   first. The command creates **all** of them. Never pass `secrets.yaml` to
   Helm or put passwords on a command line.

```powershell
kubectl --context docker-desktop -n mcp create -f kubernetes/headless-storage.example.yaml
kubectl --context docker-desktop -n mcp create -f secrets.yaml
python tools/deploy.py
python -B tests/smoke.py
```

5. Check `get_sync_status` and `get_index_status` for each vault. Once a
   private claim is configured, clear the login, MFA and encryption fields
   in its Secret document, keeping `remoteVaultId` intact. Update the
   dedicated Secrets with `kubectl --context docker-desktop -n mcp replace -f secrets.yaml`.
   The client reuses the saved session and local keys. A failed login waits
   for a new Secret projection or process restart. A configured claim never
   rebinds to another remote. To reprovision after expiry, use a fresh private
   claim and credentials, then retire the old session and storage separately.

[Secrets](https://kubernetes.io/docs/concepts/configuration/secret/) and
decrypted replicas require trusted cluster administration and protected
storage. Git exclusion does not encrypt a local file. Restrict access to
`secrets.yaml` and remove plaintext credentials after provisioning. The
chart stores references only. No Secret or client directory is mounted into
the reader. The pinned Node bootstrap supplies CLI flags in process memory
and suppresses CLI output. A trusted sidecar can reach the reader on pod
loopback. Pods are not an isolation boundary between their containers.

## Behavior and failure modes

The [worker](../tools/headless/worker.mjs) checks remote ID, path, device
and pull-only mode before every one-shot sync. It checks the CLI result
and completion message, then [exports](../tools/headless/export.mjs) only
visible UTF-8 Markdown up to 256 KiB, excluding links, hidden directories,
settings and attachments. The clean `.obsidian` directory gives these replicas
the default root `YYYY-MM-DD.md` daily layout. The export is atomic per file.
Status describes the last attempt. Search can lag a completed pull.

After success the worker waits 30 seconds. Failures back off to 90 seconds
and retain the last export after a failed pull. Each CLI call has a 90-second
timeout. Large initial pulls may exceed it. Each new pod must complete an
initial export for **every** worker before the reader starts. A missing Secret,
unavailable remote or bad password can block all vaults on a cold start.
The deployment helper requests rollback if the release fails. To revert
manually, restore the original desktop `hostPath` entries and redeploy.
Neither path uploads edits. The reader cannot trigger a pull.

## Verification

```powershell
node --test tests/headless-export.test.mjs
python -B tests/helm_sidecars.py
```

The Kubernetes test uses the deployed reader image and two synthetic
clients in a temporary release with separate fake credentials and PVCs.
It checks distinct encryption passwords, exports, hidden files, symlinks,
status and invalid chart configurations. It removes its own resources.
It never uses `secrets.yaml` or contacts Obsidian. The separate
[Compose proof](headless-proof.md) exercises the real remote Sync protocol.
Live unattended authentication through this chart still needs a pilot.
