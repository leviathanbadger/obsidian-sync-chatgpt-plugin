# Limited writes for Obsidian

**Disabled by default.** Use the [Headless author pilot](headless-writer.md)
for reviewed Sync publication or the offline fixture below.
A proposal can edit up to eight existing Markdown notes in the same vault
with one approval. Read-only source notes stay unchanged.
Reject a missing destination even in a folder with
no known template. File creation, renaming, deletion and restore are out
of scope.

## Who decides what to edit

The agent uses the user's instructions and context to select tasks, choose
the destination, set priorities and specify any changes to text, dates or
status. The writer validates those explicit operations, previews their
combined effect and applies only the approved edits.

Daily rollover is one reason an agent might submit a batch. All scheduling
and rollover decisions belong to the agent. The writer never selects tasks
based on completion status, infers the next workday or generates follow-up
tasks. An agent can request an exact subtree copy with `copy_task` or supply
new task content with `create_task`.

## Try the offline writer

This local prototype is for synthetic Markdown files in an isolated, single-user
directory. Keep it outside any vault, Sync client, file watcher or other editor.
The writer refuses workspaces inside a directory containing `.obsidian`.
Use a separate, trusted, private state directory for each policy. Records
contain request text, preview diffs and recovery copies. Keep them out of
source control and outside the workspace.

Run this example from the repository root in Bash. It creates a temporary
fixture, queues a batch, then asks for approval in the terminal. On Windows
use Git Bash with a native terminal or WSL with its own Rust build.

```bash
cargo build --locked -p obsidian-writer-mcp
writer="$PWD/target/debug/obsidian-writer-mcp"
work=$(mktemp -d)
(
  cd "$work" || exit 1
  mkdir notes private
  printf '## Tasks\n- [ ] Check tickets\n' > notes/List.md
  cat > policy.json <<'JSON'
{
  "vault": "example",
  "root": "notes",
  "state": "private",
  "destinations": ["List.md"],
  "sources": [],
  "heading_levels": [2, 3, 4, 5, 6],
  "allow_offline_writes": true
}
JSON
  "$writer" blocks policy.json List.md > blocks.json || exit 1
  read -r rev group ticket < <(python -c '
import json
with open("blocks.json") as f:
    page = json.load(f)
print(page["revision"], *(b["block_ref"] for b in page["blocks"] if b["kind"] in ("list", "task")))
' | tr -d '\r') || exit 1
  id=$("$writer" queue policy.json <<JSON
{
  "vault": "example",
  "idempotency_key": "packing-1",
  "destination": {"path": "List.md", "revision": "$rev"},
  "operations": [
    {"op": "create_task", "id": "pack", "destination": {"kind": "list", "block_ref": "$group"},
     "text": "Pack", "position": {"kind": "first"}},
    {"op": "create_task", "id": "bag", "destination": {"kind": "task", "operation_ref": "pack"}, "text": "Bring bag"},
    {"op": "update_task", "id": "tickets", "target": {"block_ref": "$ticket"}, "expected_marker": " ", "marker": "x"}
  ]
}
JSON
  ) || exit 1
  "$writer" review policy.json "$id"
  cat notes/List.md
)
```

