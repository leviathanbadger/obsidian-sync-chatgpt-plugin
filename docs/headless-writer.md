# Reviewed writes through Obsidian Sync

This opt-in pilot uses the official [Headless client](https://obsidian.md/help/sync/headless).
The usual HTTP reader, Docker Gateway and tunnel remain read-only for notes.
The separate writer runs over local stdio through authenticated Kubernetes
exec. Only the operator terminal can approve the exact diff and publish it.
Use a trusted single-operator cluster. Kubernetes exec access to this pod
also permits arbitrary commands in the author container. Never grant agents
or the Toolkit that permission. An operator-controlled MCP client should
launch the fixed planner command below, without giving the model a shell.

**Back up first and start with a disposable remote.** Obsidian warns against
desktop Sync and Headless on the same device. A Docker container still shares
the host. Prefer a separate machine. See [deployment considerations](obsidian-sync.md#docker-desktop-on-the-same-pc).
Test your own Templater and plugin behavior separately. The author never runs
plugins and supports existing Markdown notes only.

## Configure one vault

Use the [regular Headless setup](helm-headless.md) and its existing Secret
with `authToken`, `remoteVaultId` and, for end-to-end encryption,
`encryptionPassword`. Token rotation takes effect on the next Sync command.
The reader's Secret may use password login, but an author requires a token.
Never put credentials in either values file or ConfigMap.

Provision **one additional, empty, persistent claim** per author in `mcp`.
Use the same storage sizing as the reader replica plus room for the private
journal and backups. Keep the claim across updates. Example for a small test
vault, using the cluster default storage class.

```bash
kubectl --context docker-desktop -n mcp create -f - <<'YAML'
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: example-author
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 2Gi
YAML
```

Add `writes` beside `headless` on the existing entry in the ignored
`values.local.yaml`. Keep the other entries and settings. Helm replaces lists.

```yaml
vaults:
  - name: Example
    headless:
      secretName: example-sync
      claimName: example-reader
    writes:
      enabled: true
      claimName: example-author
      destinations: ["Plans.md", "Daily Notes/*.md"]
      sources: ["Archive/**/*.md"]
      exclusions: ["**/Private/**"]
      excludeTemplates: true
      headingLevels: [2, 3, 4, 5, 6]
      allowPatches: false
      verificationWaitSeconds: 60
```

`destinations` requires at least one path or pattern. `sources` grants extra
read-only copy inputs. Destination files are also readable. The normal
[edit validation](limited-writes.md) applies. Patches require explicit opt-in.
Omit `writes` or set `enabled: false` to disable the author. The chart emits
the policy as a map in `config.yaml`. Storage belongs only to Helm.

```yaml
vaults: [Example]
headless: [Example]
writes:
  Example:
    enabled: true
    destinations: ["Plans.md", "Daily Notes/*.md"]
    sources: ["Archive/**/*.md"]
    exclusions: ["**/Private/**"]
    excludeTemplates: true
    headingLevels: [2, 3, 4, 5, 6]
    allowPatches: false
    verificationWaitSeconds: 60
```

The reader validates this configuration but gains no write handlers.
Editing a local Compose reader config alone cannot enable publication.
Run `python tools/deploy.py --no-forward` for an upgrade. Keep one pod.
Changing policy while proposals are outstanding can invalidate journal
access. Reconcile outstanding writes first. Preserve the old configuration
and claim for recovery.

## Path policy

Quote patterns in YAML. Grants match the whole vault-relative path, case
sensitively. Use `/` between components. Within one component, `*` matches
zero or more characters and `?` matches one. A whole `**` component matches
zero or more components. Braces and brackets are literal. For example,
`Daily Notes/*.md` covers direct children, `Archive/**/*.md` includes nested
folders, and `**/*.md` includes root notes. Use `["**"]` for every eligible
Markdown file including uppercase extensions. Each request still needs a
concrete file path. No pattern creates files or traverses the filesystem.

`exclusions` defaults to an empty list and overrides both grants. Exclusions
and inferred template paths compare lowercase names. Use `Forms/**` for a
folder at the root or `**/Forms/**` at any depth. Hidden, nonportable and
non-Markdown paths and folders named Templates, Templater, Scripts or Plugins
remain forbidden. Exclusions affect the writer only. Reader tools continue
to use their own access rules.

### Template protection

`excludeTemplates` defaults to true. On refresh and before approved saves,
the private author pulls core and community plugin data with mirror-remote.
The author disables configuration sync for publication. Treat the author
claim as sensitive. Plugin settings may contain secrets. No plugin data
is projected into the reader by this feature.

The writer checks these files under the author's `.obsidian` directory.

- `templates.json` protects the configured core template folder.
- `daily-notes.json` protects the template file used for daily notes.
- `plugins/templater-obsidian/data.json` protects the template and user
  script folders, folder and file rule templates, startup templates and
  hotkey templates. A rule's output folder remains eligible.

Empty settings add no exclusions. An explicit root folder `/` excludes all
notes. Short template references conservatively match every corresponding
path suffix, with or without the Markdown extension. Malformed, oversized
or unsafe settings block access. Missing files supply no rules. If the
desktop does not sync these settings or uses a custom configuration directory,
add explicit exclusions before granting broad access. Setting
`excludeTemplates: false` disables inference and settings downloads.
Mandatory exclusions and configured patterns still apply.

### Agent discovery

Call the writer's read-only `get_edit_policy` with `{"vault":"Example",
"path":"Daily Notes/2026-01-15.md"}`. Omit `path` for general capabilities.
Check `access.source`, `access.destination`, `allow_patches`, and
`template_settings_found` after refresh. This checks policy without enumerating
private paths or confirming file existence. Use `preview_edits` for operation
schemas and `check_edit_conflicts` for a specific batch. Every save requires
separate approval and a fresh path check.

## Operate

Use a Bash or WSL terminal with the intended operator context. Container
numbers are the zero-based positions in `vaults`. The example uses entry 0.

```bash
k=(kubectl --context docker-desktop -n mcp)
app=deployment/obsidian-mcp
policy=/etc/obsidian-mcp/config.yaml
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer refresh "$policy"
```

Refresh before the first discovery and whenever updated remote changes are
needed. The dedicated author pulls on demand. Its full replica and journal
live in separate directories on the private claim. Never edit that replica
by hand during normal operation. The planner mounts only the replica
read-only and the journal read-write. The reader uses its original pull-only
replica and export. No author credentials or journal are mounted in the reader.

Configure the local MCP client with this stdio command and argument list
(no TTY). Use writer discovery for revisions and block references.

```bash
kubectl --context docker-desktop -n mcp exec -i deployment/obsidian-mcp -c planner-0 -- obsidian-writer serve /etc/obsidian-mcp/config.yaml
```

Follow [the proposal workflow](limited-writes.md#local-mcp-client).
`apply_edits` only queues the preview. Set `id` to that proposal's ID.
Inspect the escaped diff in the terminal and enter `APPROVE` only if intended.

```bash
"${k[@]}" exec -it "$app" -c author-0 -- obsidian-writer review "$policy" "$id"
```

After approval a mirror-remote preflight refreshes the author. The writer
rechecks file identities, all revisions, proposal expiry and exact diff.
Changed inputs need a new review. It saves a private backup and durable
intent, edits the locked existing file, verifies the bytes and runs one
bidirectional publication with conflict copies enabled. The client operates
on a whole replica. Keep all other editors, scripts and Sync clients away
from this claim. In-place local writes are recoverable but not crash-atomic.
The remote service cannot lock out edits on another device.

## Verify and recover

Check `get_edit_status`. `saved_locally` alone is insufficient.

| `transfer.state` | Meaning |
| --- | --- |
| `uncertain` | Interrupted or unconfirmed. Inspect the author and independent reader. Never retry publication. |
| `published` | The author reported completion and its file still matched. Independent confirmation is pending. |
| `verified` | A fresh, clean pull and both copies match the approved revision. |
| `reconciled` | The operator explicitly accepted a different, manually checked revision on both sides. |

Review waits up to `verificationWaitSeconds` (0–120, default 60) for the
independent export. A timeout leaves the transfer pending. Pending or
uncertain transfers block other approvals and refreshes. Retry observation
without uploading. Confirm index convergence separately through the reader's
`get_note_info` revision.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer verify-sync "$policy" "$id"
```

If interrupted locally, use `recover` from the author container as described
in [journal recovery](writer-recovery.md). Preserve the author claim and the
remote versions before manual repairs. Conflicted copies, a changed file
identity or disagreement between the author and independent export prevent
confirmation. If the versions were manually reconciled, explicitly supply
the chosen exact revision. This command checks existing bytes only.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer reconcile-headless "$policy" "$id" "$verified_revision"
```

## Verification scope

`python -B tests/helm_writer.py` uses a temporary Docker Desktop release,
fake credentials and simulated clients. The network-disabled Docker fixture
in `tests/writer-headless` also covers stale review, a rejected conflict
strategy, token rotation, missing confirmation and retry suppression.

A separate live test created a disposable standard-encryption remote,
seeded one synthetic Markdown note, then approved a frontmatter change and
checkbox completion together. A second client in pull-only mode downloaded
the exact expected bytes and the writer verified the receipt against its
export. That proof used isolated Docker client profiles. It did not exercise
personal vaults, end-to-end encryption, a real concurrent conflict, desktop
plugins or the ChatGPT tunnel.
