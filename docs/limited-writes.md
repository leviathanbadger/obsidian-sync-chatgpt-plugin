# Limited writes for Obsidian

**Proposal only.** Start with appending one plain-text entry to a pre-existing
inbox note. Keep general file creation, arbitrary replacement, renaming,
deletion, restore and script execution unavailable. Make a separate decision
for each vault about how daily notes are created.

## Keep the reader read-only

The [Gateway launcher](../tools/toolkit_gateway.py) publishes `obsidian-mcp:*`.
Every new handler on that server becomes remotely discoverable. The local
HTTP listener is unauthenticated. Neither a read-only hint nor a ChatGPT
confirmation dialog is an authorization boundary.

- Leave the Rust reader, container root filesystem and all reader vault mounts
  read-only. Do not put write handlers, template execution or Sync controls in
  its router. The [reader test](../tests/toolkit_gateway.py) checks annotations
  and discovery. Add negative tests for writer tool names on the reader and
  confirm its process still lacks write permission even if a handler is mislabelled.
- Prototype a separate, disabled-by-default `obsidian-writer` server. Start over
  local stdio with a synthetic vault. If deployed, add only explicit,
  server-qualified tool names to the Gateway. Exclude the writer from discovery
  by default. Require a separately authenticated channel and local approval
  before any mutation. If the Gateway cannot prove caller identity, require
  local human review for every request and deny unattended commits.
- Prefer a small desktop companion plugin for the actual edit. It can use
  Obsidian's [Vault API](https://docs.obsidian.md/Plugins/Vault) and show an
  approval dialog in the correct vault. Give the MCP process no writable vault
  mount. The plugin is trusted code with broad access. Keep its command set
  narrow, pair it locally and authenticate its transport. No generic shell,
  JavaScript evaluation, arbitrary plugin commands or writable HTTP listener.

## Proposed sequence

| Stage | Permitted operation | Required evidence |
| --- | --- | --- |
| W0 | Local-only `preview_append` to an existing, configured Markdown note. | Exact before/after diff, vault, target, revision and expiry. Cancelling or leaving the app closed makes no changes. |
| W1 | `append_inbox`, one approved plain-text entry at the end of a fixed note. | Separate approval, conflict handling, bounded input, durable replay protection and a verified post-edit revision. A missing inbox fails. |
| W2 | `append_daily_entry` to an existing date and one preconfigured heading. | Resolve the date in the vault's timezone. Missing or duplicate headings, unresolved dates and changed templates return a conflict. Never create a missing day implicitly. |
| W3 | `set_task_state` for one identified checkbox. | Match path, heading, line context, revision and prior marker. Preview the one-character change. Preserve custom statuses unless explicitly mapped. No bulk changes. |
| W4 | Optional creation through a locally reviewed template workflow. | Pass the engine-specific checks below on every syncing device first. Keep disabled if completion or side effects cannot be verified. |

### Locating tasks and sections for a future writer

The [read-only task API](../README.md#find-tasks) supplies revision-scoped
locations. These are proposals for a future editor. The reader has no task
write handlers.

1. Resolve a destination with `get_outline`. For an existing category, pin
   the heading's `start_line`, the note path and revision. A title path can
   match several sections. Require one explicit line in that case.
   `direct_end_line` bounds the content before the next heading, including
   when `direct_task_count` is zero. Inspect the source for a valid insertion
   point within that boundary. Never append blindly after a child section.
2. If the category is missing, preview section creation as an explicit
   operation with a selected parent heading or note root, level, literal
   title and sibling position. Do not infer a missing section from an empty
   filtered task list. Do not run templates.
3. Address a checkbox by vault, path, revision and `line`. To nest a new
   task, use that same location as its parent. For an update or completion,
   check the actual marker and preserve unaffected text. For moves or removal,
   inspect the full `line` through `end_line` source, including non-task items,
   continuations, and descendants hidden by filters or pagination.
4. Reparse the actual source before editing. Reject a target inside the
   moving subtree or ambiguous list boundaries. Preserve tabs, quotes, list
   markers and line endings. Preview every affected line, including proposed
   indentation changes, then reparse the result to verify the intended
   parentage and unaffected siblings. Return fresh locations after approval.

### One approved change

1. Resolve a logical destination such as `inbox` from local policy. The caller
   cannot supply an arbitrary output path. Check the vault ID, approved folder,
   file type, path components and current file identity. Reject alternate path
   spellings, hidden or linked paths, and template, script or settings folders.
   Apply a small entry cap (initially 4 KiB), a per-vault rate limit and one
   pending edit per destination. Treat all note text and model output as untrusted.
2. Produce a bounded preview without changing the vault. Show the person the
   exact destination and escaped literal diff. Bind the pending operation to
   that vault, destination, operation, payload, current content revision and
   caller session. The caller receives an opaque proposal ID. Only the trusted
   local UI can approve it. Changed inputs require a new preview.
3. Expire approvals after a short interval. Recheck authorization, file identity
   and the expected content **inside** `Vault.process()` before returning the
   edited text. Preserve line endings and surrounding text. Abort on a stale
   edit, Sync conflict, missing target or an unsafe insertion point. Serialize
   writes per file. The local API cannot lock a different device.
4. Record a request ID and before/after revisions in a private journal outside
   the vault. A retry returns the existing result. If the process dies between
   save and confirmation, reconcile against the stored revisions or require
   manual review. Never append twice. Keep content and credentials out of logs.
5. Re-read the saved content, return a receipt and wait a bounded time for the
   index to observe that revision. Report `saved_locally`, `indexed` and
   [Sync status](obsidian-sync.md) independently. A timeout never justifies
   replaying the edit. Verify backup recovery on fixtures. An undo requires
   another reviewed change against the expected revision.

## Templater and core Templates

Assume the community plugin is [Templater](https://github.com/SilentVoid13/Templater)
(`templater-obsidian`). Confirm the installed plugin and version per vault.
[Core Templates](https://obsidian.md/help/plugins/templates) and
[Daily Notes](https://obsidian.md/help/plugins/daily-notes) have different
responsibilities. A core Daily Notes workflow can create the file and Templater
can then process it. A folder and date format alone say nothing about which
engine runs.

| Local policy | Missing daily note or new note |
| --- | --- |
| Unknown engine, unsupported plugin or missing desktop | Deny creation. Ask the person to create the note normally, then preview an append. |
| No templates | Later allow exclusive creation in a dedicated inbox folder after checking all automatic handlers. Never overwrite. |
| Core Templates or Daily Notes only | Let the native workflow create the note from a locally chosen template. Verify the resolved date, path and revision before proposing a separate append. |
| Templater, including mixed Daily Notes setups | Default to user-created notes. If enabled later, let the trusted desktop workflow run a fixed, reviewed rule without model-provided content. Wait for verified completion, resolve the final file and request a fresh append approval. |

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
- For initial appends, use an existing note outside all automation folders.
  Require an inert insertion context. Reject template delimiters, active
  embeds, executable blocks, frontmatter changes and command links, including
  syntax formed across the insertion boundary. Preview text without rendering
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
marker runs during preview or append. Simulate two approvals, a stale preview,
an editor race, offline Sync, repeated delivery and a crash after saving.

Before remote rollout, verify that direct reader calls cannot mutate anything,
that the writer rejects unapproved calls and that removing its Gateway entries
leaves reads intact. To suspend writes, disable the companion locally first,
invalidate pending approvals, remove writer tools and refresh discovery.
The existing reader and Sync client should continue independently.