Type `APPROVE` only after verifying the escaped changes and destination.
Other input, EOF or redirected terminal streams deny the request. In manual mode only
the `review` command can save. The policy defaults to preview-only. Paths
in the policy resolve from the working directory. The offline policy uses the
same [path patterns and exclusions](headless-writer.md#path-policy) as Headless.
It uses snake_case fields and prohibits actual vaults. Destinations can also
serve as sources for edits to a different note.

### Local MCP client

Start `obsidian-writer-mcp serve POLICY.json` over stdio from the same working
directory. Give only trusted local clients the process handles. Check
`get_edit_policy` for the vault and optional path before planning. Use
`list_blocks` or `get_note_properties` on the writer for each note you plan to use. The block discovery command
`obsidian-writer-mcp blocks POLICY.json List.md` prints one JSON page per line.

1. `preview_edits` accepts the [batch contract](#batch-contract). It records
   a private proposal with the exact byte replacement, revisions, operation
   outcomes and resulting lines. No note changes.
2. `apply_edits` submits a proposal by ID. `queue` combines both steps for
   local CLI testing. See the [approval queue](headless-writer.md#approval-queue)
   for defaults, retention, ordering and automatic publication. The offline
   JSON policy accepts the same camelCase fields inside `approval`. Start
   `obsidian-writer-mcp worker POLICY.json` separately for automatic offline
   processing. It also requires `allow_offline_writes`.
3. For manual approval, in a separate local terminal run `obsidian-writer-mcp review POLICY.json ID`.
   The reviewer revalidates the policy, inputs, file identities and proposed
   bytes before saving. The MCP process needs only read access to the notes.
4. `get_edit_status` takes `proposal_id`. A retry with the same key and
   request returns the historical receipt, including `saved_locally` or
   `denied`. A different payload needs a new key. No Sync or indexing
   confirmation is available in the offline prototype.
5. Use `cancel_edits` with `proposal_id` to withdraw a preview, pending
   manual review or conflict. A cancelled ID stays cancelled. Replan with
   a new idempotency key. Approved changes cannot be withdrawn.

The prototype edits the locked existing file in place, without creating
a missing note. This is **not crash-atomic**. Unix file locks are advisory.
The executor saves a private `before-*.bak` and records `recovery_required`
before writing. Startup and `obsidian-writer-mcp recover POLICY.json` reconcile
verified versions without replaying edits. Ambiguous states block writes.
See [conflicts and recovery](writer-recovery.md) for `check_edit_conflicts`,
`rebase_edits`, `preview_undo`, journal recovery and offline Sync comparisons.

Limits include 64 operations, eight source notes, 64 KiB per normalized
request, 256 KiB and 16,384 lines per note, 4 KiB per new text field (excluding permitted image data) and
128 KiB for the combined removed and inserted bytes. The journal accepts
20 new previews per minute and 256 simultaneous unsubmitted previews. Archive the whole
fixture and journal together when finished. Use simple unordered checkboxes.
Ambiguous lists, unsupported formatting, mixed newlines, copied links,
template syntax and active embeds can cause an edit to be rejected.

The [edit planning benchmark](../benchmarks/edit-planning/README.md) measures
conflict detection, stale references and repeated parsing on synthetic notes.
Larger batches are exercised only inside the benchmark.

## Protected content and image embeds

Every plan compares protected rows by stable identity, order and exact text.
A shift caused by unrelated edits is fine. Inserting into a protected region,
replacing a checkbox inside one or changing which rows are protected fails.
This covers template expressions (`<% ... %>` and `{{ ... }}`), Obsidian comments,
code including Dataview, math, HTML, reference definitions, unsafe links and
unsupported embeds. These checks apply to grouped edits, task copies, rebases,
final cleanup and publication in all approval modes. Undo compares protected
text in order and checks restored properties and images against current policy.
A best-effort operation may be skipped. A failed final check rejects the batch.
These checks cannot predict what every third-party plugin does with ordinary
text or metadata.

In task text, paragraphs or permitted patches, use a literal, single-line
`![[Assets/Map view.png|320]]` or `![Map](Assets/Map%20view.png)`. Supply
the exact vault path or a note-relative path such as `./Map.png`. A vault-root
match wins for unqualified paths. The writer does not search for a matching
basename. Exclusions, template folders, hidden files, nested vaults, symlinks
and hard links still restrict access. An image does not need a Markdown source
grant. Add a folder exclusion such as `Private/**` to deny its attachments.

Use `![Map](data:image/png;base64,...)` for small inline images. The entire
data URI is limited to 16 KiB. Each batch can introduce up to eight distinct
image targets. The note, request and preview limits still apply. Both forms
require a decodable PNG, JPEG, GIF or WebP within the reader's pixel limits.
Local files are limited to 8 MiB. The writer checks image bytes before saving.
An attachment changed since preview requires a fresh proposal. SVG, HTML
and reference-style image embeds stay blocked. Remote raster URLs require
[remote image write permission](headless-writer.md#remote-image-writes)
in addition to the origin grant. YouTube embeds require opt-in
[media review](headless-writer.md#media-review-before-approval). Review can
send validated images and YouTube IDs to paid providers at submission time,
before a human approves. Once synced, the reader's usual analysis settings apply.

## Keep the reader read-only

The [Gateway launcher](../tools/toolkit_gateway.py) publishes `obsidian-mcp:*`.
The reader HTTP listener is unauthenticated. Leave write handlers and Sync
controls out of the reader. Keep vault mounts read-only, replicas pull-only
and credentials and plugin code outside the reader.

The `obsidian-writer-mcp` Deployment serves authenticated HTTP to Docker
Gateway. Direct operator access over stdio remains available through
Kubernetes exec. The [Gateway planner](headless-writer.md#tunnel-access) offers ten
tools per enabled vault. Use `list_edit_blocks` there for writer discovery.
The dedicated author owns the isolated writable replica, serializes Sync
and edits, and defaults to human approval of the planned operations. Never grant
agents general exec access. A paired desktop companion using Obsidian's
[Vault API](https://docs.obsidian.md/Plugins/Vault) remains a future option.
Never run Headless against the desktop directory.

## Delivery order

The offline planner implements W0 through W8. W9 adds operator-reviewed
Headless publication. The unauthenticated reader has no write tools.

| Stage | Scope | Required evidence |
| --- | --- | --- |
| W0 | Local `preview_edits` on fixtures, including task order and subtree copies. | Exact escaped diff, resulting tree, operation outcomes, expiry and no writes. |
| W1 | Approved `create_task`, `copy_task` and `update_task` batches in existing sections, including empty ones. Include checkbox changes and sibling reordering. | One destination, all-or-nothing validation, durable retries and conflict recovery. |
| W2 | Explicit `ensure_section` and independent best-effort edits. | Confirm inferred heading levels, dependency handling and the exact accepted subset. |
| W3 | Move between parents or sections and remove task trees. | Verify full affected spans, indentation, descendants and unaffected neighbors. |
| W4 | Opt-in [exact body patches](#exact-body-patches) alongside task operations. | Require exact original lines, reject overlapping ranges and protect structured content. |
| W5 | [Position, move and rename sections](#heading-selection-and-creation). | Preserve the complete subtree and verify the resulting heading hierarchy. |
| W6 | [Edit paragraphs and checkbox lists](#paragraphs-and-task-lists). | Verify block boundaries, native IDs, sibling order, nested tasks and explicit confirmation of deleted prose. |
| W7 | [Edit properties, tags and aliases](#properties-tags-and-aliases). | Validate typed values, preserve unrelated YAML and the Markdown body, and refuse stale field changes. |
| W8 | [Conflict reporting, semantic rebase, recovery, undo and offline Sync comparisons](writer-recovery.md). | Recheck identities, approvals and exact revisions. Keep divergent saves blocked. |
| W9 | [Dedicated Headless author](headless-writer.md). | One pull and upload per group of independent approvals, per-file verification and a durable stop on uncertainty. |
| W10 | [Multiple destinations](#editing-several-notes-together). | One decision, coordinated local save and reader confirmation for every changed destination. |

## Batch contract

Use the same request for one task or many. Pin every input by vault, path
and content revision. The agent supplies exact paths, which stay fixed
through approval. Resolve all selectors against the original full
Markdown, including tasks omitted by pagination or filters. Give each
operation a unique ID so later operations can reference newly planned items.
Never use a result row number or task text as identity.

### Editing several notes together

Use the same arguments with `check_edit_conflicts` and `preview_edits`.
Read each destination with `list_edit_blocks` first and replace the revision
placeholders below. This proposal tags two notes in one review.

```json
{
  "vault": "Example",
  "idempotency_key": "review-project-42",
  "destination": {"path": "Plan.md", "revision": "PLAN_REV"},
  "operations": [
    {"op": "add_tag", "id": "plan", "tag": "review"},
    {"op": "add_tag", "id": "log", "tag": "review", "path": "Log.md", "revision": "LOG_REV"},
    {"op": "add_tag", "id": "followup", "tag": "next", "path": "Log.md"}
  ]
}
```

- The proposal's `destination` supplies the default path and revision.
  Without it, put `path` on every operation. Pin each distinct path once
  with `revision`. Repeated revisions must agree. An operation's nested
  `destination` still selects a location **within** that note.
- The 64-operation and 64 KiB limits apply to the entire request.
  IDs must be unique across notes. Operations within each file keep their
  original order. Selectors and `operation_ref` stay in that file. A
  `copy_task` source must be read-only throughout the proposal.
- Inspect `path` and `preview` for the first operation's note and every
  `additional_files` entry in order of first use. Each contains its own
  diff, outcomes, conflicts and screening results. One `proposal_id`,
  `preview_version`, approval decision, cancellation and transfer cover
  the set. The strictest applicable approval action wins.
- Check permissions on every destination. Use the default failure policy
  when the changes depend on each other. File creation and new attachments
  are outside this API.

### Block references and conflicts

Discover a note through the offline writer's `list_blocks`. Each response
contains the revision and structural blocks in source order. Filter by `kind`
or `parent_ref` and page using `next_offset` and that revision. Each section
owns its direct lists. Each list owns its direct tasks. A nested list has
the parent checkbox as its parent. Prose separates lists under one heading.

- Select an existing `target` by `block_ref` from that note and revision,
  a unique native `block_id` with optional caret, or a unique `content_hash`
  of the required kind. Include a hash alongside a reference or ID to require
  unchanged content including descendants. `remove_task` always requires it.
- A change to `x` or `X` on a task marked `🏁 delete` or
  `[onCompletion:: delete]` compiles to `remove_task`. Check
  `list_tasks.delete_on_completion`, supply `expected_marker` and confirm
  `target.content_hash`. The writer removes the item including any continuation
  lines. Move or remove all subtasks first, even completed ones. A replacement
  body in the same operation cannot bypass deletion. To keep the task, remove
  the action in a separate edit before completing it. The writer rejects
  adding this action to completed tasks and creating completed tasks with it.
  It does not generate recurring follow-ups.
- Use `destination.kind` of `root`, `section`, `list` or `task`. A list carries
  its heading or parent checkbox with it. Set `position.kind` to `first`,
  `last`, `before` or `after`. For relative positions put the sibling selector
  directly inside `position`. Write operations reject legacy line selectors
  except for the raw patch fallback.
- Use [operation references](#operation-references) for earlier results in
  supported placement fields and section targets.
- `conflict_policy` defaults to `rebase_safe`. At preview only, the writer
  resolves the original occurrence against the current revision. It checks
  heading and parent identity, unique matches in both versions and ordered
  direct list membership. Extra siblings can be retained. Inserting prose
  above the first list can shift a later list without invalidating its edits.
  A move, copy, reorder or removal requires an unchanged subtree. A marker
  already set as requested can return `unchanged`. A text-only task edit
  preserves an independent marker change unless an explicit hash pins the
  entire subtree. Missing, ambiguous or
  modified targets require fresh discovery. No nearest-line fallback is used.
- `strict` rejects any stale input. `preview_only` allows inspecting a rebased
  diff but requires a fresh preview against current revisions before queuing.
  `resolution` reports the original and resolved revisions and per-selector
  locations. The queue refreshes safe proposals in place and increments
  `preview_version`. Safe relocations can retain approval unless `reapproveAfterRebase` is enabled. Use `rebase_edits`
  to reuse an eligible semantic request with fresh approval.
- Discovery retains structural fingerprints and coordinates in private
  state for up to one hour of reuse, bounded to 32 snapshots and 32 MiB.
  Active proposals pin their fingerprints beyond these limits.
  Cleanup runs on discovery and new previews. The reader uses the same
  references but cannot populate the offline writer's cache. Expired,
  evicted or missing originals block relocation. Replacing the underlying
  file can invalidate the snapshot too.

#### Operation references

`operation_ref` is the ID of an earlier successful operation in the same
batch. It must be the only selector in its object. Keep the `kind` discriminator
on a destination or position. A result must still exist, have the expected
kind and belong to the right parent for sibling placement. A skipped
operation leaves no usable reference.

| Selector accepting `operation_ref` | Operations accepting it | Required result |
| --- | --- | --- |
| `target` | `update_section`, `move_section` only | Section |
| `destination` with `kind: "section"` | `ensure_section`, `move_section`, `insert_block`, `move_block`, `create_task`, `copy_task`, `move_task` | Section |
| `destination` with `kind: "task"` or `"list"` | `create_task`, `copy_task`, `move_task` | Parent task or specific list, respectively |
| `position` with `kind: "before"` or `"after"` | `ensure_section`, `move_section` | Sibling section |
| Same relative `position` | `insert_block`, `move_block` | Sibling paragraph or list |
| Same relative `position` | `create_task`, `copy_task`, `move_task`, `update_task` | Sibling task |

`ensure_section`, `update_section` and `move_section` return the section,
including a reused heading. Section removals return no placement reference.
Creating, copying, moving or updating a task returns that task. Inserting,
moving or updating a block returns that paragraph or list. `split_list`
returns the second list and `merge_lists` the combined list. A list result
does not select its first checkbox. Deletions, property edits and patches
provide no usable placement reference. Root, first and last take no selector.

**All other targets require an original block.** This includes task and
block updates, moves and removals, both section removals, both list operations and paragraph
patches. `copy_task.target` belongs to the original source note. The
`before` field of `split_list` and the `second` and `separator` fields of
`merge_lists` also use original blocks. These fields pin the rows used for
overlap checks, change detection and deletion confirmation. Use `block_ref`,
`block_id` or a unique `content_hash`. Include the hash for deletions.
For a stale input, refresh discovery before using a section result as a
`move_section` target or as the destination section of a task operation.

Set a new paragraph's final text on `insert_block` and a new task's final
text, marker and placement on `create_task`. For example, this single
batch inserts the revised paragraph and creates a parent with a child.

```json
[
  {"op":"insert_block","id":"intro","destination":{"kind":"root"},"position":{"kind":"first"},"block":{"kind":"paragraph","text":"Revised example"}},
  {"op":"create_task","id":"parent","destination":{"kind":"root"},"text":"Family dinner"},
  {"op":"create_task","id":"child","destination":{"kind":"task","operation_ref":"parent"},"text":"Bring dessert"}
]
```

If a later change really needs the saved result, verify the first save
and discover the new revision and block before preparing a second batch.
With `best_effort`, an unsupported follow-up may be skipped while its
creation survives. Give both operations the same [`atomic_group`](#atomic-groups)
if they must succeed together. Check all outcomes before submitting.

This W2 preview copies two task trees in priority order and moves
an existing task to the front of its own list. The revisions are placeholders.

```json
{
  "vault": "example",
  "idempotency_key": "organize-errands-01",
  "failure_policy": "all_or_nothing",
  "destination": {"path": "Plans.md", "revision": "plans-rev"},
  "sources": {
    "inbox": {"path": "Inbox.md", "revision": "inbox-rev"}
  },
  "operations": [
    {"id": "errands", "op": "ensure_section", "destination": {"kind": "section", "block_ref": "b1_tasks"}, "title": "Errands"},
    {"id": "pickup", "op": "copy_task", "source": "inbox", "target": {"block_ref": "b1_pickup"},
     "destination": {"kind": "section", "operation_ref": "errands"}, "position": {"kind": "first"}},
    {"id": "return", "op": "copy_task", "source": "inbox", "target": {"block_ref": "b1_return"},
     "destination": {"kind": "section", "operation_ref": "errands"}, "position": {"kind": "after", "operation_ref": "pickup"}},
    {"id": "urgent", "op": "update_task", "target": {"block_ref": "b1_urgent"}, "position": {"kind": "first"}}
  ]
}
```

### Properties, tags and aliases

The writer checks top-level keys against each vault's `writes.allowedProperties`
(`allowed_properties` offline). Omission allows `aliases`, `tags`, `cssclasses`,
`title`, `description`, `author`, `authors`, `date`, `created`, `updated`,
`modified`, `due`, `status`, `priority`, `category`, `categories`, `project`,
`rating`, `type` and `summary`. An explicit array replaces these defaults.
Use `[]` to disable all property edits. Names are exact and case-sensitive.
Use the plural built-in keys to cover their legacy singular spellings.
Both keys of a rename require permission, as do dedicated tag and alias edits.
CSS classes must be simple class names. Remove keys that trigger local
automations or unwanted styling. Check `get_edit_policy` for the effective list.

In the offline writer, call `get_note_properties` with `vault` and `path`.
The optional `revision` pins the read. Check `invalid_yaml` and `warning`.
The response includes the raw typed `properties` map, projected `aliases`
and `effective_tags`, which combines frontmatter and inline tags. Discovery
stores fingerprints for stale previews just like `list_blocks`. Use the
returned revision with `preview_edits`. Metadata edits work with
`allow_patches` disabled and can share a batch with task and block edits.

| Operation | Fields besides `op` and `id` | Behavior |
| --- | --- | --- |
| `set_property` | `key`, `value` | Create or replace a top-level field using a JSON value. A missing frontmatter section is created in the existing note. Null is a value. |
| `remove_property` | `key` | Delete the entire field if present. |
| `rename_property` | `key`, `new_key` | Preserve the YAML value and reject collisions. |
| `add_property_value` | `key`, `value` | Append a unique list item. Missing or null fields become lists. |
| `remove_property_value` | `key`, `value` | Remove all exact typed matches. The number `42` and the string `"42"` differ. |
| `add_tag`, `remove_tag` | `tag` | Match a frontmatter tag using the reader's Unicode normalization, ignoring case and an optional leading `#`. |
| `rename_tag` | `tag`, `new_tag` | Rename an exact tag in this note only. Subtags are independent. |
| `add_alias`, `remove_alias` | `alias` | Add a unique note alias or remove matching aliases. Matching is case sensitive. |
| `rename_alias` | `alias`, `new_alias` | Rename an alias in this note. Links elsewhere stay unchanged. |

When the writer creates frontmatter, removing the last property also
removes the bare `---` delimiters. This works within a batch and across
writer saves. A private journal stamp ties the last saved revision to
the vault, path and file identity. The writer adds no bookkeeping to the
note. Existing headers, comments and extra lines are preserved. A changed
revision, file replacement, missing stamp or exact undo leaves ownership
unconfirmed, so the writer keeps the delimiters. Pre-upgrade saves have
no stamp. An empty list or a null value is still a property.

Example operations for one preview and one approval follow.

```json
[
  {"id":"status","op":"set_property","key":"reviewed","value":true},
  {"id":"priority","op":"set_property","key":"priority","value":2},
  {"id":"owner","op":"add_property_value","key":"owners","value":"Team A"},
  {"id":"classify","op":"add_tag","tag":"planning/active"},
  {"id":"retire","op":"remove_tag","tag":"planning/draft"},
  {"id":"name","op":"add_alias","alias":"Launch plan"}
]
```

Property names are exact top-level keys. A dot in a key is literal.
Use the dedicated operations for individual tags and aliases. They retain
the existing plural or singular key (`tags`/`tag`, `aliases`/`alias`) and
prefer the plural for new fields. They reject ambiguous pairs. Editing a
scalar collection can convert it to a list. Removing the last item leaves
an empty list. Use `remove_property` to delete the key. Tag operations leave
inline hashtags in prose, code and tasks untouched, so a removed tag can
still appear in `effective_tags`.

The writer preserves the Markdown body byte for byte and edits only the
selected YAML fields. It keeps comments and existing block-list formatting
where possible. Changed values can be re-quoted or rendered as flow lists.
Invalid or oversized YAML, unsupported layouts such as a flow mapping at
the document root, unsafe markup and changes that would alter another
field are rejected. The complete result is parsed using the reader's
limits before each operation is accepted.

Operations run in request order. With `rebase_safe`, edits can follow body
changes or unrelated property updates. A set or removal already satisfied
can return unchanged. Adding a list item, tag or alias can retain concurrent
appends if the original array remains an exact prefix. Other concurrent
changes to the target, either end of a rename or an alternate spelling
block the operation. With `best_effort`, check skipped operations in the
receipt. See [approval and relocation](headless-writer.md#approval-queue) for version checks.

### Paragraphs and task lists

Use `list_blocks` to identify direct paragraphs and checkbox lists in an
existing note. Select the original blocks using `block_ref`, `block_id`
or `content_hash`. Positions use `first`, `last`, `before` or `after`.
A `root` destination means the body before the first heading. A `section`
destination means its direct contents, ending before its first subsection.
Relative anchors must be paragraphs or lists in that same destination.
Use `operation_ref` as an anchor for a previous block result or as a
`list` destination for subsequent task operations.

| Operation | Required inputs and behavior |
| --- | --- |
| `insert_block` | Supply `destination` and `block`. Use `kind: "paragraph"` with `text` or `kind: "list"` with 1–64 `tasks`, each with `text` and an optional checkbox `marker`. Position defaults to last. |
| `update_block` | Supply a paragraph `target` and replacement `text`. An inline native ID is preserved automatically. |
| `move_block` | Supply a paragraph or entire list `target` and a `destination`, optionally with `position`. Subtasks and continuation lines travel with their list. |
| `remove_block` | Supply a paragraph or list `target` including its `content_hash`. A list removal deletes the entire subtree. |
| `split_list` | Supply a list `target` and a `before` selector for any direct task except the first. Optional `text` creates an intervening paragraph. Without text, the second list uses a different bullet. The result identifies the second list. |
| `merge_lists` | Supply `target` and `second` in source order under the same heading. Only whitespace may separate them unless `separator` selects one intervening paragraph and includes its `content_hash` to confirm deletion. The result identifies the combined list. |

For example, add a priority group to an existing section and append a task
to the new list in one preview. Replace the example reference with the
section's `block_ref`. Repeat the paragraph and list pair with distinct IDs
to create additional groups.

```json
[
  {"id":"intro","op":"insert_block",
   "destination":{"kind":"section","block_ref":"b1_tasks"},
   "block":{"kind":"paragraph","text":"These items can wait until next week."}},
  {"id":"later","op":"insert_block",
   "destination":{"kind":"section","block_ref":"b1_tasks"},
   "position":{"kind":"after","operation_ref":"intro"},
   "block":{"kind":"list","tasks":[{"text":"Check the calendar"}]}},
  {"id":"extra","op":"create_task","text":"Pick a date",
   "destination":{"kind":"list","operation_ref":"later"}}
]
```

Paragraph text allows soft line breaks within one paragraph, up to 4096
bytes excluding permitted image data. Omit the native ID from replacement text. Use task operations for
individual checkboxes and nested lists. Whole-list edits support direct
unordered task lists under the root or a section. Inserting or moving a
list beside another can change its outer bullets to keep both groups
distinct. Merging normalizes direct bullets to the first list's style.
Nested checkbox markers and indentation stay intact.

The writer reparses every operation and checks the resulting groups by
stable row identity. It rejects accidental list merges, detached standalone
IDs, protected Markdown, executable content, changed targets and overlapping
edits. For example, deleting a paragraph that would join two lists requires
`merge_lists` with explicit separator confirmation. These operations work
under the offline writer's normal approval policy with `allow_patches` off.

### Exact body patches

**Prefer task, section and block operations whenever possible.** Use `patch` as a
last resort for prose that those operations cannot express. A patch cannot
resolve a conflict by task identity, heading or surrounding meaning. It
never searches for a similar passage or retries at a different location.

To opt in, add `"allow_patches": true` to the offline writer policy and use
a fresh private state directory for that policy. It defaults to false even
when `allow_offline_writes` is enabled. A policy denial blocks the entire
batch, including under `best_effort`. Patches follow the same preview,
human approval, backup and replay rules as task edits.

For example, this operation replaces one line of prose with two. Put it
in the `operations` array alongside any independent task edits.

```json
{
  "id": "clarify",
  "op": "patch",
  "target": {"block_ref": "b1_paragraph"},
  "line_offset": 0,
  "old_lines": ["Meet at the station."],
  "new_lines": ["Meet at the station's east entrance.", "Bring the printed tickets."]
}
```

- Use optional zero-based `line_offset` within the targeted paragraph.
  For raw patches spanning blocks use one-based `start_line` alone.
  Supply 1–128
  consecutive whole lines in `old_lines`, including indentation and trailing
  spaces. Omit line endings and the file's UTF-8 signature. Use `""` for a
  blank line. Each line is limited to 4 KiB excluding permitted image data.
- Supply up to 128 replacement lines. Use `[]` to delete the selection.
  To insert, repeat an existing anchor line in the replacement and add
  the new lines beside it. The writer preserves LF or CRLF and reports
  the first resulting line, or null for deletion.
- Keep patches clear of frontmatter, headings, task trees, block IDs,
  executable markup, comments, unsupported embeds and code. The writer reparses the
  result to check that surrounding structure stays intact.
- On a mismatch, reread the note and prepare a new preview with a fresh
  key. A stale destination always blocks that patch. With `best_effort`, an
  exact-text mismatch skips that operation and overlapping edits skip
  both sides. Check the returned outcomes before requesting approval.

### Task placement and priority

Select a direct list with `"destination": {"kind": "list", "block_ref": "b1_group"}`.
An update inherits its current list. A section, root or task destination
requires an unambiguous list or a sibling anchor. With no existing list, start one
at a safe boundary in the section's direct content before any subsection,
or below the selected parent. Here `first` and `last` are equivalent.

| `position.kind` | Meaning within that list |
| --- | --- |
| `first` | Before the first direct task. |
| `last` | After the last direct task and its entire subtree. |
| `before` | Immediately before the sibling selected by block or operation reference. |
| `after` | Immediately after that sibling's full subtree. |

Omitting `position` appends a new or copied task and preserves an updated
task's position. Allow an update with only a position. Require exactly one
anchor for relative placement and none for first or last.

For example, suppose line 8 is “Pack”, lines 9–11 are its subtasks and
line 12 is “Check tickets”. Moving line 12 before line 8 makes it the new
first task without changing its status. Moving it after line 8 is a no-op
because “Check tickets” already follows the entire “Pack” subtree.

```json
{"id": "prioritize", "op": "update_task", "target": {"block_ref": "b1_tickets"},
 "position": {"kind": "before", "block_ref": "b1_pack"}}
```

Plan the final sibling order before changing bytes. Preserve request order
for insertions at the same gap, including repeated `first` and `after`.
Reject self-placement, cycles, anchors outside the list, ambiguous boundaries
and anchors that are themselves removed or relocated by another operation.
An earlier insertion can serve as an anchor. Show the resulting sibling
order in the preview and return fresh line locations after the save.

One `update_task` can change both `text` and `position`. The reader may
report that edit as separate `removed` and `added` changes. Verify the
resulting text and order with `list_tasks` before retrying an edit.
See [task matching across scans](note-events.md#watch-task-changes).

Use the [task API](../README.md#tasks-and-reviews) to locate each inclusive
`line` through `end_line` span. Move or copy the whole subtree, including
continuations, completed children and non-task content. Never split a parent
from its children. Preserve custom markers, dates, tags and relative indentation
unless explicitly edited. Require the previous marker for state changes.
Reject overlapping subtree edits, duplicate block IDs and copies that would
silently change relative link targets. Identical wording can represent
separate tasks. Use the request's idempotency key to detect retries.

### Heading selection and creation

Keep `heading_path` for discovery. Use `get_outline` to pin the actual
`block_ref`, `level` and `parent_line`. A missing section fails by default.
Only `ensure_section` may create a heading. Require a literal title and
an explicit existing parent, earlier section reference or note root.
Reuse a unique direct child of that name. For duplicates, target the desired section directly by `block_ref`. An empty filtered task result never proves a heading is missing.

1. For a new section, use an explicit level if supplied. Otherwise follow
   direct siblings, including skipped levels. If there are no siblings,
   consult the direct children of peer sections under the same grandparent.
   Mixed evidence requires an explicit level.
2. With no evidence, use a per-vault depth sequence starting at `[2, 3, 4, 5, 6]`.
   If the suggested level is absent or too shallow, use the parent's level
   plus one. Require a level from 1 to 6 strictly deeper than the parent.
   Reject children of H6. Show the chosen level and reason in the preview.
3. For example, a new category beside `### Home` under `## Tasks` uses H3.
   Beside `### Home` under `# Tasks` it still uses H3. A heading inserted
   too deep can become a child of its intended sibling. Reparse and reject
   changes to existing heading ancestry or unrelated content ownership.
   Use `direct_end_line` for direct tasks and `end_line` for the section tree.

#### Position, move and rename sections

`ensure_section` takes a `root` or `section` destination. Its optional `position` applies
only when creating a heading. An existing match stays in place.

Both `ensure_section` and `move_section` use these positions among the
destination parent's direct children.

| `position.kind` | Placement |
| --- | --- |
| `first` | After the parent's introduction and direct tasks, before its first child. |
| `last` | After the last child's entire subtree. The default for creation and reparenting. |
| `before` | Before the sibling identified by `block_ref`, `block_id`, `content_hash` or `operation_ref`. |
| `after` | After that sibling's entire subtree, including nested headings. |

For `before` and `after`, supply exactly one anchor **inside** `position`.
Repeated placements at the same gap preserve request order. Use a section
operation's ID to refer to its result later in the batch.

- `remove_empty_section` removes a heading with only whitespace beneath
  it. Even one child heading prevents removal. Use this for cleanup when
  the section may have gained content since you last saw it.
- `remove_section` deletes the heading and its entire subtree, including
  prose, tasks and nested sections. Read the whole section first. Both
  removal operations require the original section's `target.content_hash`
  from writer discovery. Include `block_ref` to identify a specific
  occurrence. Neither accepts `operation_ref`. A changed subtree, an
  overlapping edit or protected content anywhere in the range prevents
  removal. Use standalone ATX headings or plain single-line Setext titles.
  For example, replace the two discovery values in this operation.

  ```json
  {"id":"cleanup","op":"remove_empty_section","target":{"block_ref":"SECTION_REF","content_hash":"SECTION_HASH"}}
  ```

- `move_section` takes a section `target`. Supply just a position to reorder
  siblings. To reparent, supply a `root` or `section` destination.
  The entire section moves with its
  tasks, text and descendants. Reparenting infers the destination level
  and shifts all descendant levels equally. Level changes require ATX
  headings. Cycles, H6 overflow, ambiguous levels, unsafe markup and
  unexpected changes to surrounding sections block the move.
- `update_section` takes a section `target` and a new
  `title`. It preserves the heading level, position, body and surrounding
  whitespace. Use plain single-line ATX or Setext titles. Check references
  after renaming because links to the old heading remain unchanged.

For example, these operations create or reuse a top-level destination,
move the original section at line 12 into it, then rename the moved heading.
The reference in the last operation explicitly depends on the move.

```json
[
  {"id": "archive", "op": "ensure_section", "destination": {"kind": "root"},
   "title": "Archive", "position": {"kind": "after", "block_ref": "b1_projects"}},
  {"id": "moved", "op": "move_section", "target": {"block_ref": "b1_finished"},
   "destination": {"kind": "section", "operation_ref": "archive"}, "position": {"kind": "first"}},
  {"id": "renamed", "op": "update_section", "target": {"operation_ref": "moved"},
   "title": "Completed projects"}
]
```

### Failure policy

- `all_or_nothing` is the default. Any invalid operation blocks the batch.
- `best_effort` skips invalid operations and their dependents. Reject both
  sides of a conflicting pair. Treat a subtree as indivisible. Drop new
  sections left empty by skipped tasks. Report each operation as planned,
  skipped with a reason, or unchanged. If nothing would change, skip the save.
- Both modes require one coherent final document. Denied authorization, unsafe
  paths, revisions changed after preview, failed Sync preflight and
  failed final validation block the whole commit. Never shrink or recompute
  the approved subset during application.

Each destination must pass preflight before the first local write.
`best_effort` changes the planned subset only. A failure while saving
that subset stops the upload and triggers [local recovery](writer-recovery.md#interrupted-saves).
Obsidian Sync can deliver individual files at different times.

### Atomic groups

Under `best_effort`, put the same optional `atomic_group` on operations
that depend on one another. A group can span notes, and its members can be
interleaved with unrelated edits. Labels are case-sensitive and local to
the proposal. Use 1-80 ASCII letters, digits, dots, underscores or hyphens.

For example, this proposal creates a task and tags a second note together.
If either operation fails, the independent `reviewed` tag can still be saved.

```json
{
  "vault": "example",
  "idempotency_key": "example-pair",
  "failure_policy": "best_effort",
  "destination": {"path": "Today.md", "revision": "TODAY_REV"},
  "operations": [
    {"id": "task", "op": "create_task", "atomic_group": "follow-up",
     "destination": {"kind": "root"}, "text": "Review the draft"},
    {"id": "mark", "op": "add_tag", "tag": "reviewed"},
    {"id": "link", "op": "add_tag", "atomic_group": "follow-up",
     "path": "Draft.md", "revision": "DRAFT_REV", "tag": "scheduled"}
  ]
}
```

An `unchanged` result counts as success. A skipped member keeps its own
diagnostic. Its peers report `atomic_group_skipped` with the group and
failing operation ID. Each file's `resolution.atomic_groups` maps operation
IDs to labels when present. Skipping a producer can also skip dependent
operations and their groups. Execution order and the same-note restriction
on `operation_ref` still apply.

The default `all_or_nothing` already covers the entire proposal. Neither
mode relaxes permissions or final validation. If relocation changes which
operations can run, the writer requires a fresh preview. Grouping gives
no additional delivery guarantees across devices.

## Requirements for live approval, synchronization and recovery

These gates describe the requirements for wider rollout. The Headless
pilot relies on an isolated single-writer claim, a locked existing file
and journal recovery. It cannot provide atomic remote compare-and-swap,
crash-atomic local writes or authenticated multi-user delegation.

1. Validate local folder and operation allowlists, Markdown file type,
   path components and file identity. Deny hidden, linked, aliased, settings,
   script and template paths. Bound operation count, input size, expanded
   subtree bytes and total diff size. Rate-limit per vault and allow one
   pending proposal per destination.
2. Build the candidate in memory. Preserve unrelated bytes, tabs, quotes,
   list markers and line endings. Reject unsafe boundaries in frontmatter,
   code blocks or mixed lists. Reparse the candidate and verify heading and
   task parentage, order and unchanged neighbors. Show an escaped literal
   diff and all skipped operations to the local reviewer.
3. Bind an expiring proposal ID to the authenticated caller, request,
   revisions, policy and exact approved bytes. `apply_edits` takes that ID.
   Journal the idempotency key and request digest durably outside the vault.
   Return the original receipt on retry and reject key reuse with different
   input. Keep note content and credentials out of logs.
4. Serialize commits per vault. For Headless, run **one preflight Sync per
   [group of independent approvals](headless-writer.md#sharing-a-sync-exchange)**,
   then recheck every pinned input, permissions and conflict state.
   Save a private recovery copy. Require a conditional replacement of the
   existing file that fails if it disappeared or changed. Ordinary rename
   can recreate a deleted file. If the executor cannot enforce the guard,
   stay preview-only. On desktop check the revision inside `Vault.process()`.
5. Verify the saved bytes and tree. Run **one post-save Sync per group**
   on Headless and check for divergent revisions or conflict copies. Local
   serialization cannot lock other devices. On conflict, preserve recovery
   data, pause further writes and require reconciliation. Never retry a
   mutation just because Sync or the index is slow.
6. Return a durable receipt with per-operation outcomes and separate local
   save, [Sync](obsidian-sync.md) and reader index states. Bound waiting
   with `max_wait_seconds`. Resume observation via `get_edit_status`.
   After a crash, reconcile the journal with before/after revisions or
   require manual review. Undo requires a fresh approved proposal. Correlate
   resulting task events with the receipt to prevent automatic edit loops.

## Templater and core Templates

Assume the community plugin is [Templater](https://github.com/SilentVoid13/Templater)
(`templater-obsidian`). Confirm the installed plugin and version per vault.
[Core Templates](https://obsidian.md/help/plugins/templates) and
[Daily Notes](https://obsidian.md/help/plugins/daily-notes) have different
responsibilities. A core Daily Notes workflow can create the file and Templater
can then process it. A folder and date format alone say nothing about which
engine runs.

Note creation is outside every stage above. Even with no configured template,
require the user to create and finish the note before preview. A future
creation proposal would need a separate review of the native workflow,
including automatic handlers on all devices. Deny unknown configurations.

### Why creation needs its own policy

Templater can run JavaScript and system commands. Its [creation trigger and
matching settings](https://silentvoid13.github.io/Templater/settings.html)
can process commands already inside a new file even when no matching
template is applied. Creating an empty file can trigger folder or regex
rules. A file edited on one device may arrive as a **new file** on another.

- Inventory each vault's trigger settings, excluded folders, folder and regex
  rules, startup templates, user scripts and other automation on each device.
  Keep the policy explicit and local. Never infer safety from a filename or
  automatically copy settings between devices.
- Apply the same checks to copied text, user input and generated headings.
  Exclude automation folders and require an inert insertion context. Reject
  template delimiters, active embeds, executable blocks, frontmatter changes
  and command links, including syntax formed across the insertion boundary. Preview text without rendering
  it. Filtering alone cannot make an arbitrary plugin environment safe.
- Never accept a remote template path, expression, script, shell argument or
  frontmatter-controlled command. Never put model text into a new note before
  template processing. Avoid emulating Templater in Rust. A reviewed template
  may prompt, move or rename a file, create other notes or run external code.
  Exclude such templates from unattended use.
- For a future trusted integration, investigate Templater's
  [completion hook](https://silentvoid13.github.io/Templater/internal-functions/internal-modules/hooks-module.html).
  Require a completion signal correlated with the exact proposal and actual
  final file. A timer, idle watcher or an unrelated completion cannot establish
  success. On timeout, prompts, ambiguous paths or unexpected side effects,
  stop for manual review. Do not run a second templating pass.

## Release tests and shutdown

Use disposable vaults and harmless marker templates. Test core-only,
Templater-only and mixed vaults, including excluded subfolders, competing
rules, a renamed result, a delayed template, and a new file arriving through
Sync. Verify that denied operations leave bytes unchanged and no template
marker runs during preview or save. Simulate two approvals, stale inputs,
deletion during save, an editor race, offline Sync, repeated delivery and
a crash after saving. Verify recovery from a private backup.

Test all four positions with nested tabs, continuations, filtered siblings,
multiple lists and repeated anchors. Cover skipped and mixed heading levels,
empty sections, H6, overlapping moves, cycles and failed dependencies under
both policies. Verify a batch copies only the requested subtrees, preserves
their dates and markers, and leaves source notes unchanged. Verify a large
batch performs one replacement and two Headless Sync rounds total. Test live
Sync only on an explicitly authorized disposable remote.

Before remote rollout, verify that direct reader calls cannot edit vault files,
that the writer rejects unapproved calls and that removing its Gateway entries
leaves reads intact. To suspend writes, disable the executor locally first,
invalidate pending approvals, remove writer tools and refresh discovery.
The existing reader and Sync client should continue independently.
