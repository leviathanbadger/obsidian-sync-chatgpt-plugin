# Queued writes through Obsidian Sync

This opt-in pilot uses the official [Headless client](https://obsidian.md/help/sync/headless).
The HTTP reader and Docker Gateway remain read-only for notes.
The separate writer runs over stdio through authenticated Kubernetes exec.
The [private tunnel](#tunnel-access) can expose selected planner tools per vault.
Manual approval is the default. Automatic or [conditional](#conditional-approval) mode
authorizes the author worker to publish submitted batches without a prompt.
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
      allowedProperties: [tags, aliases, title, status, priority, due]
      verificationWaitSeconds: 60
      approval:
        mode: manual
        expirationHours: 168
        maxPending: 100
        historyRetentionDays: 30
        refreshIntervalSeconds: 300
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
    allowedProperties: [tags, aliases, title, status, priority, due]
    verificationWaitSeconds: 60
    approval: {mode: manual, expirationHours: 168, maxPending: 100}
```

The example restricts property changes to six keys. Omit `allowedProperties`
for the [built-in defaults](limited-writes.md#properties-tags-and-aliases)
or use `[]` to disable all property changes. The [protected content and
image rules](limited-writes.md#protected-content-and-image-embeds) apply in
all approval modes and cannot be disabled. The writer can verify existing
raster images in the author replica. Include attachment folders in
`exclusions` if agents should not be able to embed them.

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
Check `access.source`, `access.destination`, `allow_patches`, `allowed_properties` and
`template_settings_found` after refresh. This checks policy without enumerating
private paths or confirming file existence. Use `preview_edits` for operation
schemas and `check_edit_conflicts` for a specific batch. Check `approval_mode`,
`review_images` and `review_videos` before calling `apply_edits`. Every save requires a fresh path check.

## Tunnel access

`writes.enabled: true` starts the author and exposes the planner for that
vault through the private tunnel on deployment. Writes are off by default.
**Upgrading** from the two-switch configuration exposes previously local-only
enabled writers too. Remove the obsolete `writes.tunnel` field (either value
is rejected) and disable writes on any vault you do not want to expose.
This admits **every caller of the private tunnel** to the same planner,
including its shared queue, proposal diffs, note content and media review.
There is no per-agent ownership. Keep the tunnel restricted to trusted users.

The vault's `writes.approval.mode` applies unchanged. With `manual` the
operator reviews the diff and approves the proposed operations in a [terminal](#operate) or
[Vault Companion on Windows](../obsidian-plugin/README.md#review-queued-edits-on-windows).
With `automatic` or `conditional`, submitting a proposal can publish to Sync without another
confirmation. Required media review can incur charges in any mode. A
review warning still requires human approval.

Use `python tools/deploy.py --no-forward` from the tunnel service checkout.
After a successful upgrade the script atomically records planner indexes,
vault name hashes, modes, patch capabilities and the writer image tag under the ignored
`target/tunnel-probe/writer-routes.json`. Treat hashes as private.
Direct Helm upgrades and `--secrets-only` do not update this file.
On the first upgrade from a worker without writer support, run
`python -I -B tools/tunnel_service.py restart`. Later route, patch permission and writer image
changes trigger the normal worker reload. Check `python -I -B tools/tunnel_service.py status`
and [refresh ChatGPT discovery](../README.md#adding-obsidian-tools). With
event diagnostics enabled, look for nine planner tools in the latest
complete discovery receipt. To revoke access, set `writes.enabled: false` and
redeploy. This stops the writer too. Review pending work before disabling
it. The persistent queue can resume when writes are enabled again.

The [Windows bridge](../tools/writer_bridge.py) uses the signed-in user's
Docker Desktop kubeconfig for a fixed `kubectl exec -i` into a planner.
Only the deployment-derived container index and binding vary. Each
connection checks the actual vault and approval mode against the pod and
mounted policy. MCP arguments travel over stdin. No writer HTTP port,
Kubernetes exec tool, human decision, rebase, undo or recovery command is
exposed. Docker's secret scanner and local tool trace do not see these
calls. Review proposed content for sensitive material before using the
tunnel. The Windows checkout and kubeconfig must remain trusted.

With `allowPatches: false` (the default), the planner omits `patch` from the
edit and conflict-check schemas and rejects it even for best-effort batches.
The tunnel uses one catalog across vaults. If any enabled planner permits
patches, the shared schema includes the variant. Check `get_edit_policy`
for `allow_patches` on the actual vault. A manual rule for `operations: [patch]`
can require a person while leaving patches available. Prefer semantic edits
for their conflict checks.

Supply the same `vault` on all nine calls, including lookups by proposal ID.

1. Check `get_edit_policy`, then use `list_edit_blocks` or `get_note_properties`
   on the writer replica for revision and conflict detection. The reader's
   `list_blocks` works on a different replica.
2. Use `check_edit_conflicts` and `preview_edits` to plan one batch. Review
   the diff and any skipped operations. Inspect `approval_preview` for
   `would_auto_approve`, `simulation` and the matching rule reasons before
   submitting. Simulation always requires a human. This forecast runs before
   screening and does not authorize a save. Check `approval_history` after
   submission for the decision including any warnings.
3. Submit once with `apply_edits` and the preview's `proposal_id`. Poll
   `get_edit_status` for that ID or use `list_edit_queue` for pending work.
   A timeout can leave the outcome unknown. Check status before acting.
   The bridge never retries a submission.
4. Use `cancel_edits` on an unapproved preview, pending request or conflict.
   This shared queue has no caller ownership. Cancellation is final and
   retries are safe. Replan with a new key. Approved work cannot be
   cancelled. `approved` still needs the author worker and publication still needs [verification](#verify-and-recover).

## Media review before approval

Opt in per vault. Image and video review are independent and default to false. Each
requires Redis and the corresponding existing provider settings on that vault.
For example, merge these fields into a vault entry that already has writes
enabled and the appropriate provider Secrets configured.

```yaml
imageAnalysis: {provider: openai}
remoteImages:
  - origin: https://images.example.org
videoMetadata: [youtube]
videoAnalysis: {provider: gemini}
writes:
  # Keep the other writer settings here.
  mediaReview:
    images: true
    allowRemoteImages: true  # Optional. Defaults to false.
    videos: true
```

Preview and conflict checks do not call providers. The preview's
`media_review` lists pending work. Submitting with `apply_edits` or the
`queue` command waits for results or explicit warnings **before** adding
the proposal to the approval queue. All approval modes wait so failures
can always require a human. A slow video can take minutes. The journal
remains available while analysis runs. On a client timeout, check
`get_edit_status` and retry the same proposal ID if needed.

- Images use validated bytes from existing vault files or inline data.
  Video review handles YouTube links and additionally permits literal
  `![](https://www.youtube.com/watch?v=VIDEO_ID)` and
  `![label](https://youtu.be/VIDEO_ID)` with an exact eleven-character ID.
  Extra parameters, fragments and HTML players remain blocked
  as embeds. Ordinary links still follow the reader's YouTube recognition rules.
- Each batch can add or replace up to eight distinct images and eight
  distinct reviewed video IDs. A lower `maxImagesPerNote` also limits images
  sent per batch. Excess local or inline images require human inspection.
  Split batches if remote images exceed this limit.
  Repeated IDs share a metadata request and
  result. Removals and unchanged references need no new analysis. Undo
  checks restored media. Changes to pending media or pinned attachment bytes
  require a new preview. A YouTube ID cannot pin the remote video's contents.
- Results appear in `media_review` on the receipt and in terminal review.
  `list_edit_queue` marks `media_warning`. Missing results, unsupported or
  unavailable recordings, spending limits and service failures produce
  warnings and require manual approval even in automatic mode. Inspect
  the media before approving. Model descriptions are untrusted hints and
  may omit hazards. Successful analysis does not override any write restriction.
- Media can leave the vault and incur charges **before a human approves**
  even if the proposal is later denied. A dedicated reviewer sidecar per
  opted-in vault uses the same settings, Redis entries, public recording
  checks and Gemini daily limits as indexing. The reader runs its own background
  workers using those same libraries. The private review socket accepts raster
  bytes, YouTube IDs, opted-in text and explicitly permitted image URLs. The reviewer checks
  URLs against its own vault configuration. It has no vault, journal
  or Sync credential mounts. The planner and author receive no provider
  keys or Redis socket. The offline writer uses `media_review` in JSON
  and falls back to a warning without a reviewer socket for local media.
  A remote embed always needs a successful download through the reviewer.

### Remote image writes

Set both `writes.mediaReview.images` and `writes.mediaReview.allowRemoteImages`
and configure [remoteImages](../README.md#remote-image-reads) on the same vault.
Check `get_edit_policy.allow_remote_images` before submitting. Only enable this
for dedicated, trusted image origins. Prefer HTTPS. The grant covers the
**entire origin**, including any private pinned hosts in that list.

- Use a literal Markdown embed such as `![Map](https://images.example.org/maps/park.png)`.
  Use a canonical URL up to 2,048 bytes. Path segments accept ASCII letters,
  numbers, hyphens, underscores, dots, tildes and `%20` for spaces. Empty and
  dot-prefixed segments, credentials, queries, fragments and other escapes
  are rejected. The extension must be PNG, JPEG, JPG, WebP or GIF.
- Preview does no network I/O. On submission the reviewer verifies the origin
  and route again and makes a fresh bounded request with the reader's download
  safeguards. It rejects redirects, mismatched types, invalid raster data,
  oversized images and network failures before queueing. The explicit read
  cache cannot substitute for this check.
- The reviewer uses the downloaded bytes for the shared caption cache and
  sends them to OpenAI on a miss. **This includes private-network images
  before approval.** Private addresses and provider failures require human
  approval even in automatic mode. Review the metadata and SHA-256 on the
  receipt. Removing the grant or changing the address pin invalidates the proposal.
- The note stores the URL. Obsidian can request it again from another device
  and the host can change the bytes. The receipt identifies only the reviewed
  download. Normal indexing of public URLs after Sync can cause a separate
  provider request because it caches by URL.

## Conditional approval

Configure `writes.approval` per vault. Start with `simulate: true`. This
still runs configured provider checks, but sends every submission to a
person. Check the policy panel in Vault Companion or the `approval_history`
on `apply_edits` and `get_edit_status`. Then disable simulation if the
results match your intent. The journal retains the last 32 assessments
for each proposal. Rule names are optional and visible to callers, so use neutral names.

```yaml
approval:
  mode: conditional
  simulate: true
  reapproveAfterRebase: false
  conditional:
    default: manual
    rules:
      - name: Task maintenance
        action: automatic
        operations: [create_task, complete_task]
        destinations: ["Daily/**/*.md"]
        headingPath: [Tasks]
      - name: Sensitive category
        action: manual
        headingPath: [Tasks, Finance]
      - name: Workflow status
        action: automatic
        operations: [set_property]
        properties: [status]
```

A completion under `Tasks / Finance` matches both heading rules and needs
a person. A routine completion elsewhere under `Tasks` in a daily note can
publish unattended once simulation is off. If the vault enables patches,
adding a patch to the same batch requires a person with this fallback.

To test an automatic fallback while reserving patches and block removal
for a person, set these fields under `writes`. Preserve any other restrictions
in your rules list. With simulation on, **manual approval still publishes**.

```yaml
allowPatches: true
approval:
  mode: conditional
  simulate: true
  conditional:
    default: automatic
    rules:
      - operations: [patch, remove_block]
        action: manual
```

This controls operations. An `update_block` can replace a paragraph's
entire text. Include that operation in a manual rule for destinations or
headings where replacing the original text needs review.

- Each planned effect must independently qualify. With no matching rule,
  the explicit `default` applies, either `manual` or `automatic`. Among
  matching rules, `manual` always wins, regardless of order or specificity.
  One manual decision holds the whole batch. Skipped or unchanged operations
  grant nothing. The queue limit controls capacity only.
- Combine criteria with AND. Lists give alternatives except `headingPath`,
  an ordered, case-sensitive prefix of heading titles. A rule with only
  an action matches everything. Use up to 128 rules. `destinations` uses
  the same Markdown globs as write grants. No rule grants access, bypasses
  protected regions or enables patches.
- `operations` uses the operation names from the edit schema, plus `undo`
  and `complete_task`. Changing an open task marker to `x` or `X` counts
  as completion. Changing text or position too also counts as `update_task`.
  Delete-on-completion counts as `remove_task`. Review other deletion paths
  such as patches separately.
- `properties` checks exact canonical top-level keys, including both sides
  of a rename. Use `tags`, `aliases` and `cssclasses`. Heading comparisons
  use the original and resulting locations where available, so moving
  across categories must qualify at both ends. Raw patches and metadata
  have no semantic heading scope.
- Local `preview_undo` uses the saved operations in reverse under current
  rules. For example, undoing a task copy requires `remove_task`, reopening a
  completion requires `update_task`, and undoing a new property requires
  `remove_property`. The default applies to unmatched inverse effects.
  An explicit manual `undo` rule can add a review requirement. An automatic
  `undo` rule cannot override the inverse decisions. In conditional mode,
  removing a newly created section or reversing an undo requires a person
  because there is no equivalent operation in the saved batch.
- Screening is independent of approval rules. Remove obsolete per-rule
  `moderation` filters. Configure `writes.moderation` separately. Selected
  flags, unavailable checks and media warnings always require human review,
  including under automatic rules. If an old automatic rule depended on a
  clean check, remove the rule or narrow its scope before upgrading.

### Optional content screening

Add this alongside `approval` in `writes`. Each input is independently
opted in. Enable Redis and configure the shared OpenAI key. Keep the paid
classifier omitted unless you want an extra Chat Completions request for
each distinct input.

```yaml
moderation:
  enabled: true
  provider: openai
  model: omni-moderation-latest
  images: true
  insertedText: false
  videoDescriptions: false
  categories: []
  # classifier:
  #   model: gpt-4.1-mini
  #   prompt: "Request review for a screenshot containing credentials."
```

The private reviewer sends validated images as inline bytes to
[OpenAI moderation](https://developers.openai.com/api/docs/guides/moderation/).
This can run independently of image captioning. Remote embeds still need
the normal remote-image permissions and image review. `videoDescriptions`
requires `mediaReview.videos` and checks generated descriptions only. It
cannot inspect the footage. `insertedText` sends full new or modified lines,
including retained text and inline data on those lines. Pure line moves
and deleted lines are excluded. More than 16 KiB of text per check triggers
manual review.

Empty `categories` selects all supported categories. A nonempty list limits
flags to those labels. The optional classifier receives the same input and
must answer `SAFE` or `REVIEW`. The latter adds `custom`. Results are advisory.
Missing results, malformed responses and provider failures require a person
even if a rule says `automatic`. The `screening` receipt reports the count,
categories and availability. Successful results are cached for seven days
by vault, input and settings, including the prompt. Avoid secrets in prompts.
Changing screening settings or the text to check requires replanning pending
work before publication.

## Approval queue

Each author keeps a separate durable queue on its claim. Configure
`writes.approval` per vault. Omitting the object uses these defaults.

| Field | Default | Effect |
| --- | --- | --- |
| `mode` | `manual` | `manual` requires a person. `automatic` allows unattended publication. `conditional` evaluates the rules above. |
| `simulate` | false | Record the policy result and require human approval. |
| `reapproveAfterRebase` | false | Require a new decision on the latest version after a safe relocation, including previously automatic approvals. |
| `expirationHours` | 168 | 1 to 87,600 hours starting at submission. Zero keeps queued items indefinitely. |
| `maxPending` | 100 | 1 to 1,000 per vault. Includes conflicts and queued automatic edits. |
| `historyRetentionDays` | 30 | 1 to 3,650 days for completed receipts, idempotency records and associated backups. |
| `refreshIntervalSeconds` | 300 | Pull at startup and every 30 to 86,400 seconds. Zero disables scheduled pulls. Save preflight remains mandatory. |

**Automatic mode grants every caller of this planner authority to publish
permitted operations, including undo and any enabled patches.** Keep access
restricted to trusted clients. Use narrow file grants and inspect the effects
of desktop plugins before opting in. Automatic mode has no per-operation risk
filter. Protected Markdown checks apply to every edit and media warnings
force human review. Neither preview nor discovery submits work. Changing the mode does
not submit an older manual request. The manual worker returns outstanding
automatic approvals to manual review on startup. Changing the expiration
setting affects new submissions. A rebase in the queue preserves the deadline.

Use `list_edit_queue` with the vault name to inspect pending proposals.
Page using `offset` and `limit` (default 50, maximum 100). Use
`get_edit_status` for the latest diff, version, diagnostics and transfer.
Connected writer clients can subscribe to
`obsidian-edit://proposal/{proposal_id}` using MCP resource subscriptions.
The notification identifies the resource. Read it for current status or
retrieve the full receipt. Delivery is best effort, coalesces changes and
ends when the stdio client disconnects. This does not wake a ChatGPT Dot.

Work requiring a person enters `awaiting_approval`. Unattended work enters `approved`. The
worker checks for submitted work every five seconds.
Manual items can be reviewed in any order. Automatic items run oldest first
and skip conflicted proposals. The author serializes saves and waits for
independent verification before publishing another batch.

After a pull or successful publication the author reassesses pending items.
For example, approve C first while A targets the same note. If the change
is independent, the author recompiles A from the original semantic request
and pinned structural fingerprints. Inspect `preview_version` and
`resolution.rebased` on the same ID. By default a safe relocation retains
approval and accepts an in-progress human decision when the assessment
remains equivalent. Changed effective operations, image digests or screening
inputs cannot inherit approval. Rules are evaluated again before unattended
publication. Set `reapproveAfterRebase: true` to require a new decision after
any queued relocation. Denial always requires the current version. A fully converged request becomes `unchanged`.

Changed file identity, ambiguous targets, stale exact patches, changed
strict or preview-only inputs and changes to skipped operations require
intervention. A `conflicted` proposal cannot publish. Use `rebase_edits`
with a fresh key if the original request can be resolved, then submit the
replacement separately. Otherwise dismiss it and prepare a new request.
A conflict occupies a slot but does not block other reviews or pulls.

The expiry clock for an unsubmitted preview starts at creation, using
the configured duration or seven days when queue expiry is disabled.
Active proposals retain their original snapshots outside normal cache
eviction. Cleanup preserves unresolved recovery, divergence, uncertain
transfers and backups needed for an active undo. Once history expires,
undo and replay protection for the expired record end. Never retry an
old publication by submitting it again.

## Operate

For Windows approval alerts and a review inbox, enable
[Vault Companion desktop approvals](../obsidian-plugin/README.md#review-queued-edits-on-windows).
The local plugin invokes `desktop-review` in the private author using the
operator's Kubernetes access. A decision includes the vault, proposal ID,
preview version and expected status. The [queue version checks](#approval-queue) apply.
This command is unavailable to both the tunnel and the planner.
The terminal workflow below remains available independently.

Use a Bash or WSL terminal with the intended operator context. Container
numbers are the zero-based positions in `vaults`. The example uses entry 0.

```bash
k=(kubectl --context docker-desktop -n mcp)
app=deployment/obsidian-mcp
policy=/etc/obsidian-mcp/config.yaml
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer refresh "$policy"
```

The chart starts an author worker per writable vault. Use the manual refresh
command above when a newer replica is needed or scheduled pulls are off.
Its full replica and journal live in separate directories on the private claim. Never edit that replica
by hand during normal operation. The planner mounts the replica read-only
and the journal read-write. A vault with media review also mounts its
dedicated reviewer socket read-only. The reader uses its original pull-only
replica and export. No author credentials or journal are mounted in the reader.

Configure the local MCP client with this stdio command and argument list
(no TTY). Use writer discovery for revisions and block references.

```bash
kubectl --context docker-desktop -n mcp exec -i deployment/obsidian-mcp -c planner-0 -- obsidian-writer serve /etc/obsidian-mcp/config.yaml
```

Follow [the proposal workflow](limited-writes.md#local-mcp-client).
In manual mode, list the queue and set `id` to your chosen proposal ID.
Inspect the escaped diff in the terminal and enter `APPROVE` only if intended.
Other input denies a normal proposal. Enter `DENY` to dismiss a conflict.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer pending "$policy"
"${k[@]}" exec -it "$app" -c author-0 -- obsidian-writer review "$policy" "$id"
```

After approval a mirror-remote preflight refreshes the author. The writer
rechecks file identities, all revisions, proposal expiry and exact diff.
Only safe semantic relocations can carry a decision forward. It saves a private backup and durable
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
uncertain transfers block other approvals and refreshes. The worker retries
observation for published transfers. Inspect uncertain transfers manually. Retry observation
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

The network-disabled writer fixture exercises manual review and unattended
publication against simulated Sync, including a pending manual proposal
during a mode switch, confirmation by a second export, and a failed upload.
The stdio test checks proposal status subscriptions. These checks do not
exercise automatic publication against a real remote.


`python -B tests/helm_writer.py` uses a temporary Docker Desktop release,
fake credentials, seeded Redis descriptions and moderation labels, and
simulated clients. It checks
socket isolation, media descriptions, conditional simulation, the bound
tunnel transport, rejection of
a stale approval mode, terminal denial, stale desktop decision rejection and
publication of the reviewed version through the desktop command.
Run `cargo build --locked -p obsidian-writer` and then
`python -B tests/test_writer_bridge.py` for isolated relay, manual and
automatic submission tests with synthetic local files.
The network-disabled Docker fixture
in `tests/writer-headless` also covers stale review, a rejected conflict
strategy, token rotation, missing confirmation and retry suppression.

A separate live test created a disposable standard-encryption remote,
seeded one synthetic Markdown note, then approved a frontmatter change and
checkbox completion together. A second client in pull-only mode downloaded
the exact expected bytes and the writer verified the receipt against its
export. That proof used isolated Docker client profiles. It did not exercise
personal vaults, end-to-end encryption, a real concurrent conflict, desktop
plugins or the ChatGPT tunnel.
