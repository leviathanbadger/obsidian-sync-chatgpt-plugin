# Queued writes through Obsidian Sync

This opt-in pilot uses the official [Headless client](https://obsidian.md/help/sync/headless).
The HTTP reader can only read notes. Docker MCP Gateway connects separately
to the authenticated writer planner. The [private tunnel](#tunnel-access)
exposes sixteen planner tools for enabled vaults. Only the author can publish.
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

When `writes.enabled` is true, Helm provisions a separate `4Gi` private
claim for the author using the default storage class. Size `writes.storage`
for the replica, journal and backups. To reuse a dedicated author claim,
set `writes.claimName` instead of `storage`. A first-time author needs empty
storage. Helm retains generated claims on uninstall. Preserve the journal
when [changing storage](helm-headless.md#changing-replica-storage).

Add `writes` beside `headless` on the existing entry in the ignored
`values.local.yaml`. Keep the other entries and settings. Helm replaces lists.

```yaml
vaults:
  - name: Example
    headless:
      secretName: example-sync
    writes:
      enabled: true
      storage: 4Gi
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
Run `python tools/deploy.py --no-forward` for an upgrade. Keep one replica per Deployment.

### Changing writer policy

Changing writer grants or capabilities (including `allowPatches`) keeps
finished receipts and their idempotency keys until normal history expiry.
Reading an older receipt requires current access to its destination and
sources. A historical save remains historical. Replaying its key never
performs another save.

The author expires unsubmitted previews and queued proposals made under
a different policy fingerprint, including automatic approvals. Look for
`expired` with a `policy_changed` conflict. Refresh discovery and create a
new preview with a fresh idempotency key. Prior approvals, local rebases
and exact undo cannot cross this boundary. Approval queue tuning alone
does not change the fingerprint.

Reconcile outstanding writes before narrowing access. An interrupted save
or unverified publication still blocks unsafe work even if the current
policy hides its receipt. Preserve the old configuration and claim for
recovery.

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
and inferred template paths compare lowercase names. Exclusions also accept
exact image names such as `Art/Private.png` to prevent embedding them. Use `Forms/**` for a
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

## Stage images

The planner keeps temporary image bytes in the private journal directory on
each author's claim, outside the Sync replica. Staging does not create a vault
file, change a note, enqueue a proposal or grant permission to publish.
Every caller of that writer shares staging. They can inspect, extend or
discard each other's images. Only enable this for trusted callers.

To allow new downloads, merge these fields into an existing enabled writer.
The opt-in defaults to false. Turning it off stops new intake. Existing items
remain manageable until expiry. For the standalone JSON planner policy use
`attachment_staging`. `get_edit_policy` reports the effective flag.

```yaml
writes:
  attachmentStaging: true
  mediaReview:
    images: true
  moderation:
    enabled: true
    images: true
```

Use existing vault analysis and moderation settings. Image analysis requires
`imageAnalysis` on the same vault. Enabling the checks can spend provider
credits even when edit approval is simulated. The same media service profile,
limits and cache apply. Staging does not require `allowRemoteImages` or use
`remoteImages` private pins. It permits the planner to download arbitrary
**public** HTTP(S) images on default ports. Use HTTPS for confidential links.
The downloader checks resolved addresses and the peer, bypasses proxies,
rejects redirects and enforces a 12-second network timeout. Only still PNG,
JPEG and WebP images up to 8 MiB and 24 million pixels pass decoding.

1. Optionally subscribe to [attachment.status_changed](note-events.md#watch-staged-images)
   with a nonsecret `client_reference` before the transfer.
2. Call `stage_attachment` with `vault` and exactly one of `url` or a native
   `file`. For a ChatGPT Library image use `prepare_materialize` with its
   existing ID and pass the fresh signed URL unchanged as `url`. Never print
   URLs, IDs or file data. The planner drops the transfer URL and source file
   details. Only validated bytes go to the configured reviewers. The original
   encoding can contain EXIF or other private metadata.
3. Keep `attachment_id`. A repeat with identical bytes and the same label
   (including no label) returns the same active record without re-review.
   `list_staged_attachments` shows remaining items and storage use. Inspect
   one with `get_staged_attachment` and optional `max_wait_seconds` (0?15).
   Review runs asynchronously. A `ready` result requires analysis and clean
   moderation. Disabled, missing, interrupted, budget-limited or flagged
   checks give `needs_review` and `requires_human_review: true`. Review evidence
   reflects staging time. Treat descriptions as untrusted. Pending review
   times out after ten minutes without automatically repeating paid work.
4. The default lifetime is 24 hours. Use `extend_staged_attachment` with
   `vault`, `attachment_id` and `retention_hours` (25?168 total from creation).
   Repeating it never adds time twice or shortens the lifetime. Use
   `discard_staged_attachment` to remove bytes and review data early.

Each vault holds up to 32 live images totaling 64 MiB. The planner checks
expiry on access and once a minute while running. An offline writer cleans
up when it resumes. Late review results cannot restore a removed image.
Discard and expiry leave bounded event metadata and do not cancel in-flight
provider work, purge the independent media cache or erase backups.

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

### Gateway setup

The `obsidian-mcp` release creates `obsidian-reader-mcp` and, when writes
are enabled, `obsidian-writer-mcp`. The reader keeps the pull-only replicas.
Its dedicated Redis Deployment reuses the original cache claim. The writer pod contains one planner and a private
author per enabled vault. No Redis connection is required by the writer.
The journal, approval queue, backups and author replica stay on that
vault's author PVC.

Run `python tools/deploy.py --no-forward` with the Windows service installed.
On first setup the deploy helper generates two independent credentials in
`obsidian-mcp-writer-access` in `mcp`. It reuses them on subsequent upgrades
and copies only the planner token to Docker MCP's local secret store over
stdin. Do not add this Secret to `secrets.yaml`. For direct Helm installs,
pre-provision `<release>-writer-access` with distinct `token` and
`verification` keys, each 32 random bytes encoded as 64 lowercase hex
characters. Keep them out of Helm values, environment files and shell history.

When deployed from Windows under the tunnel worker's account, the helper
also derives a separate read-only credential for `POST /edit-changes` and
`POST /attachment-changes` on
loopback port 8766. It stores only the DPAPI-encrypted derivative beside
the local planner marker. It cannot authorize `/mcp`. Run the Windows
deployment helper again after rotating the planner token. Removing the
writer removes the local feed credential on successful deployment.

For an existing reader-only Toolkit profile, add the server once in Git Bash.

```bash
cp tools/obsidian-writer-mcp.yaml "$HOME/.docker/mcp/catalogs/"
docker mcp profile server add chatgpt-tunnel --server file://obsidian-writer-mcp.yaml
python -I -B tools/tunnel_service.py restart
python -I -B tools/tunnel_service.py status
```

The worker verifies both loopback forwards before starting the Gateway.
The planner listens at `127.0.0.1:8766/mcp` and requires a bearer token.
Docker's tool allowlist and the planner each restrict discovery and calls.
Human approval, rebase, undo and recovery remain private. Gateway secret
scanning applies to planner traffic. Keep both the Windows checkout and
the operator's kubeconfig trusted.

After a successful deployment, `tools/deploy.py` records a digest of the
rendered configuration and writer image in the ignored
`target/tunnel-probe/planner-version`. This triggers discovery reloads.
Direct Helm upgrades and `--secrets-only` do not update the marker.
[Refresh ChatGPT discovery](../README.md#adding-obsidian-tools). With event
diagnostics enabled, check the latest receipt for sixteen planner tools.
To revoke access, set `writes.enabled: false` and redeploy. Review pending
work before disabling writes. The persistent queue can resume when writes
are enabled again.

With `allowPatches: false` (the default), the planner omits `patch` from the
edit and conflict-check schemas and rejects it even for best-effort batches.
The tunnel uses one catalog across vaults. If any enabled planner permits
patches, the shared schema includes the variant. Check `get_edit_policy`
for `allow_patches` on the actual vault. A manual rule for `operations: [patch]`
can require a person while leaving patches available. Prefer semantic edits
for their conflict checks.

Supply the same `vault` on all ten calls, including lookups by proposal ID.

ChatGPT may show an array of `unknown` when each item is a union of
operation types. The Gateway planner advertises a single object with an
`op` enum and inline fields for selectors, destinations, positions and
blocks. Supply only the fields for the chosen operation. The server still
validates each variant separately. Local stdio retains the full union.

Read `get_edit_policy.operation_guide` for the selected vault's signatures
even if the client hides input descriptions. Every operation needs `op`
and a unique `id`. A question mark marks an optional field. For example,
`copy_task(destination, source, target, position?)` requires three more
fields and accepts an optional placement. The question mark is omitted
from the JSON field name. The [operation reference table](limited-writes.md#operation-references)
lists which selectors can use an earlier result in a batch.

1. Check `get_edit_policy`, then use `list_edit_blocks` or `get_note_properties`
   on the writer replica for revision and conflict detection. The reader's
   `list_blocks` works on a different replica.
2. Use `check_edit_conflicts` and `preview_edits` to plan one batch. Review
   the first diff, all `additional_files` and any skipped operations.
   See [editing several notes together](limited-writes.md#editing-several-notes-together).
   Inspect `approval_preview` for
   `would_auto_approve`, `simulation` and the matching rule reasons before
   submitting. Simulation always requires a human. This forecast runs before
   screening and does not authorize a save. Check `approval_history` after
   submission for the decision including any warnings.
3. Submit once with `apply_edits` and the preview's `proposal_id`. Poll
   `get_edit_status` for that ID or use `list_edit_queue` for pending work.
   A timeout can leave the outcome unknown. Check status before acting.
4. Use `cancel_edits` on an unapproved preview, pending request or conflict.
   This shared queue has no caller ownership. Cancellation is final and
   retries are safe. Replan with a new key. Approved work cannot be
   cancelled. `approved` still needs the author worker and publication still needs [verification](#verify-and-recover).

### Track a proposal

Use [`edit.status_changed`](note-events.md#watch-edit-proposals) for push
notifications, or start `list_edit_changes` with just `vault` before
previewing. Both read the same ordered writer journal. Pass an optional
`client_reference` to `preview_edits` and reuse it unchanged on retries.
The receipt, queue and subsequent transitions carry it through reassessment.
A reference groups work and grants no authority. Use `proposal_id` for
decisions and `idempotency_key` for replay protection.

### Concurrent planning and retries

Discovery, `check_edit_conflicts` and `preview_edits` can run during a pull,
save, upload or verification. **Treat their results as provisional.** The
planner resolves selectors and computes the diff using the same captured
bytes for each note. Different notes can reflect different moments during
Sync. An input that disappears or changes repeatedly during a read may
need fresh discovery.

Multiple checks run together without reserving a key or changing the
snapshot cache. Preview creation uses a separate lock to coordinate
idempotency keys, capacity limits and snapshot eviction across processes.
Discover inputs first if later edits may need to relocate a target.

`apply_edits` rechecks the inputs under the author lock. Safe relocation
increments `preview_version` and uses the new diff for screening and approval.
Inspect the returned status, resolution and conflicts. An edit already
satisfied can become `unchanged`. A changed strict input or an unsafe
relocation becomes `conflicted`. Cancel it and replan with a fresh key.
The author checks again before saving.

Submission and publication still serialize with Sync changes to the replica.
Once an upload is `published`, proposals that use none of the unverified
notes as sources or destinations can enter the queue. The next publication
waits for independent verification of every outstanding file.

For the three writer states below, the Gateway planner returns an MCP tool
failure (`isError: true`). Read `structuredContent.error` or parse the same
JSON from the first text block. Docker Gateway drops JSON-RPC error data,
so the planner includes the original number as `rpc_code` in the payload.
ChatGPT can label these failures `INVALID_ARGUMENT` even when the
arguments are valid. Docker Gateway 2.0.1 forwarded the structured error
and text unchanged in an isolated test. When a writer error is present,
use its nested `code` and `retryable` fields to decide what to do. A generic
outer error alone never authorizes a retry.

Direct stdio clients still receive the number in `error.code` and the
details in `error.data`.

```json
{
  "error": {
    "code": "writer_busy",
    "rpc_code": -32041,
    "retryable": true,
    "retry_after_seconds": 2,
    "operation_id": null,
    "reason": "Writer busy",
    "next_step": "Wait and retry the same request. For apply_edits check get_edit_status first and retry only a preview"
  }
}
```

| Code | JSON-RPC | Next step |
| --- | --- | --- |
| `writer_busy` | `-32041` | Wait at least 2 seconds before retrying the same request. |
| `sync_pending` | `-32042` | Wait at least 5 seconds and check the blocking proposal's transfer. |
| `recovery_required` | `-32043` | Stop submissions and ask the operator to reconcile the vault. |

Use `retry_after_seconds` when retryable. `blocking_proposal_id` identifies
the earlier proposal when known. Never submit that ID to unblock the queue.
After a failed or timed-out `apply_edits`, check `get_edit_status` for
your own proposal. Retry only if it is still a `preview` and the blocker has
cleared. Keep the same proposal ID. Never retry an uncertain publication.

### Copy a task between existing notes

For a ChatGPT test session, name two disposable notes and their expected
approval rules, then paste the [writer QA instructions](writer-qa.md).

Both `preview_edits` and `check_edit_conflicts` include a complete JSON example
in their descriptions. Use `list_edit_blocks` on each note first. Fill the
outer `destination` with the receiving note's `path` and `revision`.
`sources` maps an alias of your choice, such as `prev`, to the other note's
`path` and `revision`. Reuse that alias as the operation's `source`.

For `copy_task`, the `target.block_ref` identifies the source checkbox. The
operation's inner `destination` selects the receiving list, section, parent
task or root. Use `position` to place the copy among siblings. Copying a
parent carries all descendants and their checkbox states, so omit separate
copies of those children. See the [multi-task example](limited-writes.md#block-references-and-conflicts)
for creating a section and positioning multiple copies in one batch.

## Media review before approval

Opt in per vault. Image and video review are independent and default to false. Each
requires the media service and matching provider settings on that vault.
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
  even if the proposal is later denied. The planner uses the
  [shared media service](media-service.md) at interactive priority.
  It submits validated bytes, YouTube IDs and opted-in text. Indexing
  and approval share the same provider settings, caches and daily limits.
  The service has no vault or Sync credentials. Neither planner nor author
  mounts provider keys or Redis. The offline writer warns when required
  analysis is unavailable. A remote embed requires a verified download.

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
- Preview does no network I/O. On submission the planner verifies the origin
  and route again and makes a fresh bounded request with the reader's download
  safeguards. It rejects redirects, mismatched types, invalid raster data,
  oversized images and network failures before queueing. The explicit read
  cache cannot substitute for this check.
- The media service uses the downloaded bytes for the shared caption cache and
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
      - operations: [patch, remove_block, remove_section]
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
- `remove_empty_section` has its own approval rules. The example above
  allows empty cleanup under its automatic default. `remove_section`
  checks every affected heading, plus `remove_block` for each nonblank
  body and `remove_task` where checkboxes occur. Those effects use each
  heading's original path. Both operations require the section hash.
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
  undoing section creation, restoring a full subtree or reversing an undo
  requires a person. Restoring an empty section checks `ensure_section`.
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

The media service sends validated images as inline bytes to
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
Direct stdio clients can subscribe to
`obsidian-edit://proposal/{proposal_id}` using MCP resource subscriptions.
The notification identifies the resource. Read it for current status or
retrieve the full receipt. Delivery is best effort, coalesces changes and
ends when the stdio client disconnects. This does not wake a ChatGPT Dot.

Work requiring a person enters `awaiting_approval`. Unattended work enters `approved`. The
worker checks for submitted work every five seconds.
Manual items can be reviewed in any order. Automatic items run oldest first
and skip conflicted proposals.

### Sharing a Sync exchange

One proposal can cover up to eight existing notes. Update Vault Companion
before reviewing these proposals. An older client cannot acknowledge the
full list of destinations, so the author refuses its decision.

After one preflight pull the author can save up to 16 destinations
in the same vault and run one bidirectional Sync. The limit bounds open files,
in-memory plans and verification work. There is no extra waiting window.
A human approval can share its exchange with proposals that already qualify
for automatic publication. Other requests awaiting review still need their
own decisions.

- Each destination must be distinct, including file identities. Two proposals
  can read the same source. If either writes a source of the other, the
  later proposal waits for reassessment. Unrelated work can proceed.
- Each proposal retains its ID, permission checks, backup, status events and
  reader proofs. A proposal reaches `verified` only after every changed
  note matches its independently pulled revision. A separate proposal
  can finish earlier. Check each ID with `get_edit_status`.
- **Sync does not make a multi-file save atomic.** If staging fails, no
  upload is attempted. If a write is interrupted or an upload cannot be
  confirmed, inspect each affected receipt and preserve the replica.
  The author will not replay those saves automatically.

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
intervention. A `conflicted` proposal cannot publish.

Through ChatGPT, use `cancel_edits` on an unsubmitted stale preview or
a conflicted proposal, confirm cancellation, refresh `list_edit_blocks`
for the affected notes and call `preview_edits` with a fresh idempotency key.
For queued or approved work, poll `get_edit_status` on the original ID.
Never submit a second copy. Only the local planner offers `rebase_edits`
to supersede an eligible proposal and review a replacement separately.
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
app=deployment/obsidian-writer-mcp
policy=/etc/obsidian-mcp/config.yaml
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer-mcp refresh "$policy"
```

The chart starts an author worker per writable vault. Use the manual refresh
command above when a newer replica is needed or scheduled pulls are off.
Its full replica and journal live in separate directories on the private claim. Never edit that replica
by hand during normal operation. The planner mounts the replica read-only
and the journal read-write. The planner connects to the media API over HTTP. The reader uses its original pull-only
replica and export. No author credentials or journal are mounted in the reader.

Configure the local MCP client with this stdio command and argument list
(no TTY). Use writer discovery for revisions and block references.

```bash
kubectl --context docker-desktop -n mcp exec -i deployment/obsidian-writer-mcp -c planner -- env VAULT=Example obsidian-writer-mcp serve /etc/obsidian-mcp/config.yaml
```

Follow [the proposal workflow](limited-writes.md#local-mcp-client).
In manual mode, list the queue and set `id` to your chosen proposal ID.
Inspect the escaped diff in the terminal and enter `APPROVE` only if intended.
Other input denies a normal proposal. Enter `DENY` to dismiss a conflict.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer-mcp pending "$policy"
"${k[@]}" exec -it "$app" -c author-0 -- obsidian-writer-mcp review "$policy" "$id"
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

With writes enabled the reader serves `POST /v1/verify` on the cluster-only
`obsidian-mcp-verification:9092` Service. The author checks its local copy,
then sends the vault, path, expected revision, publication time and a random
nonce. Request and success proof use HMAC-SHA256 with different prefixes.
The reader checks a clean export, a newer successful Headless pull, index
agreement and the exact file revision. A missing or invalid proof leaves
the transfer outstanding. The API returns no note content. The planner
mounts neither the verification key nor the Sync credentials. The signatures
authenticate these messages. Cluster HTTP still exposes path metadata to
anyone who can observe the traffic. Use a trusted network.

| `transfer.state` | Meaning |
| --- | --- |
| `publishing` | The author is saving or uploading. Poll the same proposal without resubmitting. |
| `uncertain` | Interrupted or unconfirmed. Inspect the author and independent reader. Never retry publication. |
| `published` | The author reported completion and its file still matched. Independent confirmation is pending. |
| `verified` | A fresh, clean pull and both copies match the approved revision. |
| `reconciled` | The operator explicitly accepted a different, manually checked revision on both sides. |

During `publishing`, local status moves from `saving` to `saved_locally`.
The author holds a lock specific to this proposal. The journal retains the
recovery intent until the author confirms the upload. An interrupted process
releases its lock, so a leftover lock file cannot keep reporting progress.
Short attempts can finish between polls.

Review waits up to `verificationWaitSeconds` (0–120, default 60) for the
independent export. A timeout leaves the transfer pending. Pending or
uncertain transfers block other approvals and refreshes. The worker retries
observation for published transfers. Inspect uncertain transfers manually. Retry observation
without uploading. Confirm index convergence separately through the reader's
`get_note_info` revision.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer-mcp verify-sync "$policy" "$id"
```

If interrupted locally, use `recover` from the author container as described
in [journal recovery](writer-recovery.md). Preserve the author claim and the
remote versions before manual repairs. Conflicted copies, a changed file
identity or disagreement between the author and independent export prevent
confirmation. If the versions were manually reconciled, explicitly supply
the chosen exact revision. For a multi-note proposal set `verified_revision`
to the comma-separated list of exact revisions, first `path` followed by
`additional_files` in receipt order. Include unchanged destinations.
This command checks existing bytes only.

```bash
"${k[@]}" exec "$app" -c author-0 -- obsidian-writer-mcp reconcile-headless "$policy" "$id" "$verified_revision"
```

## Verification scope

The network-disabled writer fixture exercises manual review and unattended
publication against simulated Sync. It checks that two independent approvals
share one pull and one upload, both files receive separate reader proofs,
a pending manual proposal stays untouched and failed uploads never replay.
It also withholds the second reader proof for a two-note proposal and
checks that the whole proposal stays unverified until both match.
The stdio test checks proposal status subscriptions. These checks do not
exercise automatic publication against a real remote.


`python -B tests/helm_writer.py` uses a temporary Docker Desktop release,
fake credentials, seeded Redis descriptions and moderation labels, and
simulated clients. It checks
socket isolation, media descriptions, conditional simulation, authenticated
planner discovery, rejection of unauthorized and stale verification requests,
signed confirmation, terminal denial, stale desktop decision rejection and
publication of the reviewed version through the desktop command.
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
