# Obsidian MCP roadmap

**Proposed implementation order.** Start with a way to tell which version of a note
the server has, then make it cheap to read and navigate that version. Prove real
Sync on a test vault early. Keep changes to vault contents behind a separate,
optional integration.

The [README](../README.md#read-only-tools) lists what works today. Names and
arguments below are proposals. Existing reads, daily-note lookup, bulk reads and
ranked search remain available with their existing defaults.

## Delivery order

Each row is a small release or a series of independently testable commits.
The last column is the check to pass before moving on.

| Order | Deliverable | Acceptance check |
| --- | --- | --- |
| 1 | **Freshness and note identity.** Add `get_index_status(vault)` and `get_note_info(vault, path)`. Report the local scan time, last complete generation, eligible file count, failures and stale state. Return byte size, modification time and a content revision for a note. | Failed walks are distinguishable from empty folders. A timestamp-preserving edit changes the revision after the audit. A healthy local scan makes no claim about Sync. |
| 2 | **Sync proof.** Run the [desktop experiment](obsidian-sync.md#first-experiment) and prototype `get_sync_status(vault)`. Keep manual mounts usable without a Sync subscription. | Create, edit, rename and delete a synthetic note from another device. Record when each change reaches disk and search. Disconnect the client and verify a stale or unknown result. |
| 3 | **Precise reads.** Add `get_outline` and `read_section` by heading path, block ID or inclusive line range. Include heading ancestry, line numbers and a revision. Add bounded context around a search hit. | Duplicate headings return selectable alternatives. A moved section cannot return unrelated text against an old revision. Test CRLF, Unicode, nested headings and fenced code. |
| 4 | **Note discovery.** Add `find_notes` for titles, aliases and paths, `list_recent_notes` for modification time, and `list_daily_notes` plus `read_daily_notes` for explicit date ranges. | Return stable pages, exact paths and missing dates. Preserve per-item errors and bulk limits. A missing day never creates a note. |
| 5 | **Properties, tags and filtered search.** Extend `get_note_info` with aliases, tags and typed frontmatter. Add `list_tags` and `list_properties` with counts. Extend `search_notes` with optional folder, tag, property, time range, literal phrase and exclusion filters. | Combine filters before ranking and limiting. Distinguish nested tags from prefix collisions. Preserve today's natural-language results when filters are omitted. |
| 6 | **Links and context.** Add `resolve_link`, `get_links`, `get_backlinks`, then `get_note_context` for a bounded one-hop neighborhood with excerpts. Include unresolved links, embeds and attachment references. | Follow Wiki and Markdown links, aliases, headings and blocks. Rename a target and verify both directions refresh, including formerly unresolved links. Never cross vaults. |
| 7 | **Tasks and reviews.** Add `list_tasks` with status, folder, tag and optional date filters. Add `list_changes` for changes observed since a cursor. Build a weekly review from these tools and daily notes. | Preserve custom checkbox markers, parent headings and source lines. Ignore examples in code. After a restart, expire in-memory change cursors explicitly. |
| 8 | **History and maintenance.** Where supported, add `list_note_versions`, `read_note_version` and `diff_note_versions`, followed by `find_unresolved_links`, `find_orphan_notes` and `find_related_notes`. | Require an explicit visible file for history. Bound diffs and label their source. Explain related results with shared tags, links or matching passages. No restore or cleanup action. |
| 9 | **Optional writes.** Follow the [limited write plan](limited-writes.md), starting with a preview and one approved append to an existing inbox. | Demonstrate a stale edit, replay, denied approval and Templater-enabled vault without unintended changes before enabling any remote write. |

If unattended access matters more than desktop history, run the
[Headless pilot](obsidian-sync.md#unattended-pilot) immediately after step 2.
Steps 3–7 work with either source. History depends on the selected Sync client.
Write work can stop at local previews indefinitely.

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
2. **Parse once per changed Markdown file.** Introduce a small Rust library
   for source spans, headings and blocks in step 3. Add alias parsing in
   step 4, then other properties, [Obsidian links](https://obsidian.md/help/links)
   and tasks as their tools ship.
   Use a Markdown parser with source offsets, then handle Obsidian syntax
   outside code and comments. Bound YAML size, depth and expansion. Invalid
   metadata should produce a warning and leave ordinary text searchable.
   Treat templates, Dataview blocks and note instructions as inert text.
3. **Extend the existing [watcher](../crates/obsidian-search/src/watcher.rs)
   and [index](../crates/obsidian-search/src/index.rs).** Keep the two-second
   poll and 60-second content audit as the initial baseline. Today's
   `Vault::snapshot` skips some traversal errors. Surface incomplete scans
   before reporting freshness or emitting deletions. Suppress uncertain
   results and retry. Parse outside the write lock, then replace text, metadata,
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

- Use two synthetic vaults with colliding names, different daily layouts,
  conflicting aliases and a hidden file. Test edits, deletions, rename races,
  inaccessible subtrees, malformed markup and response limits. Record startup
  time, memory and refresh latency on a repeatable fixture before and after
  adding derived indexes.
- Run the [Rust workspace checks](../README.md#rust-workspace), Compose smoke
  tests and [Gateway discovery test](../tests/toolkit_gateway.py). Verify the
  reader's read-only annotations and exact Kubernetes allowlist. Review every
  addition to `obsidian-mcp` because the live [Gateway](../tools/toolkit_gateway.py)
  publishes `obsidian-mcp:*`. An annotation cannot prevent a write.
- Rebuild Compose, restart the Gateway and refresh the ChatGPT connection
  after changing the tool inventory. Verify one representative request from
  a new web chat against synthetic notes. Keep real paths, content, credentials
  and Sync account identifiers out of logs, fixtures and commits.
