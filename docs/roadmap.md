# Obsidian MCP roadmap

**Steps 1 through 8 are implemented.** The reader reports [local freshness and note
revisions](../README.md#checking-local-freshness), [Sync observations](headless-proof.md)
and [precise reads](../README.md#precise-reads). [Optional image descriptions](../README.md#optional-image-analysis) are available per vault.
[Note discovery](../README.md#note-discovery) covers names, recent changes and daily ranges.
[Properties, tags and filtered search](../README.md#properties-tags-and-filtered-search)
cover note metadata, vault-wide counts and combined filters.
[Links and context](../README.md#links-and-context) cover individual destinations,
outgoing links, backlinks and one-hop excerpts.
[Tasks and reviews](../README.md#tasks-and-reviews) combine checkbox queries,
observed Markdown changes and a [weekly review](weekly-review.md).
[Vault events](note-events.md) let a Dot follow note, frontmatter and comment changes, Sync status and media processing through the Windows tunnel.
Keep changes to real vault contents behind a separate, optional integration.

See [reader performance and crate boundaries](reader-performance.md) for repeatable
measurements and the proposed order for larger indexing and Sync refactors.

The [README](../README.md#read-only-tools) lists what works today. Names and
arguments for future steps are proposals. Existing reads, daily-note lookup, bulk reads and
ranked search remain available with their existing defaults.

## Delivery order

Each row is a small release or a series of independently testable commits.
The last column is the check to pass before moving on.

| Order | Deliverable | Acceptance check |
| --- | --- | --- |
| 1 | **Done — freshness and note identity.** `get_index_status(vault)` and `get_note_info(vault, path)` report local scan state and compare on-disk and indexed content revisions. | Failed walks are distinguishable from empty folders. A timestamp-preserving edit changes the disk revision immediately and the indexed revision after the audit. A healthy local scan makes no claim about Sync. |
| 2 | **Done — isolated Sync proof.** `get_sync_status(vault)` reads an optional snapshot. Two [Headless clients](headless-proof.md) used a disposable remote vault. Desktop status collection remains optional future work. | Confirm remote creation, edit, rename and deletion in the replica and search. Verify disconnection, recovery, snapshot expiry and operation without an observer. |
| 3 | **Done — precise reads.** `get_outline` and `read_section` support heading paths, block IDs, inclusive line ranges and context around a search hit. | Duplicate headings return selectable alternatives. A moved section cannot return unrelated text against an old revision. Test CRLF, Unicode, nested headings and fenced code. |
| 3a | **Done - optional image descriptions.** Index OpenAI-generated descriptions alongside the referring note and line. | Find a synthetic image by subject when its name, alt text and note give no clues. Prove zero image requests when disabled. |
| 4 | **Done — note discovery.** `find_notes` for titles, aliases and paths, `list_recent_notes` for modification time, and `list_daily_notes` plus `read_daily_notes` for explicit date ranges. | Return stable pages, exact paths and missing dates. Preserve per-item errors and bulk limits. A missing day never creates a note. |
| 5 | **Done — properties, tags and filtered search.** `get_note_info` includes aliases, tags and typed frontmatter. `list_tags` and `list_properties` count distinct notes. `search_notes` accepts optional folder, tag, property, time range, literal phrase and exclusion filters. | Combine filters before ranking and limiting. Distinguish nested tags from prefix collisions. Preserve natural-language results when filters are omitted. |
| 6 | **Done — links and context.** `resolve_link`, `get_links`, `get_backlinks` and `get_note_context` cover a bounded one-hop neighborhood with excerpts. Include unresolved links, embeds and attachment references. | Follow Wiki and Markdown links, aliases, headings and blocks. Rename a target and verify both directions refresh, including formerly unresolved links. Never cross vaults. |
| 7 | **Done — tasks and reviews.** `list_tasks` filters by status, marker, note, folder, tags and explicit dates. `list_changes` tracks observations since a checkpoint. [Weekly review](weekly-review.md) combines both tools with daily reads. | Preserve custom checkbox markers, parent headings and source lines. Ignore examples in code. After a restart, expire in-memory change cursors explicitly. |
| 8 | **Implemented — [vault events](note-events.md).** The private Windows relay supports note and property changes, rolling daily-note filters, comments, Sync transitions, image and video processing, search membership, provider blocks and history gaps. All support summaries and optional aggregation. | Test create, edit, rename and removal on an isolated reader, then verify discovery through the Gateway. Confirm a real subscription from the intended Dot separately. |
| 9 | **History and maintenance.** Where supported, add `list_note_versions`, `read_note_version` and `diff_note_versions`, followed by `find_unresolved_links`, `find_orphan_notes` and `find_related_notes`. | Require an explicit visible file for history. Bound diffs and label their source. Explain related results with shared tags, links or matching passages. No restore or cleanup action. |
| 10 | **Optional writes, offline prototype.** The [separate local writer](limited-writes.md) supports reviewed edits to an existing synthetic note, [proposal rebasing, recovery, undo and offline Sync comparisons](writer-recovery.md). Live writes remain disabled. | Verify conditional saves, authenticated approval, live Sync divergence detection and Templater safety on an isolated disposable vault before enabling remote writes. |

The [Headless sidecar](obsidian-sync.md#unattended-pilot) is available per
vault. Steps 3–7 work with either desktop mounts or Headless exports.
History depends on the selected Sync client.
The offline task writer runs independently of the reader and the Sync workers.

## Event sources

[Task changes](note-events.md#watch-task-changes) use the indexed task
hierarchy and the note journal's rename window. Note, task, property,
comment, media, search and Sync subscriptions have independent filters
and checkpoints. Avoid feedback loops when agents respond to comments.

## Smaller additions that reuse the same work

| After | Candidate | Scope |
| --- | --- | --- |
| 1 | `get_vault_stats` | Summarize visible file types, Markdown count, indexed bytes and skipped counts. Label partial scans. Reuse scan counters. |
| 4 | `get_vault_tree` | Return a paged subtree from a chosen folder with a depth cap and optional extension filter. Keep `list_directory` for a single level. |
| 5 | `list_templates` | List paths and titles in explicitly configured template folders. Treat source as inert text. Discovery grants no permission to apply a template. |
| 6 | `list_attachments` and `find_unlinked_mentions` | Show filenames, sizes and referring notes without returning binary data. Separate plain-text mentions of a title or alias from resolved backlinks. |
| 7 | `find_duplicate_notes` | Group matching Markdown revisions within a vault, verify exact equality and return candidate paths. Leave merging or removal to the user. |

## First useful workflows

- **“What did we decide about authentication?”** Search, inspect the outline,
  read the matching section and return its path, heading and line range. Fetch
  one linked decision note if needed. No full-vault text dump.
- **“Which project notes did I change this week?”** Resolve an explicit time
  range, filter by folder and property, then page through recent notes.
  A synced file's modification time does not identify its author.
- **“What’s still open from last week?”** Read the daily-note range, collect
  unchecked tasks and use backlinks to recover the project context. Label
  missing days and unknown task dates instead of inventing them.

## Implementation boundaries

1. **Keep file access in [obsidian-vaults](../crates/obsidian-vaults/src/vault.rs).**
   Reuse the configured vault handles and no-follow path walk. Keep hidden
   paths, configuration, symlinks and traversal out of every surface, including
   metadata, suggestions and history. Derive a revision from the exact bytes
   read. A filesystem timestamp alone is insufficient. Keep the current
   256 KiB file ceiling initially, including section reads. Design a bounded
   streaming reader separately before raising it.
2. **Parse once per changed Markdown file.** Extend the shared
   [parser](../crates/obsidian-markdown/src) for source spans, headings,
   blocks, image references, aliases, properties, tags and [Obsidian links](https://obsidian.md/help/links).
   Add tasks as their tools ship.
   Use a Markdown parser with source offsets, then handle Obsidian syntax
   outside code and comments. Bound YAML size, depth and expansion. Invalid
   metadata should produce a warning and leave ordinary text searchable.
   Treat templates, Dataview blocks and note instructions as inert text.
3. **Extend the existing [watcher](../crates/obsidian-search/src/watcher.rs)
   and [index](../crates/obsidian-search/src/index.rs).** Keep the two-second
   poll and 60-second content audit as the initial baseline. Preserve the
   incomplete scan signal from `Vault::snapshot` before emitting deletions.
   Suppress uncertain results and retry. Parse outside the write lock, then replace text, metadata,
   and forward/reverse links for the same `(vault, path)` revision together.
   Re-resolve affected links when names or aliases change. Avoid a second
   watcher or duplicating full note bodies.
4. **Keep handlers thin in [obsidian-mcp-server](../crates/obsidian-mcp-server/src).**
   Use typed inputs, reject unknown fields and offload blocking work. Return
   vault-relative paths, one-based lines and revision identifiers. Cap result
   count, bytes and graph depth. Use deterministic tie-breakers and invalidate
   cursors when the index generation changes. Require a vault unless a tool
   explicitly supports multiple vaults. Use ISO dates and explicit time zones
   for relative windows.
5. **Keep the tool list manageable.** Reuse `search_notes` for content filters
   and `read_files` for a chosen set of paths. Add a new endpoint when a user
   would otherwise have to enumerate a vault or download many notes. Defer
   arbitrary queries, recursive embedding, binary extraction and external
   embeddings until a measured need justifies their cost and privacy impact.

## Release checks

For steps 4 through 7, run `python -B tests/discovery_benchmark.py --image obsidian-mcp:local`
against each build. The disposable 500-note fixture includes aliases, headings,
blocks and image embeds. Single Docker Desktop runs measured the following.
Startup and refresh include filesystem and polling latency.

| Build | Startup | Reader RSS | Edit visible in search |
| --- | ---: | ---: | ---: |
| Before step 4 | 3.67 s | 16,536 KiB | 2.34 s |
| With discovery | 2.96 s | 16,992 KiB | 2.14 s |
| Before step 5 | 2.16 s | 17,108 KiB | 2.35 s |
| With properties and tags | 2.45 s | 17,972 KiB | 2.24 s |
| Before step 6 | 2.64 s | 17,720 KiB | 2.35 s |
| With links and context | 2.41 s | 20,668 KiB | 2.45 s |
| Before step 7 | 3.44 s | 20,720 KiB | 2.14 s |
| With tasks and changes | 2.15 s | 20,888 KiB | 2.24 s |

The shared 500-note fixture has no checkboxes. Step 7 measures the cost
on ordinary notes. The [weekly review fixture](../tests/smoke.py) checks
task extraction, edits, deletion, paging and missing days separately.
Startup differences in single runs are inconclusive.

Step 6 rebuilds the [link graph](../crates/obsidian-search/src/links) for
the affected vault when note content or attachment names change. It reuses
parsed structures and builds both directions outside the publication lock.
The watcher publishes the graph and corresponding text together. Edits to
image captions alone leave the graph intact.

The step 3 Docker Desktop check used 500 synthetic Markdown files with
one root heading and six sections each. Each section contained a paragraph
with a block ID, a Wiki image and a Markdown image. One run measured
3.53 s before and 1.57 s after from container launch to the first complete
index report. Cache effects make this single startup comparison inconclusive.
Reader RSS went from 12,156 to 14,488 KiB. An appended unique word appeared
in search after 2.28 s before and 2.27 s after.

- Use two synthetic vaults with colliding names, different daily layouts,
  conflicting aliases and a hidden file. Test edits, deletions, rename races,
  inaccessible subtrees, malformed markup and response limits. Record startup
  time, memory and refresh latency on a repeatable fixture before and after
  adding derived indexes.
- Run the [Rust workspace checks](../README.md#rust-workspace), Helm deployment smoke
  tests and [Gateway discovery test](../tests/toolkit_gateway.py). Verify the
  reader's read-only annotations and exact Kubernetes allowlist. Review every
  addition to `obsidian-mcp` because the live [Gateway](../tools/toolkit_gateway.py)
  publishes `obsidian-mcp:*`. An annotation cannot prevent a write.
- Redeploy with Helm, wait for the [automatic Gateway restart](../README.md#automatic-startup-on-windows)
  or restart the foreground launcher, then refresh the ChatGPT connection
  after changing the tool inventory. Verify one representative request from
  a new web chat against synthetic notes. Keep real paths, content, credentials
  and Sync account identifiers out of logs, fixtures and commits.
