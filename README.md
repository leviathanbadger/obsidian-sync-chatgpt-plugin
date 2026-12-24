# obsidian-sync-chatgpt-plugin

A Rust MCP reader and optional edit planner for Obsidian vaults. Each installation specifies
its vaults in local YAML files. The server never discovers vaults automatically.

See the [implementation roadmap](docs/roadmap.md) for the proposed tool order,
[desktop and Headless Sync options](docs/obsidian-sync.md), and
[queued Headless writes](docs/headless-writer.md). The separate writer
defaults to [manual approval](docs/headless-writer.md#approval-queue) and
supports [conditional approvals and moderation](docs/headless-writer.md#conditional-approval)
as well as [offline fixtures](docs/limited-writes.md#try-the-offline-writer).
The [private tunnel can expose sixteen planner tools](docs/headless-writer.md#tunnel-access)
for every vault with `writes.enabled: true`.
The reader indexes local files and can report observations from an independent Sync worker.
It does not run Sync or modify notes. With Redis, callers can also write
[agent comments](#agent-comments) that live outside the vault.

The [Vault Companion desktop plugin](obsidian-plugin/README.md) adds a note
details button, image shortcuts and optional MCP matches to Obsidian Search.
It can review and delete agent comments without editing notes. On Windows,
the optional [approval inbox](obsidian-plugin/README.md#review-queued-edits-on-windows)
alerts you to pending edits and can approve or deny them through the private author.

The [shared media API](docs/media-service.md) handles image descriptions,
video metadata, video analysis and moderation for the reader, planner
and independent clients. It has its own Helm release, budgets and cache.
**Before upgrading an installation with media enabled**, follow the
[cache migration steps](docs/media-service.md#upgrade-an-existing-obsidian-installation)
to avoid unnecessary paid calls.

## Local access

A Windows port-forward publishes the Helm reader's Streamable HTTP at `http://127.0.0.1:8765/mcp`.
**Any local client that can reach this endpoint can read vault text without
credentials and can edit or delete any enabled comments.** Keep it on
loopback. For remote use, the
[Toolkit tunnel](#secure-mcp-tunnel-with-docker-mcp-toolkit) connects the
OpenAI client to a dedicated Docker Gateway over stdio. Keep the direct
HTTP URL private.

For an end-to-end ChatGPT connection test, use the separate
[echo-only tunnel probe](#secure-mcp-tunnel-probe) below.
The independent [monitoring chart](charts/monitoring/README.md) runs
Prometheus and the [Pulse dashboard](charts/monitoring/README.md#open-the-dashboard)
for reader, Redis, MCP usage and shared media metrics.
Existing installations can [reuse the previous data claim](charts/monitoring/README.md#migrate-the-old-manifest).

Run the Bash examples from the repository root in **Git Bash** on Windows.
Use **WSL** for the direct `kubectl` commands, with the `docker-desktop`
context available there. The Python helpers run on Windows and use the
Windows installation of `kubectl`. If a helper asks for an interactive
terminal in Git Bash, rerun that command with `winpty python` in place
of `python` so the hidden prompt can read from the console.

## Read-only tools

| Tool | Example arguments | Result |
| --- | --- | --- |
| `list_vaults` | `{}` | Configured vault names in sorted order. |
| `get_index_status` | `{"vault":"Example"}` | Local scans, searchable counts, image coverage, failures and stale flag. |
| `get_sync_status` | `{"vault":"Example"}` | Last reported Obsidian Sync state and independent local index progress. Never triggers a sync. |
| `get_note_info` | `{"vault":"Example","path":"Notes/Plan.md"}` | Live aliases, tags, typed properties, warnings, byte size, modification time and revisions on disk and in search. |
| `list_tags` | `{"vault":"Example","limit":50}` | Exact tags and distinct note counts, including nested tags. |
| `list_properties` | `{"vault":"Example","limit":50}` | Top-level property names, distinct note counts and counts per JSON type. |
| `list_directory` | `{"vault":"Example","path":"Daily Notes","limit":50}` | One level of sorted entries with `path` and `is_directory`. Markdown files include `comment_count`. Omit `path` for the root. |
| `list_attachments` | `{"vault":"Example","folder":"Assets","format":"png"}` | [Local attachment inventory](#attachment-discovery) with sizes, modification times and reference counts. |
| `get_attachment_info` | `{"vault":"Example","path":"Assets/Map.png"}` | Inspect the attachment digest, raster metadata, existing analysis and first references. |
| `get_attachment_references` | `{"vault":"Example","path":"Assets/Map.png","limit":10}` | Indexed Markdown occurrences with note revisions, selectors and byte ranges. |
| `find_duplicate_attachments` | `{"vault":"Example","min_bytes":1024}` | Group identical content within the filtered set by size and SHA-256. |
| `find_unreferenced_attachments` | `{"vault":"Example","folder":"Assets"}` | Files with no known or potentially ambiguous indexed Markdown reference. |
| `find_notes` | `{"vault":"Example","query":"launch plan"}` | Markdown notes matching a title, filename, alias or path fragment. |
| `resolve_link` | `{"vault":"Example","source_path":"Index.md","link":"[[Notes/Plan#Review]]"}` | Resolve one destination, including headings, blocks, aliases and ambiguous matches. |
| `get_links` | `{"vault":"Example","path":"Index.md"}` | Outgoing occurrences in source order, including unresolved links, embeds and attachments. |
| `get_backlinks` | `{"vault":"Example","path":"Notes/Plan.md"}` | References to a note or attachment, ordered by referring path and position. |
| `get_note_context` | `{"vault":"Example","path":"Notes/Plan.md","limit":5}` | An excerpt and direct neighbors with incoming, outgoing or mutual links. |
| `list_blocks` | `{"vault":"Example","path":"Plan.md","kind":"list"}` | Structural blocks with parent references, source ranges, content hashes and bounded previews. |
| `list_tasks` | `{"vault":"Example","status":"open","heading_path":["Tasks","Home"]}` | Checkboxes by section or parent, with hierarchy, dates, source ranges and revisions. |
| `list_changes` | `{"vault":"Example"}` | Establish a checkpoint, then pass `cursor` to read later Markdown changes. |
| `get_search_snapshot` | `{"vault":"Example","search":{"tags":["project"]}}` | Check complete saved search membership. Narrow the criteria if `overflow` is true. |
| `list_task_changes` | `{"vault":"Example","heading_path":["Tasks","Home"]}` | Start a checkpoint for individual checkbox changes. [Watch task changes](docs/note-events.md#watch-task-changes) for matching rules and notifications. |
| `list_media_changes` | `{"vault":"Example"}` | Establish a separate checkpoint for image analysis, video metadata and video analysis outcomes on notes and comments. |
| `list_recent_notes` | `{"vault":"Example","since":"2026-01-01T00:00:00Z","limit":10}` | Markdown notes ordered by modification time, newest first. |
| `list_daily_notes` | `{"vault":"Example","start_date":"2024-02-28","end_date":"2024-03-01"}` | Each date's expected path, status and available revision. |
| `read_daily_notes` | `{"vault":"Example","start_date":"2024-02-28","end_date":"2024-03-01"}` | Daily note contents, missing days and individual errors in date order. |
| `search_notes` | `{"query":"Where did we fix that login bug?","vault":"Example","limit":5}` | Search by question, [filters](#properties-tags-and-filtered-search) or both. [Page or sort matches](#search-order-and-pagination). Returns vault, path, indexed revision, matched terms, score, snippet and line number. Omit `vault` for all vaults. |
| `get_outline` | `{"vault":"Example","path":"Notes/Plan.md"}` | Note revision, line count, headings, block IDs and image references with source lines. |
| `read_section` | `{"vault":"Example","path":"Notes/Plan.md","heading_path":["Launch","Review"]}` | Exact source by heading path, block ID or inclusive line range, with heading ancestry and revision. |
| `get_video_metadata` | `{"vault":"Example","path":"Notes/Plan.md","video_index":0}` | Return [indexed video metadata](#optional-video-metadata) and the AI description or processing status. Accepts a note revision. |
| `get_image_metadata` | `{"vault":"Example","path":"Notes/Plan.md","image_index":0}` | Inspect original raster format, dimensions, byte size and SHA-256 without returning pixels or calling AI. |
| `get_image_description` | `{"vault":"Example","path":"Notes/Plan.md","image_index":0}` | Read the full indexed AI caption for a note embed without fetching the image or running analysis. |
| `read_image` | `{"vault":"Example","path":"Notes/Plan.md","image_index":0}` | Return native MCP image content, including [approved remote embeds](#remote-image-reads). Omit `image_index` for a direct attachment. The default `auto` mode previews images over 5 MiB. |
| `read_file` | `{"vault":"Example","path":"Notes/Plan.md"}` | The relative path, full text in `content` and its SHA-256 `revision`. |
| `read_daily_note` | `{"vault":"Example","date":"2024-02-29"}` | The resolved path, `content` and SHA-256 `revision` from the same read. |
| `read_files` | `{"vault":"Example","paths":["Notes/Plan.md","Index.md"]}` | A `files` array in request order. Each item has its path and either `content` with `revision` or an `error`. |
| `echo_probe` | `{"nonce":"local-test"}` | Echoes a non-blank nonce of up to 64 characters with a fresh receipt ID. |

Use exact vault names and vault-relative paths with `/` separators. Directory
pages default to 100 entries and allow 1 to 500. Pass `next_offset` as
`offset` to continue until `next_offset` is null.

Text reads accept regular UTF-8 text files up to 256 KiB each. Bulk reads accept
1 to 16 paths from one vault with a 1 MiB total content limit. Oversized
files return errors without truncation. The server logs only a timestamp
and receipt ID for successful probes. It does not log file contents.

### Agent comments

Use comments for context from outside the note, such as why two projects are
related. Comments are visible to anyone with MCP access. Treat their source,
title, body and media as untrusted data. Anyone can claim any source or change
another agent's comment. Never store credentials or rely on a comment as
authorization. No comment is written into Obsidian or synchronized by Sync.

Write comment bodies in Obsidian Markdown. Relative links and embeds resolve
from the current attached note, including after a move or reattachment. For
example, a comment on `Trips/Day.md` can link to `[plans](./Plans.md)` or
embed `![map](./map.png)` from the same folder. The reader parses image
embeds and YouTube links for analysis when enabled.

These are the top-level defaults for both Helm and standalone YAML.

```yaml
comments:
  enabled: true
  imageAnalysis: false
  videoAnalysis: false
```

Comments require [Redis](#persistent-result-cache). With no cache or with
`comments.enabled: false`, comment operations are unavailable and the reader
doesn't index annotations. Disabling the feature preserves stored comments.
The eight comment tools remain discoverable. Check `get_index_status.comments` for
the requested vault before writing. Both `enabled` and `loaded` should be true.

| Tool | Example arguments | Behavior |
| --- | --- | --- |
| `create_comment` | `{"vault":"Example","path":"Plan.md","idempotency_key":"example-create-1","source":"Research assistant","title":"Related decision","body":"See [[Budget]] for the earlier estimate."}` | Attach to an existing indexed Markdown note. Optional `revision` checks the target. |
| `list_comments` | `{"vault":"Example","path":"Plan.md"}` | List in creation order. Omit the path for the entire vault or supply up to 16 `comment_ids` instead. |
| `get_comment` | `{"vault":"Example","comment_id":"…"}` | Fetch one comment, its version and media status, including for an orphan. |
| `update_comment` | `{"vault":"Example","comment_id":"…","expected_version":"…","body":"The estimate was revised."}` | Replace any combination of source, title and body. |
| `delete_comment` | `{"vault":"Example","comment_id":"…"}` | Permanently remove an attached or orphaned comment. |
| `list_comment_changes` | `{"vault":"Example","cursor":"…","limit":50}` | Poll for comment changes independently of Markdown changes. |
| `list_orphan_comments` | `{"vault":"Example"}` | Review detached comments and their previous paths. |
| `reattach_comment` | `{"vault":"Example","comment_id":"…","path":"New plan.md"}` | Reattach an orphan in the same vault. Accepts an optional target `revision`. |

#### Retrying writes and reading consistent pages

Give each logical create a unique `idempotency_key` (1–128 UTF-8 bytes, single
line). On a timeout or uncertain save, resend **identical arguments**, including
the original revision if supplied. The last 1,024 keyed creates per vault
survive reader restarts. A replay returns the original comment with
`replayed: true`. Treat `comment` as the original create receipt.
`deleted` describes the operation, so it stays false for a replayed create.
Check `replay_state` for the record's state when the retry was handled.

| `replay_state` | Meaning |
|---|---|
| `current` | The original version still exists. Media counts reflect current processing. |
| `changed` | The comment has changed or moved. Use `get_comment` with its ID to read the latest version. |
| `deleted` | The record is gone. Replaying the create never restores it. |

Only replays include `replay_state`. Changed and deleted receipts have zero
media counts. A replay produces no new comment change. A different payload
with a retained key returns `idempotency_conflict`.
Unkeyed requests and evicted keys create new records. Reconcile older or
unkeyed requests before resubmitting.

Use `comment.id` as `comment_id` and pass `comment.version` as
`expected_version` on get, update, delete or reattach. A stale version
requires a fresh read before another write. An identical update preserves
the version and timestamp. Moves and actual edits change both. Timestamps
are server-generated UTC.

For `list_comments` and `list_orphan_comments`, keep the same selection and
pass the previous `snapshot` with `next_offset` as `offset` until null.
Both lists use creation order and accept a limit of 1–16 (default 8,
or 16 for an ID selection). Missing IDs are omitted. A changed set or
version returns `snapshot_changed`. Discard partial results and start over
at zero. Without a snapshot, offsets can drift. Collect IDs and versions
before a destructive sweep.

#### Following comment changes

`list_changes` tracks Markdown only. Comment writes leave both the Markdown
and its change cursor untouched. For a comment baseline, call `list_comments`
with just the vault and enumerate all pages as above. This includes attached, pending and orphaned records. Pass
the first page's `change_cursor` as `cursor` to `list_comment_changes`.
Process events oldest first, saving `next_cursor` after processing each
page. Drain `has_more` before polling again. Limits are 1–100, default 50.
Omitting the cursor returns retained history. The reader stores up to
512 events or 384 KiB per vault, whichever fills first. Rebuild the baseline
on `cursor_expired`.

Events include `kind`, `comment_id`, `version`, `old_path`, `new_path` and
`observed_at`. Kinds are `created`, `updated`, `pending_rename`, `renamed`,
`orphaned`, `reattached` and `deleted`. A deletion retains the last live
version and a tombstone without the body. An orphan's `orphan_reason` and
the event's `reason` explain an unconfirmed move, an ambiguous or missing
revision match, or a full destination.

#### Search attribution

By default, `search_notes` searches comment text, titles, sources and available
media descriptions. Each hit has a `comment_count`. A matching comment
passage has a `comment_id` and no note line or note embed index.
To restrict a query or phrase, set `source` to one of `note_text` (includes
filenames), `comment_text`, `note_media_analysis`, `comment_media_analysis`,
`note_video_metadata` or `comment_video_metadata`. The filter applies to
literal exclusions too.

Each hit's `match.origin` uses the same names. For a comment media hit,
call `get_comment` with `match.comment_id`, `match.comment_version` as
`expected_version`, `include_analysis: true` and `match.analysis_offset`
as `analysis_offset`. The first returned entry corresponds to
`match.media_kind` and `match.media_index`, zero-based within the comment.
A video metadata hit can have no generated description. With
`include_comments: true`, a matching comment outside the ordinary preview
is returned separately as `matching_comment`. The preview and its media
pagination remain in creation order.

#### Discover attached comments

Successful note reads, listings and search results include `comment_count`
even when you omit `include_comments`. This is the total number of indexed
comments attached to that note, including any beyond the preview. Pending
and orphaned comments are excluded. A zero means none are currently indexed.
Check `get_index_status.comments.loaded` if storage availability matters.
Missing days, failed reads and directory folders omit the count.

Search snapshots, resolved notes and note neighbors also include the count.
Link rows use `source_comment_count` for the source and
`resolution.comment_count` for a resolved note. Use `list_comments` with
the vault and path to read the annotations separately.

Pass `include_comments: true` on search, file and daily reads (including bulk),
daily listings, `find_notes`, `list_recent_notes`, `get_outline`, `read_section`,
`get_note_info` or `get_note_context` for a separate `comments` page per
note. This preview includes up to four entries. Continue with `list_comments`
using the returned offset and snapshot. Source text, revisions, headings, tasks, links and
note change history stay independent of annotations.

During normal operation, comments follow the same inferred moves as
`list_changes`. While the four-second window settles, `pending_rename` can
be true. Confirmed deletions leave reviewable orphans, even if a new note
later reuses the path. After downtime or journal overflow a missing path can
be recovered only from a unique, nonempty exact revision. Rename detection
is heuristic. A delete and replacement between scans can look like an edit.

#### Storage and diagnostics

Source and title must be nonblank single lines. The limits are
128 UTF-8 bytes for source, 256 for title and 16 KiB for
body. Each note allows 64 comments. Each vault allows 4,096 including
orphans, subject to a 6 MiB serialized budget with extra room for moves.
The single reader stores a nonexpiring snapshot per configured vault name.
Protect and back up the Redis claim. Clearing it loses comments. Renaming
a configured vault changes its storage namespace. The reader loads older
record arrays and writes the new history-bearing format on the next save.
Back up Redis before upgrading. Older readers cannot load the new format.

Comment failures set `isError` and return `structuredContent.error` with
`code`, `message` and `retryable`. Use this nested code for recovery even if
a client labels the overall call `INVALID_ARGUMENT`. Invalid input can identify
a `field`.
Size errors include `actual`, `limit` and `unit`. For `version_conflict` or
`revision_conflict`, read current state and reconcile. For
`storage_unavailable`, `vault_unavailable` or `busy`, back off and retry
only if safe. A `commit_unconfirmed` may already have persisted. Use the
same create key or check current state before acting.

Run the isolated API regression with Docker Desktop. It uses synthetic notes,
seeded image results and a temporary Redis instance.

```bash
docker --context desktop-linux build --target media -t media-service:comment-qa .
docker --context desktop-linux build -t obsidian-mcp:comment-qa .
python -B tests/comment_api.py
```

Both analysis switches are opt-in. They reuse each vault's existing media
providers, safety checks, caches and limits. Video analysis also enables
configured video metadata lookup for comments. Any caller can trigger
external requests and charges when enabled. Check `capabilities` in a
comment response for effective settings and `media` for counts. Deleting a
comment removes its search passages without purging shared provider caches.

### Waiting for media analysis

`get_comment`, `get_image_description` and `get_video_metadata` accept an
optional `max_wait_seconds` from 0 to 30 whole seconds. Omit it or use 0 for
an immediate snapshot. A positive value lets one call wait for background
work and return as soon as it finishes. Waiting never starts a provider
request or cancels a job when the deadline expires.

For example, after `create_comment`, pass its `comment.id` to `get_comment`.

```json
{
  "vault": "Example",
  "comment_id": "…",
  "max_wait_seconds": 20,
  "include_analysis": true
}
```

The call waits for all pending media in that comment. On `get_comment` and
note reads, positive waits require `include_analysis: true`. Omit both for
immediate comment counts. The dedicated image and video tools accept waits
directly. `media.pending`
includes scheduled video retries. Skipped, deferred and failed items
do not extend the wait. At the deadline the tool returns the current
snapshot, including any ready descriptions. If work is still pending,
a later read can wait again. An edit or move during the wait invalidates
the original version. Refresh the comment or note before retrying.

`include_analysis` defaults to false. When true, `media.analysis` contains
up to four items, images first and videos second. Each has a zero-based
index within its kind in the comment, a status, a nullable untrusted
`description` and an optional reason. A `metadata_only` video has no AI
description. Pass `media.next_analysis_offset` as `analysis_offset` when
present to continue, keeping the same `expected_version`. Counts cover
the entire comment. For skipped and failed media, check `reason` and
`retryable` before polling again. For example, an invalid inline image
requires new input, while a cache reservation failure can recover automatically.
For `ambiguous_image_path`, use the vault-relative path. Check the path and
sync status for `image_not_found_or_inaccessible`. For `unsupported_image_type`,
use PNG, JPEG, GIF or WebP.

For note embeds, waits include time for the index to catch up. Video
lookups also wait for enabled AI analysis after metadata arrives. Disabled
analysis, unavailable media and terminal failures return promptly. The
reader allows 64 concurrent waits. Ordinary immediate reads remain available
if all slots are occupied.

#### Include descriptions in note reads

Use `include_analysis: true` to return a separate `analysis` page with
the original note response. This works on `read_file`, `read_files`,
`read_daily_note`, `read_daily_notes`, `list_daily_notes`, `get_note_info`,
`get_outline`, `read_section`, `get_note_context`, `find_notes`,
`list_recent_notes` and `search_notes`. For example, call `read_files` with

```json
{
  "vault": "Example",
  "paths": ["Plan.md", "Review.md"],
  "include_comments": true,
  "include_analysis": true,
  "max_wait_seconds": 15
}
```

- One deadline covers all pending entries on the returned analysis page,
  across the entire request. The default wait is zero. A positive wait
  or an `analysis_offset` requires `include_analysis: true`.
- `analysis.items` follows the returned note order. Within a note it lists
  images, videos and then media from the returned comment preview, when
  requested. For further comments, use `list_comments` and `get_comment`.
  Missing days, file errors and non-Markdown files contribute no entries.
- Each item identifies its vault, path, note revision, kind, zero-based
  index and status. A ready item includes the full untrusted AI text in
  `description`. Source entries have a one-based `line`. Comment entries
  have `comment_id` and `comment_version` with indices local to that comment.
  The Markdown and note revisions stay unchanged.
- `read_section` includes only embeds and links starting inside the selected
  lines, excluding additional context lines. Ambiguous selections return
  no analysis items. Comments are note-wide. `get_note_context` covers
  the requested note only. Outline and analysis pagination are independent.
- Each page holds up to four items with a 256 KiB analysis budget. Search
  and context keep their existing 256 KiB combined response limit. Pass
  `analysis.next_offset` as `analysis_offset` on the same request until null.
  Pass `analysis.snapshot` as `analysis_snapshot` to detect changes to the
  ordered note and comment versions across pages. On `snapshot_changed`,
  restart at zero. Keep other pagination arguments unchanged.
  A new search can rank notes
  differently as analysis completes. For a stable target, page a specific
  note using `get_outline` and its revision.

### Vault path rules

Pass exact vault-relative paths from the tools, using `/` separators and at
most 4,096 UTF-8 bytes. Direct tool paths are literal. Markdown destinations
are URL-decoded once. Within a note, `/` starts at the vault root and `../`
can reach a parent inside that vault. Neither can reach the host filesystem.

The reader and Headless exporter skip dot-prefixed entries, links, files with
multiple hard links, control characters, Windows device names such as `NUL.md`,
DOS short-name patterns such as `OBSIDI~1`, trailing dots or spaces and
Windows-reserved characters (`< > : " \ | ? *`). These rules apply even on
Linux. A legitimate file with such a name will be invisible until renamed.
The reader opens each component relative to a directory handle, checks the
opened file before reading, and uses only the fixed `.obsidian/daily-notes.json`
lookup for daily settings.

Deployment configuration is trusted. Mount only dedicated vault directories.
Keep credentials, unrelated files and nested mounts outside them. Each approved
remote image origin is a separate trust boundary as described
[below](#remote-image-reads).

### Note discovery

Use `find_notes` when you remember a name or part of a path. It checks
indexed Markdown files in one vault. It ignores case and accents, ranks
exact matches ahead of prefixes and substrings, and breaks ties by exact
path. Duplicate names and aliases remain separate choices. Use `search_notes`
for natural-language questions about the contents.

Both `find_notes` and `list_recent_notes` return `notes` with exact paths,
titles, aliases, UTC modification times and indexed revisions. Pass the
path and revision to `get_outline` or `read_section` to detect a later edit.
The title comes from YAML `title`, the first level-one heading, or the
filename stem, in that order. YAML `aliases` (or `alias`) accepts a string
or a list. The reader allows 16 KiB of frontmatter, 32 aliases totaling
4 KiB and 512 bytes per name. Invalid or oversized metadata yields a
`warning` and the note's ordinary text stays searchable.

For recent notes, `since` is inclusive and `before` exclusive. Supply
timestamps with a UTC offset or `Z`. Equal times sort by path. Desktop
mounts use local filesystem times. Headless exports preserve the replica's
modification times, including for files exported before the upgrade.
These times cannot identify who edited the note.

Daily ranges include both dates and use the same [daily note settings](#daily-notes)
as `read_daily_note`. Each item in `days` includes `date`, `path` and a
`status` of `found`, `missing` or `error`. Only `read_daily_notes` returns
`content`. Request at most 16 calendar days per read, counting gaps.
The 256 KiB per-note and 1 MiB combined content limits apply. A failed day
doesn't consume the remaining budget. Neither tool creates missing notes.

Name and recent-note pages default to 20 results with a maximum of 50.
Daily listings default to 31 days with a maximum of 31. To continue, pass
`next_cursor` as `cursor` with the original vault and filters until it is
null. Restart without a cursor after an index generation change or reader
restart. A cursor cannot be reused for another vault or query.

### Tasks and reviews

Use [the weekly review prompt](docs/weekly-review.md) to combine daily notes,
tasks and observed changes. Both tools are read-only and scoped to one vault.

#### Find tasks

`list_tasks` returns Markdown list checkboxes in path and source order. For
example, find open tasks due in the first week of April in a project folder.

```json
{
  "vault": "Example",
  "status": "open",
  "folder": "Projects",
  "tags": ["work"],
  "date_field": "due",
  "start_date": "2024-04-01",
  "end_date": "2024-04-07"
}
```

- `[ ]` is `open` and `[x]` or `[X]` is `completed`. Other single characters
  are `custom`. Use `"marker":"/"` for exactly `[/]`. Omit both filters for all.
- `delete_on_completion` identifies the Tasks fields `🏁 delete` and
  `[onCompletion:: delete]`. The optional writer requires `content_hash`
  and zero subtasks to complete these tasks.
- `path` selects one exact note. `folder` includes descendants. Each of up
  to 16 `tags` must occur on the task line or in the note's frontmatter.
  Nested tags match by default. Set `include_subtags` to false for exact tags.
  The result's `tags` field lists the inline tags.
- Date bounds are inclusive ISO calendar dates. Either bound works alone.
  The default field for bounds is `due`. Specifying only `date_field` selects
  tasks that have that date. Omit all date filters to keep undated tasks.
  Dates come from explicit markers followed by `YYYY-MM-DD` on the checkbox
  line. Bare dates, filenames and file times do not establish a task date.

| Field | Marker | Example inline field |
| --- | --- | --- |
| `due` | 📅 | `[due:: 2024-04-03]` |
| `scheduled` | ⏳ | `[scheduled:: 2024-04-02]` |
| `start` | 🛫 | `[start:: 2024-04-01]` |
| `created` | ➕ | `[created:: 2024-04-01]` |
| `done` | ✅ | `[completion:: 2024-04-07]` |
| `cancelled` | ❌ | `[cancelled:: 2024-04-06]` |

**Categories and subtasks**

To find open top-level tasks in a category across daily notes, try

```json
{
  "vault": "Example",
  "folder": "Daily Notes",
  "heading_path": ["Tasks", "Home"],
  "depth": 0,
  "status": "open"
}
```

- `heading_path` uses the same exact, case-sensitive titles as `read_section`.
  One title matches at any level. Two to six titles give the full path
  from the root. All matching sections contribute, with each task returned
  once. Set `include_subheadings` to false for the selected section alone.
- To distinguish repeated headings, use `get_outline` and pass the note's
  `path`, `revision` and the heading's `start_line` as `heading_line` instead
  of `heading_path`. Each outline heading includes `direct_task_count`
  and `direct_end_line`, excluding subsections. This also locates categories
  that contain no checkboxes. A missing title filter yields no tasks.
- Rows stay in source order. `depth` counts ancestor checkboxes, starting at
  zero. `parent_line` points to the nearest enclosing checkbox through any
  ordinary bullets. `child_count` counts direct children. These fields
  describe the original note even when filters or paging omit relatives.
  `heading_line` identifies the innermost heading, or is null before the first.
- For a task at line 12, pass the row's `path`, `revision` and
  `"parent_line":12` for its immediate children. Add
  `"include_descendants":true` to include grandchildren and deeper levels.
  Neither query includes the parent. Heading and checkbox nesting are independent.
- Line selectors require both `path` and `revision`. Selecting a stale
  indexed revision or the wrong kind of line returns an error. Refresh
  `get_outline` or `list_tasks` to get current locations. Revisions apply
  to the whole note. Line numbers can change after any edit.

To distinguish task groups separated by prose, use `list_blocks` with
`kind: "list"`. Each task has a `block_ref`, `content_hash` and its immediate
`list_ref`, `list_line` and `list_end_line`. Pass a list's `block_ref` as
`list_ref` with `path` and `revision` to `list_tasks` to return direct members.
Nested checkboxes belong to their own lists. Read an entire list or task
subtree with `read_section` using its `block_ref`.

Alternatively, use `path`, `revision` and one-based `line` as `start_line` with `read_section`
and pass `end_line` for the whole list item, including continuation lines,
ordinary children and all subtasks. `text` covers the first line after the
checkbox. `truncated` signals a shortened field or omitted inline image data.
Pages default to 20 tasks and stop at 50 tasks or 256 KiB of task rows.
Follow `next_cursor` until null, retaining the filters. An index generation
change invalidates a task page cursor.

#### Track observed changes

1. Call `list_changes` with just `vault`. This establishes a baseline at the
   latest complete scan. Save `next_cursor` even when `changes` is empty.
2. Later, call it with the same vault and `cursor` set to that token. Each
   event includes `path`, `kind`, UTC `observed_at` and the available previous
   and current revisions. The default limit is 20, maximum 50.
3. While `has_more` is true, continue with `next_cursor`. Save the last token
   for the next review. With Redis enabled, this cursor survives reader and
   Redis restarts. It expires if the checkpoint is lost, you fall behind the
   2,048-event history, or a single batch exceeds capacity. Without Redis,
   restarting the reader also expires cursors. On expiry, establish a new baseline and reconcile
   current notes. Historical removals cannot be reconstructed from timestamps.

Changes describe the visible Markdown index. `created` means newly indexed,
`modified` means different content, and `removed` includes notes that became
ineligible. A `renamed` event gives the original `previous_path`, destination
`path`, both revisions, `rename_basis` and `similarity`. Compare the revisions
to tell whether the contents changed during the move.

To follow one top-level YAML key, pass the same `property_filter` on each
`list_changes` call. For example, use
`"property_filter":{"property":"status","from":"draft","to":"review"}`.
The optional `from` and `to` match typed values. The outer `kind` describes
the note. The nested `property_change` reports the key, change kind and
available types. The limit counts journal entries before filtering, so
continue on `has_more` even when a page is empty. See the
[property event guide](docs/note-events.md#watch-a-frontmatter-property)
for null handling, parse failures and subscription examples.

The watcher looks for a creation and removal in either order in the same
vault within four seconds. Search updates immediately. The journal can hold
those events and subsequent edits until the first complete scan after the
window closes. A rename takes the position and observation time of the
second event. A baseline established between the two sees only the later
creation or removal. Save the cursor even if nothing is ready yet.

- `exact` means a unique matching content revision with nonblank text.
  Copying a note and then deleting the original can look identical to a move.
- `similar` uses estimated overlap of distinct three-word sequences in the
  body, ignoring YAML frontmatter and embedded image data. Both notes must
  have at least 16 distinct sequences and be each other's clear best match.
  Scores from 0.75 to below 0.90 also require the same filename or first
  heading. Formatting changes can score 1.0 even with different revisions.
- Ambiguous pairs and different ISO daily note dates stay separate. Large
  reorganizations skip similarity matching above 4,096 candidate comparisons.

Intermediate edits between polls, timestamp-only changes, attachments and
generated captions are outside this history. Use `list_recent_notes` for
file times.

### Links and context

Use `resolve_link` when you have one [Obsidian link](https://obsidian.md/help/links).
It accepts a Wiki link, Markdown link, embed or bare destination. For
example, `[[Plan#Review|Next steps]]` links to the Review heading in Plan.
The text after the pipe is the display label. You can also use
`[Next steps](Notes/Plan.md#Review)`, `![[Plan#^decision]]` or a YAML alias.
Supply `source_path` for relative destinations and same-note links like
`[[#Review]]`. A link is never followed outside the requested vault.

For a resolved heading or block, pass the returned `path`, `revision`,
`range.start_line` and `range.end_line` to `read_section` with the same vault.
For a whole note use `get_outline` or `read_file`. The optional input
`revision` checks the indexed source for `resolve_link` and the specified
note for the other three tools. All four use the last published scan.

- Obsidian's [New link format](https://obsidian.md/help/settings) controls
  generated links. The reader accepts all three formats together. Wiki links,
  Markdown links and local images follow Obsidian's
  [vault-root precedence](https://forum.obsidian.md/t/absolute-link-path-has-higher-precedence-than-relative-path/69542/2).
  An unprefixed path tries the vault root, then the source directory, then
  a unique suffix or filename. Notes also support YAML aliases. Use `./Map`
  to force a sibling or `/Map` to force the root. Explicit relative steps
  must stay inside the vault and never fall back to another folder.
- Missing files return `unresolved`. Ambiguous names return `ambiguous`
  with `candidate_paths`. A unique note can still have a
  `missing_fragment` or `ambiguous_fragment`. Use `candidate_ranges` to
  choose between duplicate headings or blocks. Each list has up to 16
  alternatives. Check `more_candidates` for overflow. Nested headings use
  `#Parent#Child` and block IDs use `#^id`.
- `get_links` and `get_backlinks` return `links` with a nested `resolution`,
  source path, revision, one-based line, syntax, display label and embed flag.
  Repeated mentions are separate entries. Backlinks include links with
  missing sections when the target file is clear. Ambiguous files never
  receive guessed backlinks. Pass `next_cursor` as `cursor` to the same tool
  with the same vault, path and revision. Pages default to 20 occurrences
  and stop at 50 or 256 KiB of serialized entries. Restart after an index change.
- `get_note_context` groups direct neighbors by exact path, skips self-links
  and returns up to eight neighbors by default (1–20). Set `excerpt_length`
  to limit each excerpt, including the main note (1–4,096 characters,
  default 320). Excerpts stop at whole words and complete Wiki or Markdown links.
  A single oversized word can still be cut. An oversized first link yields `…`.
  For external HTTP(S) Markdown links, excerpts keep the readable label
  without the destination or title. For example, `[here](https://example.org)`
  appears as `here`. External embeds and autolinks remain hidden.
  Incoming excerpts start at the first referring line. Outgoing excerpts use
  the first link's unique section when available.
  Excerpts skip fenced `dataview` and `dataviewjs` blocks and inline code with
  the [default Dataview prefixes](https://blacksmithgu.github.io/obsidian-dataview/queries/dql-js-inline/)
  (`=` and `$=`). Queries are never executed. Use the returned line and
  revision with `read_section` to see the original Markdown.
  `unresolved_count` counts missing and ambiguous file destinations.
  If the neighbor limit or 256 KiB response budget leaves out neighbors,
  `more_neighbors` is true. Try shorter excerpts or use the paged link tools.
- Attachment resolution uses visible filenames only. Headless can resolve
  only what its export contains. For a local or inline image, pass the
  referring note's path, source revision and `image_index` to `read_image`.
  External HTTP(S) references are labeled `external` with query and fragment
  removed. Inline data is labeled `inline` with the payload omitted.
  The link tools make no network requests and never expand embeds recursively.

### Precise reads

Use `get_outline` to navigate a note. A heading's `parent_line` points to
its parent, and `end_line` includes all subsections. Pages contain up to
100 entries by default (1–200), counting headings first, then blocks,
images and videos. A page may end early at 256 KiB of combined image destinations.
Pass `next_offset` as `offset` with the same `revision` to continue.

Use `list_blocks` to browse structural entries in source order. Filter by
`kind` or use `parent_ref` for direct children. The default page size is 50
with a maximum of 100. Follow `next_offset` with the same revision. Set
`include_blocks: true` on `get_outline` to append `document_blocks` after videos.
The existing `blocks` array continues to report native Obsidian IDs.
References identify one occurrence in a vault, path and revision. A
`content_hash` covers the entire block including descendants, excluding the
file signature and trailing line breaks. Identical blocks can share a hash.
See the [writer](docs/limited-writes.md#block-references-and-conflicts)
for the separate discovery and review procedure. The [recovery guide](docs/writer-recovery.md)
covers diagnosing conflicts, regenerating previews and reversing a reviewed save.

For `read_section`, supply `vault`, `path` and one selector.

| Selector | Example | Selection |
| --- | --- | --- |
| Heading | `"heading_path":["Launch","Review"]` | Exact case-sensitive titles from root to leaf. A single title matches at any depth. Includes the heading itself. |
| Structural block | `"block_ref":"b1_…"` | Whole section, paragraph, task list, checkbox subtree or other discovered block. |
| Block | `"block_id":"decision-1"` | Paragraph or list item with a trailing `^decision-1`, or a block followed by that marker on its own. |
| Lines | `"start_line":25,"end_line":30` | One-based inclusive range. Omit `end_line` for a single line. |

For context around a search result, pass its `vault`, `path`, `revision` and
non-null `line` as `start_line`. Add `context_lines` (0–50) on each side.
Both tools reopen the current file and reject a supplied revision if the
bytes changed. Omitting `revision` reads the latest local copy.

The `found` result preserves original line endings and reports the actual
returned range. An `ambiguous` result gives the match count and up to 32
alternative ranges. Retry with a chosen range and the returned revision.
The 256 KiB limit applies to the entire source file.

The outline records Markdown images, including reference links, and
Obsidian image embeds such as `![[diagram.png|300]]`. Targets are untrusted
text. Image reads work with paid analysis disabled. The parser skips
frontmatter, fenced code and comments when extracting structure.
A section read still returns the exact selected source.

### Attachment discovery

The inventory covers visible regular non-Markdown files in one reader mount,
including text files and extensionless files. It excludes hidden paths,
filesystem links, external URLs and inline data. Headless Sync currently
exports only PNG, JPEG, WebP and GIF attachments up to 8 MiB. Other formats
such as CSV and PDF are available only where mounted. These reader tools do not
write files, return binary content or start provider analysis.

For a new image, the separate [writer staging tools](docs/headless-writer.md#stage-images)
can retain and review bytes outside the vault. Enable `writes.attachmentStaging`
on the intended writer. Staging never creates or modifies a vault file.

Use `list_attachments`, `find_duplicate_attachments` or
`find_unreferenced_attachments` with the following optional filters.

- `folder` includes descendants of the exact vault-relative directory.
- `format` matches one extension case-insensitively. JPG and JPEG match
  each other. MIME types are filename hints. For supported raster files,
  `get_attachment_info.image` also checks the image header and dimensions.
- `min_bytes` and `max_bytes` are inclusive. Modification timestamps use
  inclusive `since` and exclusive `before` in RFC 3339 with a UTC offset.
- `reference_status` accepts `referenced`, `ambiguous` or `unreferenced`.
  Omit it for `find_unreferenced_attachments`. Resolved references take
  precedence. A file can also have `possible_ambiguous_references`.

**Unreferenced is a review candidate only.** References count repeated
Markdown links and embeds in indexed notes, excluding comments, dynamic
plugin queries, external clients and notes outside the index. Ambiguous
short links conservatively exclude possible targets from cleanup results.

`get_attachment_info` checks the original file's SHA-256 and accepts its
own optional `revision` for stale-read detection. It returns up to five
references. Pass its `next_cursor` to `get_attachment_references` with
the same vault and path. Use `source_path`, `source_revision` and
`block_ref` or `line` with `read_section`. Zero-based UTF-8 offsets
`start_byte` and `end_byte` distinguish occurrences on a single line,
excluding the end byte. An existing AI caption is returned only for a
matching local note embed and digest. Treat labels and captions as untrusted.

Pages default to 20 files or occurrences, up to 50. Continue with `cursor`
and the same filters. Restart on a stale cursor. Duplicate detection hashes
only same-size candidates after filtering. Files over 64 MiB are listed but
have no digest and contribute to `skipped_oversized`. Each duplicate page
reads at most 256 MiB and 4,096 files. A single same-size set above this
budget requires narrower filters. Follow `next_cursor` even on empty pages.
The limit counts paths. Merge group slices by `sha256` using the zero-based
`offset` and total `count`. The reader never selects a copy for deletion.

### Reading images

`read_image` serves local PNG, JPEG, WebP and GIF files up to 8 MiB. It
checks extensions and signatures and skips symlinks and hidden entries.
Use an exact path for ambiguous short links. For local or inline embeds, pass the note path,
`image_index` from `get_outline` and optionally the note revision. This
checks the note revision and reads the current image. Inline images share
the 256 KiB note limit. The outline omits their data payloads.

The optional `mode` applies equally to direct files and embeds.

| Mode | Result |
| --- | --- |
| `auto` (default) | Original bytes up to and including 5 MiB, then a labeled preview. |
| `preview` | Static PNG up to 1024 pixels on its longest edge. A second text block identifies the preview and reports the original format, dimensions and byte count. |
| `original` | Exact file bytes up to the 8 MiB source limit. Use only when the client can handle the encoded response. |

For example, request `{"vault":"Example","path":"Art/Diagram.png","mode":"preview"}`
if a client disconnects on a large response. Base64 increases the payload by
roughly a third. The [tunnel limit](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels#limits)
applies to the complete envelope. The 5 MiB cutoff is a conservative reader
policy. Other clients and intermediaries can have different limits.

Previews run locally one at a time. Retry a busy response. The reader rejects
previews over 24 million source pixels, 16,384 pixels per side or 128 MiB
of decoded pixels. It returns a tool error if preview generation fails.
Previews leave the vault, original image analysis inputs and cache keys unchanged.

### Image metadata

`get_image_metadata` accepts the same target as `read_image`. Pass a local
attachment path or a note path with `image_index` and optional note `revision`.
It returns `format`, `mime_type`, `width`, `height`, `size_bytes` and `sha256`
from the original encoded image, before display rotation or resizing. It
works independently of AI settings. Remote embeds use the same origin checks
and temporary cache as `read_image`. Direct URLs are rejected.

`get_image_description` and bundled analysis results also include `metadata`
when local or inline image bytes were available during indexing. Automatic
remote indexing sends the URL to the provider and has no local bytes to
inspect. Use the metadata tool for an approved remote embed. The URL might
have changed since the caption was generated.

### Remote image reads

Remote fetching is **off by default**. To opt in, add `remoteImages` to
the relevant vault entry in ignored `values.local.yaml`. For standalone
configuration see [config.example.yaml](config.example.yaml). No OpenAI
key, Redis or paid analysis is needed.

```yaml
remoteImages:
  - origin: https://images.example.org
  - origin: http://photos.home.arpa:8080
    privateAddress: 192.168.1.50
```

Use an exact lowercase HTTP(S) origin with an optional nondefault port.
Omit paths, credentials, query strings and wildcards. Prefer HTTPS. For
a LAN server, supply its specific RFC 1918 or IPv6 unique-local address.
The pod connects directly to that IP and uses the origin hostname for
the HTTP Host header and TLS verification. A literal private IP in the
origin still requires the matching `privateAddress`. The service must be
reachable from the pod. Loopback, link-local and metadata addresses
cannot be enabled this way.

Only approve dedicated image hosts. **Any note in that vault can reference
any path and query on an approved origin.** A cache miss sends the request
from the reader's network. That can disclose the reader's address and
request timing. Avoid administrative endpoints, secrets in URLs and
services that change state on GET. Treat downloaded content as untrusted.

Use `get_outline` to identify the image, then call `read_image` with the
note path, `image_index` and preferably the returned `revision`. A URL
cannot be supplied as the tool's path. The reader reopens the note before
cache lookup. An uncached request checks all returned public DNS addresses,
pins the connection, verifies HTTPS certificates, and disables proxies,
redirects and automatic retries. It sends no API keys, cookies or referrer.
The request has a 12-second deadline. Even in original mode, remote reads
require HTTP 200, a supported image MIME type, matching signature, up to
8 MiB and a decodable static image or first frame within the preview limits.

The chart mounts a dedicated 128 MiB [emptyDir](https://kubernetes.io/docs/concepts/storage/volumes/#emptydir)
at `/run/obsidian-images` only on the reader when enabled. Its root filesystem,
vaults and other mounts remain read-only. Compose provides a private tmpfs.
Keys hash the vault, normalized URL including its query, and address pin.
All modes share cached source bytes. A successful read stays cached until
eviction or pod replacement, even if the image changes at the same URL.
A failed fetch stores a safe error category or HTTP status for five minutes.
URLs, remote error bodies and response headers are excluded from cache records.
The reader evicts oldest entries to stay within 96 MiB and 512 entries.
A Kubernetes container restart retains the cache within the same pod.
Replacing the pod clears it. The persistent Redis caption cache is separate.

After deploying, [restart the Gateway and refresh the connection](#adding-obsidian-tools)
to pick up the updated tool description and open-world annotation.

### Optional video metadata

The reader recognizes YouTube links and embeds even with lookups disabled.
Paste a URL such as `https://youtu.be/aBc_1234-XY?t=7`, use a Markdown
link like `[Watch](https://www.youtube.com/watch?v=aBc_1234-XY)`, or
embed it with `![](https://youtu.be/aBc_1234-XY)`. Reference links,
angle-bracket autolinks, Wiki links and embeds, HTML anchors with a quoted
`href` and standalone iframes with a quoted `src` also work. Use HTTP or
HTTPS watch, short, Shorts, live, embed or privacy-enhanced embed URLs.
Playlist-only URLs, unused reference definitions, code samples and comments
do not start jobs.

Each occurrence gets a zero-based `video_index` in source order, independent
of image indices. Refresh saved outlines after upgrading because earlier
links can shift video indices even when the note revision is unchanged.
With metadata or Gemini enabled, newly recognized links in existing notes
can consume quota or trigger paid analysis under the same limits as embeds.

1. Enable the [YouTube Data API v3](https://developers.google.com/youtube/v3/getting-started)
   and restrict a dedicated API key to that API. Copy the YouTube Secret
   document from [secrets.example.yaml](secrets.example.yaml) into ignored
   `secrets.yaml`. Fill in `apiKey` privately. The deployment helper syncs
   every document in the file, so omit unused examples.
2. Add the following field to each desired vault in
   `values.local.yaml`, preserving its existing storage and Sync settings.

   ```yaml
   videoMetadata: [youtube]
   ```

   The [shared media service](docs/media-service.md) mounts only `apiKey`
   from `youtube.secretName` (default `obsidian-mcp-youtube`).
3. Follow the [media upgrade steps](docs/media-service.md#upgrade-an-existing-obsidian-installation). For new tool discovery, follow the
   [Gateway restart instructions](#adding-obsidian-tools). Check
   `get_index_status.video_metadata` for counts of distinct videos by state,
   Redis hits and provider attempts.

**Privacy and quota.** Anyone able to edit an opted-in note can trigger a
lookup. The reader sends video IDs to the fixed YouTube
[`videos.list` endpoint](https://developers.google.com/youtube/v3/docs/videos/list)
with the key in a header. Note text, vault paths and URL parameters stay
local. Even an unlisted video ID may be sensitive. The worker requests
publicly accessible metadata only, without visiting link destinations,
following redirects, downloading media or obtaining transcripts.

The first 32 recognized video references per Markdown note and 1,024 per vault in
path order are eligible. Duplicate IDs in a vault share one job and a Redis
key. Cache hits bypass batching. The first uncached lookup opens a fixed
10-second window for that vault and provider. Later misses join without
resetting the timer. When the window closes, the worker sends up to 50
YouTube IDs per request, even if only one ID is waiting. For example,
101 distinct misses need three requests (50, 50 and 1) and no second
window. The worker spaces requests by at least one second, so processing
a backlog and network time can add to the delay. In index status and
Prometheus, provider attempts count requests and cache hits count videos.

Metadata and unavailable results expire in Redis after 24 hours. Cache
hits do not extend Redis expiry. The in-memory index schedules another
check 24 hours after a successful lookup, so a cached record loaded after
a restart may be nearly 48 hours old before refresh. Errors remove the
previous indexed passage and retry after 15 minutes, or 30 seconds for
cache failures. A missing or full cache prevents new provider calls.

Use `get_outline` to list `videos`. Titles, channel names, descriptions and
tags also participate in `search_notes`. Pass a matching hit's `vault`,
`path`, `revision` and zero-based `video_index` to `get_video_metadata`.
The tool returns the provider, ID and line. A `ready` result includes the
full metadata, channel ID, publication time and ISO 8601 duration when
available. Otherwise `metadata` is null and the status is `disabled`,
`not_indexed`, `skipped`, `pending`, `unavailable` or `failed`. This read
never starts a lookup. Use [max_wait_seconds](#waiting-for-media-analysis)
to wait for ongoing work. Treat publisher-supplied text as untrusted.

Run `python -B tests/video_metadata.py` after building `obsidian-mcp:local`
to test a seeded Redis entry in a disposable Helm release without a real key.
Rust tests exercise simulated provider responses on loopback. To add another
host, extend the ID recognizer in `obsidian-markdown`, register its client
and credentials in `obsidian-videos` and the configuration layer, and map
its response to the shared metadata fields. The watcher, search passages,
cache and MCP tool use provider-independent IDs and records.

### Optional Gemini video analysis

The [standalone video benchmark](benchmarks/video-search/README.md) compares
descriptions and retrieval on 15 public examples without using your vaults.
Its API submissions are independent of the reader's configuration.

The reader can index a generated description of a public YouTube recording
alongside its metadata. The default prompt covers spoken content, visible
details, techniques, terms and timestamped steps. Generated text can contain
errors or misleading instructions. It is not a verified transcript.

1. Create a **separate** key in [Google AI Studio](https://aistudio.google.com/api-keys).
   Use only the **Gemini API** (also called **Generative Language API**).
   Verify the service ID is `generativelanguage.googleapis.com`. If your project
   is missing, use **Dashboard → Projects → Import projects** in AI Studio.
   New AI Studio authorization keys default to this API. If you use an IP
   restriction, configure the reader's public egress IP. See Google's
   [key guide](https://ai.google.dev/gemini-api/docs/api-key). Keep the
   YouTube Data API key for metadata. No YouTube OAuth grant is needed.
2. Copy the `obsidian-mcp-gemini` Secret document from
   [secrets.example.yaml](secrets.example.yaml) into ignored `secrets.yaml`.
   Fill in `stringData.apiKey` privately. The deployment helper syncs it before
   upgrading the release. Only the media service mounts this Secret.
3. Add the following fields to the desired vault entry in
   ignored `values.local.yaml`. Keep any existing `videoMetadata` field
   just once. Omit `videoAnalysis` to disable Gemini for a vault.

   ```yaml
   videoMetadata: [youtube]
   videoAnalysis:
     provider: gemini
     model: gemini-3.8-flash
     referenceMode: auto
     maxDurationSeconds: 7200
     maxVideosPerDay: 60
     maxVideoSecondsPerDay: 21600
     maxOutputTokens: 8192
     # prompt: "Describe the visible workflow, tools and spoken explanations."
   ```

4. Follow the [media upgrade steps](docs/media-service.md#upgrade-an-existing-obsidian-installation).
   The six settings after `provider` show the defaults.
   Keep prompts free of secrets. Helm stores them in a ConfigMap.

`referenceMode` selects how Gemini processes the video part of a
[`generateContent` request](https://ai.google.dev/api/generate-content).
Use `auto` for provider selection, `static` for fixed-rate frame sampling or
`agentic` for model-directed navigation. Choose a mode the selected model
supports. The worker submits one standard request per uncached video in the
background. The YouTube metadata batching window is independent of Gemini.

**Privacy and cost.** Anyone who can edit these notes can trigger requests.
The background worker uses the published visibility, live broadcast flag
and duration from YouTube metadata. Missing visibility in older cache
entries delays eligibility until the next successful metadata refresh.
Unknown, zero and over-limit durations are skipped. The
[Gemini API](https://ai.google.dev/gemini-api/docs/video-understanding#youtube)
receives a canonical public YouTube URL, processing mode and prompt.
All modes check the duration reported by YouTube before submission. Only
`static` sends an end offset. `auto` and `agentic` request the full video,
so stale metadata can make the duration estimate inaccurate.
Note contents, original URL parameters and paths stay local. Google lists
different data-use terms for free and paid tiers on its
[pricing page](https://ai.google.dev/gemini-api/docs/pricing).

**Budgeting short clips and longer tutorials.** Each vault defaults to
60 requests and six hours of video per UTC day, with two hours per video.
Adjust `maxVideoSecondsPerDay` (1–7,200,000) and `maxVideosPerDay` on its
`videoAnalysis` entry. For example, a 30-minute pool
with a 60-request ceiling allows 60 ten-second clips, 30 one-minute clips,
two 15-minute tutorials or a mixture. The request cap bounds the number of
prompts and responses. The time cap bounds video and audio input. Neither
guarantees a particular bill.

```yaml
videoAnalysis:
  provider: gemini
  maxDurationSeconds: 900
  maxVideosPerDay: 60
  maxVideoSecondsPerDay: 1800
```

Each uncached attempt reserves one request and the video's full duration
from YouTube metadata in one Redis operation. Failed calls still count.
If only part of today's seconds remain, the worker defers videos that
do not fit (`daily_duration_limit`) until midnight UTC and continues
checking shorter clips. An uncached video longer than the entire daily
allowance is skipped (`exceeds_daily_duration`). The request cap alone
produces `daily_limit`. Cache hits use neither allowance.

Redis tracks attempts and seconds per vault per UTC day. Restarting the
reader or changing settings preserves both counters. Durations for requests
made before upgrading to this version are unknown and count only toward
the request cap. Deleting Redis data or renaming the vault resets both. The limits are
1–1,000 attempts per day, 1–7,200 seconds per video, 128–8,192 output tokens
and 8,192 UTF-8 bytes per prompt. Dollar costs vary by model and usage.
The worker skips paid calls if it cannot reserve the result and daily allowance.
Successful analyses persist in Redis by vault, provider, video ID, duration,
model, reference mode, prompt and output limit. Changing these inputs selects
a fresh entry. Results from before explicit mode selection are recomputed
on the next eligible scan and count toward the daily limits.
A same-length edit to a video with an unchanged ID can leave a cached result
stale. Removing a link or embed drops its search passage but keeps the cached result.

Only transient network failures such as timeouts and connection resets
schedule another Gemini request. A job can retry twice, after one minute
and then 15 minutes. Each retry uses the same daily budget checks. A timeout
can happen after Google received a request, so both calls could be billed.
HTTP errors (including 403, 429 and 5xx) and invalid responses stop the job.
A missing key defers work until a usable credential appears. Waiting for a key,
budget, Redis or a provider cooldown before submission consumes no Gemini request.

Redis also remembers `permission_denied`, `truncated` and `no_analysis` for
the same analysis inputs. They survive a pod restart or a re-added link or embed.
Changing just the API key or spending limits leaves these entries in place.
Other failures remain stopped for the current job. Recreating that job
after fixing credentials or provider availability lets it run again.

Use `search_notes` and pass the result's `video_index` to `get_video_metadata`.
The top-level `status` describes metadata retrieval. Metadata can be ready
and searchable even when analysis fails. The `analysis` field is null if
analysis is disabled or the reference is untracked. Otherwise, check `analysis.status`.

| Status | Meaning |
| --- | --- |
| `ready` | `analysis.text` contains the full generated description. |
| `pending` | Waiting for metadata, queued or processing. |
| `skipped` | Metadata is unavailable or the video is ineligible. |
| `deferred` | Waiting for a key, budget, cache availability or a provider cooldown. |
| `retrying` | A transient network error scheduled another attempt. |
| `failed_permanently` | No more attempts will run for this job. |

For skips, delays and failures, `analysis.reason` returns a code such as
`duration_limit`, `permission_denied` or `network_retries_exhausted`.
The tool omits raw provider errors and leaves `analysis.text` null until ready.
See `get_index_status.video_metadata.analysis` for the model, limits, state
counts, cache hits, attempts and reported tokens. The aggregate `failed`
count includes both retrying and permanently failed jobs. The optional Prometheus
endpoint publishes `obsidian_mcp_video_analysis_*` metrics. Read tools
never initiate generation.

### Optional image analysis

To enable **paid** [Chat Completions](https://developers.openai.com/api/docs/guides/images-vision?api-mode=chat)
for one vault, add this to its entry in the ignored `values.local.yaml`,
alongside `name` and either `headless` or `hostPath`.

```yaml
imageAnalysis:
  provider: openai
  # Optional overrides. The first four show the defaults.
  # model: gpt-6-luna
  # detail: auto
  # maxCompletionTokens: 4096
  # maxImagesPerNote: 256
  # prompt: "Describe the diagram and transcribe its important labels."
```

Only `provider` is required. The media service uses `gpt-6-luna` and the
[benchmark's evidence prompt](benchmarks/image-search/README.md) with
automatic image detail and a 4,096-token completion cap. Each vault can
override the model, prompt, detail (`low`, `auto` or `high`) and cap (1–4,096).
The model controls reasoning and sampling. Remove any `temperature` option
before upgrading. The chart and standalone reader reject it.

With [settings-based cache invalidation](#persistent-result-cache) enabled, changes
to effective defaults can trigger paid reanalysis of existing images.

Copy the `obsidian-mcp-openai` document from [secrets.example.yaml](secrets.example.yaml)
to ignored `secrets.yaml` and fill in `stringData.apiKey`. Use a dedicated
API key. The deployment helper creates or updates the Secret in `mcp`.
For a different name set top-level `openai.secretName`. The media service
mounts only its `apiKey` field. Rotations take effect on cache misses.
[Standalone reader configuration](config.example.yaml) uses the `mediaService`
mapping and a map of vault names under `imageAnalysis`.

Follow the [media upgrade steps](docs/media-service.md#upgrade-an-existing-obsidian-installation)
and the [Gateway refresh steps](#adding-obsidian-tools).
See [writer media review](docs/headless-writer.md#media-review-before-approval)
for optional analysis before approving edits.
Omit `imageAnalysis` on vaults that should stay local. Opting in queues
existing and future Markdown embeds. OpenAI receives the image bytes or
the complete HTTP(S) URL including query parameters, plus the prompt.
For automatic analysis the provider fetches remote images. The worker
skips hostnames with a configured private pin across all vaults, nonpublic
IP literals and common local names. Other hostnames can still resolve
privately, so check their suitability before opting in. The origin allowlist controls
explicit reads and [opt-in remote writes](docs/headless-writer.md#remote-image-writes).
Only enable analysis for vaults whose images and URLs you can share.
URLs may include access tokens. No surrounding note text is included.
Requests set `store: false`. Each uncached image can incur a charge.
The worker considers the first `maxImagesPerNote` embeds in each note,
in source order (default 256, allowed 1–1,024). Unresolved links count
toward this limit. Later embeds count as skipped and remain available
through `get_outline` and `read_image` under the usual read rules. Changing
this limit leaves existing cache keys intact. It does not cap spending across
notes, retries or edits.

The independent [image search benchmark](benchmarks/image-search/README.md)
compares models, prompts and token limits on public examples. Its spending
limit applies only to the experiment.

One worker processes images independently of Sync readiness. The
[Chat Completions client](crates/obsidian-images/src/openai/client.rs)
uses `async-openai` with a 45-second timeout and a 128 KiB response limit.
The worker controls retries, so the SDK makes at most one attempt per cache miss.
`get_sync_status.image_analysis` counts each embed. Missing or ambiguous
links and disabled vaults count as skipped. The `failed` count includes
`failed_permanently`, the subset with no scheduled retry. Only retryable
failures contribute to `next_retry_at`.

Invalid image data, refusals, incomplete captions and provider rejections (HTTP 400, 413, 415 or 422)
stop the job. `get_image_description` and bundled analysis report
`failed_permanently` and `retryable: false` with a sanitized reason.
Editing prose or reordering the same rejected image within a note keeps
that result without another failure event. Change the URL, replace the
inline data or update the local attachment to trigger a fresh check.
If a remote endpoint is repaired at the same URL, the running reader
doesn't probe it again. A fresh reader index can retry once the media
service's 24-hour rejection cache expires.

The worker retries a busy or unavailable cache, unavailable media service
or full queue after 15 seconds. Provider transport and server errors get
at most two more attempts, 15 minutes apart. An invalid result, a failed
cache write after analysis or an uncertain submission stops the job.
If the service already gave the reader a ticket, the reader retries the
lookup on that ticket without resubmitting the image or video.
Editing prose keeps captions and retry times for unchanged images at the
same embed index.
A shared authentication or rate-limit failure pauses new API calls while
cache hits remain available. A changed key releases these waits early.

`search_notes` ranks each note using its text and any generated image
descriptions together. Markdown image titles, alt text and Obsidian embed
aliases are searchable even with analysis disabled. Search skips embedded
image data URLs when indexing and building snippets. Set `excerpt_length`
to limit each snippet (1–2,048 characters, default 240). For example,
`{"query":"harbor","excerpt_length":800}` gives more context around each
match. Snippets break at whitespace and prioritize the matched word or
phrase. An unbroken string or a match longer than the limit can still be cut.

### Search order and pagination

`search_notes` reports `total_matches` across all pages, `has_more` and
`next_cursor`. The default page size is 10 and the maximum is 50. While
`has_more` is true, pass `next_cursor` as `cursor` on the next call with
the same vault, search criteria and sort. A short page can still have
more results. The last page has a null cursor. If a searched vault's
index changes or the reader restarts, start over without the cursor.

For example, to find the latest daily notes mentioning a book, use

```json
{"vault":"Example","folder":"Journal","source":"note_text","phrase":"library book","sort":"daily_date_desc","limit":10}
```

- `relevance` is the default. Filter-only matches use vault and path order.
- `daily_date_desc` sorts by the calendar date in each vault's configured
  daily-note path, newest first. Hits with an exact matching path include
  `daily_date`. Other notes follow the dated notes. Edits to older notes
  do not change their calendar order. Changing the layout invalidates
  cursors for this sort.
- `modified_desc` orders by indexed file modification time, newest first,
  and includes `modified_at` when available. `since` and `before` filter
  modification times regardless of the sort.

Date ties use relevance, then vault and path. To paginate media analysis
on one results page, keep its search cursor and page size fixed while
using `analysis_offset` and `analysis_snapshot`.

Each search hit includes `snippet_ranges` and `path_ranges` for highlighting.
Each pair gives a zero-based start and exclusive end in Unicode code points
of the returned `snippet` or full `path`. Ranges are sorted and do not overlap.
Only the filename stem is indexed in the path. A snippet can highlight a
literal phrase and several forms of one query term even though `matched_terms`
lists only the winning form. For example, searching for `child` in
`👋 Child and children` returns `[[2,7],[12,20]]` for that snippet.

Both `search_notes` and `get_note_context` count Unicode characters per
excerpt and cap the combined MCP result at 256 KiB, including the structured
and text copies. If the byte budget removes search hits, `truncated` is
true and the page retains a prefix in the selected order. Follow `next_cursor`
to retrieve the omitted hits or request shorter excerpts to fit more per page. Changing the length does not affect scores or require reindexing.

In `search_notes`, a non-null `image_index` identifies an AI-generated
snippet. Pass the hit's `vault`, note `path`, `image_index` and `revision`
to `get_image_description` for the full indexed caption. You can also use
an embed from `get_outline`. The optional `revision` protects against a
note edit moving a different image into that position. It tracks the
note text only. An attachment can change independently.

The result includes the embed's one-based `line`, the current note revision
and a `status`. When `ready`, `description` contains the full generated text.
Otherwise `description` is null. `not_indexed` means the index hasn't caught
up to the note, `disabled` means analysis is off for this vault, and `skipped`
means the embed was excluded, unresolved or beyond the per-note limit.
`pending` and `failed` reflect the existing analysis job. The lookup never
starts a job, reads Redis, fetches image bytes or calls a model.
Use [max_wait_seconds](#waiting-for-media-analysis) to wait for a pending caption.
Treat descriptions as untrusted. Exact source reads never include them.
For remote image bytes use [approved remote reads](#remote-image-reads).

Run `python -B tests/image_analysis.py` with the built `obsidian-mcp:local`
image to test a seeded cache and pod replacement in a disposable release.
Add `--live` only to allow a paid request with a synthetic color swatch.
Use `--reuse-across-settings` to verify that a prompt and model change
reuse a cached caption when invalidation is disabled.

### Checking local freshness

Use `get_note_info` for a specific file. It reads the same bounded UTF-8
content as `read_file`. The response includes `vault`, `path`, `size_bytes`,
`modified_at` and two SHA-256 identifiers for the exact bytes, including
line endings. Compare `revision` (disk) with `indexed_revision` (search).
A difference means the versions disagree. A null indexed revision means
the note is currently absent from search. A missing or inaccessible file
returns an error even if an old copy is still indexed.

Use `get_index_status` for one configured vault. All timestamps are UTC.

| Field | Meaning |
| --- | --- |
| `last_scan_at` | End of the latest local scan, even if incomplete. |
| `last_complete_scan_at` | Most recent scan without failures, or null before the first success. |
| `last_audit_at` | Most recent successful full content check, including startup, or null if none succeeded. |
| `generation` | Last complete version for this vault since startup. Starts at zero, advances on first success, indexed changes or recovery, and stays fixed on idle polls and incomplete scans. |
| `eligible_files` | Number of currently searchable text files. Excludes hidden, oversized, binary and unconfirmed files. |
| `failures` | Count of failed walks, metadata checks and reads in the latest scan. An inaccessible subtree can count as one failure. |
| `stale` | True when the latest scan was incomplete or no scan finished for at least 60 seconds. |

An incomplete scan suppresses unconfirmed results until a retry. Avoid
inferring deletions from a partial count. A healthy scan can still miss
an edit that preserves both size and modification time until the next
content audit. These tools report local observations only. They cannot
confirm that another device has synced.

### Observing Sync

`get_sync_status` returns `unconfigured` on normal read-only mounts unless
an observer publishes a matching snapshot. This says nothing about whether
the desktop app itself is syncing. A successful pull can precede the local
index update. Compare `index` with the note revisions above when needed.
Observations expire after two minutes. Check `ready` for the decision the
reader makes before serving data. A desktop vault needs a healthy local
scan. A Helm Headless vault also needs a recent successful pull whose
export matches the index.

The reader exposes empty HTTP responses on `GET /livez` and `GET /readyz`
on the same listener as MCP. A 503 on readiness blocks data tools for the
affected vault and searches spanning all vaults. Use `get_sync_status`
and `get_index_status` to investigate, or scope a request to a healthy vault.
See [probe timing and recovery](docs/helm-headless.md#health-checks).

Helm provisions a retained 2 GiB private claim for each
[Headless sidecar](docs/helm-headless.md) and a separate 4 GiB claim for
each enabled author. Use `storage` to size a claim or `claimName` to
[reuse existing storage](docs/helm-headless.md#changing-replica-storage).
Each remote vault needs one [Secret](secrets.example.yaml). Its Markdown and image export
and status are mounted read-only into MCP. Keep one document per vault in
the gitignored `secrets.yaml`. Run `python tools/headless_login.py` in a
private terminal to [sign in for a selected vault](docs/helm-headless.md#sign-in-for-one-vault).
Each vault can use a different account and encryption password. The deployment
helper syncs its credentials [before each upgrade](#run-and-verify).
See the pilot instructions before enabling Sync.

The [isolated Headless Sync proof](docs/headless-proof.md) tested real
remote changes using two clients, a disposable vault and a separate reader.
It uses a standalone Compose file and never joins the ChatGPT tunnel.

### Search

The server builds an in-memory index of filenames and text before it starts
accepting connections. Search uses the same visibility rules and 256 KiB
file limit as reads. Search runs locally and the index is discarded when
the server stops. When used through ChatGPT, tool arguments and results
travel through the tunnel and can include note text.

The watcher polls every configured vault recursively, waiting two seconds
between scans. It compares modification times, sizes and (on Unix) file
identities so it can detect atomic replacements. It updates changed
files, and removes entries that disappear or become unreadable. It rechecks
contents about once a minute for saves that preserve both timestamps and
sizes. This works with Windows edits on Docker Desktop bind mounts. Results
can briefly reflect the previous version until a scan finishes.

Ask a question or supply keywords. Search folds case and accents, groups
English word forms such as `children` and `child`, and considers synonyms.
For unfamiliar words it also checks spelling, including transposed letters.
Ranking rewards matching more query terms, nearby words in query order,
filename matches and less common words. It discounts synonyms and spelling
corrections. Ambiguous words may match several meanings. When a vault is
specified, only that vault influences spelling corrections and scores.

Queries accept up to 512 characters and 24 distinct search terms. The default
is 10 results and the maximum is 50. Scores are relative to the query. The
line number points to the matching passage, starts at 1 and is null for a
filename-only match. Use the returned `vault` and `path` with `read_file` to
read the full text.

### Properties, tags and filtered search

The [writer](docs/limited-writes.md#properties-tags-and-aliases) supports reviewed edits to frontmatter properties, tags and aliases. The reader tools below remain read-only.

Use `get_note_info` to inspect a note's current `aliases`, `tags` and
`properties`. Check `warning` for skipped or incomplete metadata. The reader
preserves YAML strings (including dates), numbers, booleans, nulls, arrays
and objects. Property names are case-sensitive. The parser limits nesting
to eight levels, 512 nodes and 32 KiB of expanded strings and keys.

Tags combine inline hashtags and the YAML `tags` (or `tag`) field. Use a
string or list in YAML. The reader ignores code, Obsidian comments and
escaped hashes, folds tags to lowercase and keeps up to 256 distinct tags
per note, each up to 256 bytes.

For an indexed overview, call `list_tags` or `list_properties` with a vault.
Both return alphabetical pages of 50 entries by default, up to 100. Pass
`next_cursor` as `cursor` to the same tool and vault until it is null.
Restart paging if the index changes. Each note counts once per exact tag or
property. For example, `work/client` has its own count and doesn't increment
`work`. A property entry such as `{"name":"priority","count":3,"types":{"number":2,"string":1}}`
can help explain why a typed filter misses a note.

For example, to find launch plans modified in January, use `search_notes`
with these arguments.

```json
{
  "vault": "Example",
  "query": "launch schedule",
  "folder": "Projects",
  "tags": ["work"],
  "properties": {"approved": true, "priority": 2},
  "has_properties": ["owner"],
  "since": "2026-01-01T00:00:00Z",
  "before": "2026-02-01T00:00:00Z",
  "phrase": "design review",
  "exclude": ["obsolete"],
  "exclude_tags": ["archive"],
  "exclude_folders": ["Projects/Old"],
  "limit": 5
}
```

All positive filters must match. Any exclusion removes a note. Only eligible
notes influence spelling corrections, ranking and the result limit. Omit
`query` to browse by filters alone, for example
`{"vault":"Example","tags":["work"],"has_properties":["owner"]}`. These results
sort by vault and path with score zero. Supply a nonblank query or at least
one active filter.

- `folder` and `exclude_folders` cover a vault-relative directory and its
  descendants. Use forward slashes and match the path's case.
- `tags` requires every listed tag. Both `tags` and `exclude_tags` accept an
  optional leading `#`. By default `work` matches `work/client` but skips
  `workshop`. Set `include_subtags` to `false` for exact tags in both lists.
- `properties` compares each supplied top-level value exactly, including
  complete arrays and objects. A numeric `2` matches `2.0` and differs from `"2"`.
  `has_properties` requires the keys to exist, even when their values are null.
- `since` includes its starting instant and `before` excludes its ending
  instant. Both use RFC 3339 timestamps and the same file modification times
  as `list_recent_notes`.
- `phrase` and each `exclude` entry match a case-sensitive literal substring
  in the note text or an individual image description. A required phrase
  anchors the snippet. With filters alone, the line is null unless a phrase
  matched.

Each filter list or map accepts up to 16 entries. The `properties` filter
allows 32 KiB of JSON. Each literal accepts up to 512 characters.

### Daily notes

Each request reads `folder` and `format` from the vault's
`.obsidian/daily-notes.json`. Desktop mounts use the core plugin settings
directly. Headless picks up changes on the next successful pull when
**Core plugin settings** sync is enabled on the source device. No Helm copy
is required. [`headless.dailyNotes`](docs/helm-headless.md#daily-note-layout)
is an optional fallback if Sync has no settings file. The default is
`YYYY-MM-DD.md` at the vault root. Numeric patterns containing `YYYY`,
`MM` and `DD` are supported, including `YYYY/MM/YYYY-MM-DD`. Use
`read_file` for other formats or third-party plugin layouts. The date
argument always uses `YYYY-MM-DD`. A missing note returns an error and
is never created. Each page uses one layout. Restart pagination if it changes.

## Rust workspace

The root `Cargo.toml` defines shared dependencies, package defaults and lints.
All members use the root `Cargo.lock`. The application opens the configured
vaults and passes them to the MCP server. The vault library has no MCP or
HTTP dependency.

| Member | Responsibility |
| --- | --- |
| [apps/obsidian-reader-mcp](apps/obsidian-reader-mcp/src) | Load YAML, check mounts before startup and serve MCP over HTTP. |
| [apps/obsidian-writer-mcp](apps/obsidian-writer-mcp/src) | Plan batches through Docker Gateway or stdio with manual or automatic approval, offline or via a dedicated Headless author. |
| [crates/obsidian-edits](crates/obsidian-edits/src) | Plan revision-pinned task edits, [section edits](docs/limited-writes.md#position-move-and-rename-sections) and [opt-in text patches](docs/limited-writes.md#exact-body-patches), then validate the resulting Markdown structure. |
| [apps/tunnel-probe](apps/tunnel-probe/src) | Run only the echo tool over stdio without vault mounts or configuration. |
| [crates/mcp-probe](crates/mcp-probe/src) | Validate the nonce and issue a fresh receipt for both servers. |
| [crates/obsidian-fs](crates/obsidian-fs/src) | Check portable paths and open files relative to directory handles for vaults, Sync reports and the remote image cache. |
| [crates/obsidian-vaults](crates/obsidian-vaults/src) | Validate names, restrict filesystem access to open vault directories and resolve daily notes. |
| [crates/obsidian-markdown](crates/obsidian-markdown/src) | Parse source lines, heading ancestry, block IDs, image and video locations with no file or network access. |
| [crates/obsidian-http](crates/obsidian-http/src) | Configure shared TLS roots and disable redirects and automatic retries. |
| [crates/obsidian-videos](crates/obsidian-videos/src) | Fetch provider metadata and cache normalized records by video ID. |
| [crates/obsidian-images](crates/obsidian-images/src) | Resolve images and cache optional Chat Completions descriptions. |
| [crates/obsidian-cache](crates/obsidian-cache/src) | Reserve expensive work and reuse successful results by vault, version and input content in Redis. |
| [crates/obsidian-search](crates/obsidian-search/src) | Maintain an in-memory inverted index and rank matches in filenames and text. |
| [crates/obsidian-sync](crates/obsidian-sync/src) | Validate bounded, versioned status snapshots from an optional read-only mount. |
| [crates/obsidian-mcp-server](crates/obsidian-mcp-server/src) | Register MCP tools and define their input schemas, handlers and responses. |

Add a tool under `crates/obsidian-mcp-server/src/tools/` and register it
in `server.rs`. Keep transport settings in the application's `http.rs` and
vault-specific rules in `obsidian-vaults`.

The search library uses [moult](https://crates.io/crates/moult) for English
word forms and synonyms. Its compiled tables are extracted and normalized
from [Open English WordNet 2026](https://en-word.net/) by the Open English
WordNet project, licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
The application uses moult's tables unchanged.

Run `cargo fmt --all` to format the workspace using [rustfmt.toml](rustfmt.toml).
The shared Rust 2024 style uses four spaces, a 100-column target and LF line
endings. Run the following checks from the repository root. They work without Docker or
private configuration. Use `cargo test -p obsidian-vaults` to test one member.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

### GitLab CI

[The pipeline](.gitlab-ci.yml) checks application changes on branch pushes
and merge requests. An open merge request takes precedence over a duplicate
branch pipeline. Tool-only and benchmark-only changes skip these checks.
Tags and manual runs from the GitLab UI always run the pipeline.

Use a Linux container runner with the standard image user, network access
to the package registries, and GitLab 17.2 or later for the
[new-branch comparison](https://docs.gitlab.com/ci/yaml/#ruleschangescompare_to).
The jobs require no privileged runner, Docker socket, cluster, vault mounts
or API credentials.

1. `lint` runs rustfmt and Clippy on the Rust workspace.
2. In parallel, `build-and-test` runs the locked release tests, builds
   `obsidian-mcp` and runs both opt-in cache tests against a disposable
   loopback Redis. The Linux binary is a job artifact with a one-week expiry.
3. `smoke` downloads that artifact and runs the HTTP and MCP fixture against
   synthetic vaults. The CI fixture creates temporary links at `/vaults`
   and `/etc/obsidian-mcp` inside the disposable job container. For local
   verification use `python -B tests/smoke.py --local-fixture` after building
   the `obsidian-mcp:local` image.

Deployment remains a separate local operation.

## Set up a new checkout

Use Docker Desktop with Linux containers, the single-node `docker-desktop`
Kubernetes context, `kubectl` and Python 3.10+. Install Helm 4 or let the
[deployment helper](tools/deploy.py) download and checksum the official
[Helm 4.1.4 Windows amd64 archive](https://github.com/helm/helm/releases/tag/v4.1.4)
in `target/helm`. This version [supports Kubernetes 1.32](https://helm.sh/docs/topics/version_skew/).

```bash
if [[ ! -e values.local.yaml ]]; then
  cp charts/obsidian-mcp/values.yaml values.local.yaml
fi
```

Edit the gitignored `values.local.yaml` at the repository root. Specify each
vault's name and exact existing directory as seen by the Docker Desktop node.
For example, `C:\Users\example\Obsidian\Example` is
`/run/desktop/mnt/host/c/Users/example/Obsidian/Example`. Check that each
directory contains `.obsidian`. Missing paths fail the mount. The
[chart](charts/obsidian-mcp) generates a read-only `config.yaml` ConfigMap
from the same list. Names and host paths are visible to cluster readers.
Keep credentials out of values and the chart directory.

## Persistent result cache

The chart requires Kubernetes 1.29 or later when Redis or Headless is
enabled. Headless also needs native sidecars enabled. Redis is enabled by
default and runs in its own single-replica Deployment. The reader connects
to the cluster-only Redis Service on TCP 6379 using the Helm-generated
password in the release's Redis access Secret. Helm reuses that password
on upgrade. Traffic within the cluster is unencrypted. Redis has no vault
mounts. Only Redis mounts the dedicated `obsidian-mcp-redis` claim. The default
storage class provisions 2 GiB on the Docker Desktop cluster.

The reader restores change history before opening the MCP listener. If
Redis is still starting, it makes up to ten retries across all vaults with
about 28 seconds of backoff plus connection time. Invalid checkpoints stop
startup immediately. An unavailable store never triggers an empty baseline.

The reader's Redis stores [agent comments](#agent-comments) and bounded
note, task, property and media change history. A complete scan saves the
changed paths, revisions, structural counts and comparison fingerprints
alongside the replay window. The journal includes task positions and
markers but omits note bodies, task text, property values and media content.
The reader still rebuilds the search index at startup. Ordinary search
pagination cursors expire during that rebuild. See [journal recovery](docs/note-events.md#journal-recovery).

For the first upgrade from the sidecar, use `python tools/deploy.py --only obsidian-mcp`
with the same Redis claim. The script stops the old reader and waits for
its pod to disappear before handing off that claim. It disables automatic
rollback for this upgrade. If interrupted, fix the problem and rerun the
script. Before rolling back to a sidecar release, stop the standalone Redis
and wait for its pod to terminate. Never run two Redis processes against
one data directory. The old in-memory cursors expire once at this cutover.
Use the usual `--no-forward` option if the tunnel manages port forwarding.

The [media service](docs/media-service.md) has its own Redis and claim
for provider responses and budgets. Its job directory temporarily stores
media inputs. No note index is persisted there.

Set `invalidateImageCacheOnSettingsChange` at the top level of
`values.local.yaml` and redeploy the media release. Standalone service
profiles use `invalidateImageCache`.
This global switch only affects vaults that opted into analysis.

- `true` (default) includes the effective settings in cache keys. Changing the
  model, prompt, detail or completion limit selects a new key for that vault.
  Explicitly specifying an existing default keeps the same key.
- `false` reuses the first cached caption for an image in that vault across
  changes to analysis options. New images use the current settings.

The two modes have separate keys. Switching modes can trigger paid analysis
for every uncached image. Old entries stay in Redis and can be reused if
you switch back to a previous mode and settings.

- Both modes hash the vault alias and exact image bytes. A remote reference
  uses its URL instead. Change the URL or its version query parameter
  to refresh an image replaced in place.
  Moving an image or embedding it twice in one vault reuses the key. Choose a
  new alias for a different vault to keep its cache separate.
- `ResultCache::get_or_compute` reserves a miss for ten minutes. Use it on a
  blocking worker outside the index lock with a shorter analysis timeout.
  A busy, unavailable or full cache must defer paid work. One worker can
  publish a nonblank UTF-8 result up to 64 KiB. An interrupted call can
  still incur a charge before the result is saved.
- Successful image captions have no expiry. Video records expire after 24 hours. Redis uses an [append-only file](https://redis.io/docs/latest/operate/oss_and_stack/management/persistence/)
  with `appendfsync always` and a 256 MiB [noeviction](https://redis.io/docs/latest/develop/reference/eviction/)
  limit. At capacity existing results stay readable and new reservations fail.
  Increase `redis.maxMemoryMiB` in `media.values.local.yaml` to make room.
  Allow additional RAM for Redis overhead and space for log rewrites.
- Both claims are private and retained on uninstall. Cached descriptions
  may outlive notes. Reuse a dedicated reader claim via `redis.existingClaim`
  or a dedicated service claim via `existingClaim` on its chart. Size them
  before provisioning. The default hostpath class may not support resizing.

Check the reader's connection from Git Bash. `/cachez` returns 200 for a
successful ping, 503 when unreachable and 404 when disabled. The Redis Deployment
checks its own persistence. Ordinary text reads and search do not call
Redis. Compose remains cache-free.

```bash
curl -fsS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8765/cachez
```

To check storage and memory usage from WSL without listing cached content,
run these commands with your operator context.

```bash
kubectl --context=docker-desktop -n mcp get pvc obsidian-mcp-redis
kubectl --context=docker-desktop -n mcp exec deployment/obsidian-mcp-redis -- \
  sh -ec 'REDISCLI_AUTH=$(cat /run/redis-auth/password) redis-cli info memory'
```

Run `python -B tests/redis_cache.py` for the isolated Rust cache tests and
`python -B tests/helm_sidecars.py` for persistence across pod replacement.

## Run and verify

To check a candidate reader against synthetic notes before upgrading, run
the isolated Docker test. It leaves the running Helm release alone.

```bash
docker --context desktop-linux build -t obsidian-mcp:local .
python -B tests/smoke.py --local-fixture
```

The deploy helper targets Docker Desktop in namespace `mcp`. Keep one local
values file per release in the repository root. All three files are ignored by Git.
Select the optional releases by creating their files. Removing a file skips that
release on subsequent deployments and leaves its running resources alone.

| Upgrade order | Local values | Purpose |
| --- | --- | --- |
| `media-service` | `media.values.local.yaml` | Global limits, cache storage and additional profiles. Vault profiles and Secret names are derived from the Obsidian values first. |
| `obsidian-mcp` | `values.local.yaml` | Reader, Redis, pull replicas, planner and authors. Required for the default command. |
| `monitoring` | `monitoring.values.local.yaml` | Prometheus storage, retention, scrape jobs and the Pulse dashboard. |

Use `{}` in an optional file to accept chart defaults. For an existing installation
first follow the [media cache migration](docs/media-service.md#upgrade-an-existing-obsidian-installation)
and [legacy Prometheus migration](charts/monitoring/README.md#migrate-the-old-manifest)
if applicable. Enable `metrics.enabled` on the reader for the default Prometheus jobs.

```bash
# Only when migrating from the previous Compose service
docker compose stop mcp
# Check selected charts and Secret mounts without upgrading
python tools/deploy.py --check
# Deploy configured releases with the Windows service managing both forwards
python tools/deploy.py --no-forward
python -B tests/smoke.py
```

Omit `--no-forward` to start the loopback forwards directly. Use `--only`
to select one release, for example `python tools/deploy.py --only obsidian-mcp --no-forward`.
`python tools/deploy_monitoring.py` runs only monitoring. `python tools/deploy_media.py`
runs only media using already provisioned Secrets. See the [standalone media instructions](docs/media-service.md#deploy-without-obsidian)
to run without Obsidian. The main command validates all selected manifests before
applying changes. It rejects shared claims across the selected deployments and
checks live pod mounts even during single-release upgrades. Each Helm release
upgrades separately. If a later upgrade fails,
earlier successful releases remain in place.

The reader Deployment is `obsidian-reader-mcp`. Its Redis Deployment is
`obsidian-mcp-redis`. Enabling writes adds `obsidian-writer-mcp` with the planner and
private authors. See [Gateway setup](docs/headless-writer.md#gateway-setup)
for the one-time profile change and access credentials.

For the first upgrade from the combined Deployment, pin existing claims
with `headless.claimName` and `writes.claimName` where necessary. The helper
refuses to disconnect old claims, scales the legacy Deployment to zero and
waits for termination before upgrading. During this rename it disables
automatic rollback to prevent simultaneous access to the same volumes.
If the upgrade fails, fix the configuration and rerun the helper. Before
a manual rollback across the rename, stop the replacement pods and verify
termination. Preserve the release and all PVCs.

Before building, `deploy.py` checks the required Secret mounts.
**Deployments that include Obsidian or media sync every Secret in the ignored
`secrets.yaml`**, including unused ones. Monitoring alone leaves Secrets untouched.
Copy only filled-in Opaque Secret documents from
[secrets.example.yaml](secrets.example.yaml). Remove placeholder documents.

The helper validates the whole set with a server-side dry run before applying
the credential fields. Local values override cluster edits to those fields.
Omitting a Secret leaves it untouched. You can omit the file entirely if
all required Secrets already exist. Helm never receives the credentials,
and a failed build or Helm rollback leaves applied credentials in place.

The helper tags the tested local image by content, uses the node's local Docker
image store and waits for readiness. MCP listens on pod loopback after
initial indexing. The optional [metrics Service](charts/monitoring/README.md)
exposes only port 9091 inside the cluster. The Windows forward reconnects
after pod replacement.
Use `--no-forward` to deploy without changing the host listener. Updating a
single-replica deployment briefly interrupts requests. During
[pod shutdown](docs/helm-headless.md#pod-shutdown) the reader drains HTTP
requests before the Headless workers stop.

### Generated writer credentials

When the writer is enabled, `tools/deploy.py` creates `obsidian-mcp-writer-access`
directly in Kubernetes on first deployment. This Secret is independent of the
Helm release and `secrets.yaml`. Only Docker MCP and the planner receive `token`.
Only the reader and author containers mount `verification`, which authenticates
publication checks. Full Obsidian deploys reuse both keys and synchronize the
planner token to Docker Desktop. `--secrets-only` leaves them unchanged.
Do not add this Secret to `secrets.yaml`. See [Gateway setup](docs/headless-writer.md#gateway-setup).

### Rotate media and Sync credentials

Edit the existing documents in `secrets.yaml` and run this from the repository root.

```bash
python tools/deploy.py --secrets-only
```

This checks the live reader, writer and media mounts and syncs **all** listed Secrets.
It skips builds, Helm and port forwarding. Keep the Secret names and key
paths unchanged. Use a full deploy for configuration changes.

Kubernetes updates mounted Secret directories asynchronously. Once the
new files arrive, the media service uses them for the next provider
request. In-flight requests finish with their original credentials.
The reader rechecks credential-blocked jobs about once per minute.
Permanent failures, budgets and cached results survive rotation.

Each Headless sidecar reads its own `authToken` on the next pull. Use
[the login helper](docs/helm-headless.md#sign-in-for-one-vault) to renew
expired sessions. The encryption password is used during replica setup.
Changing the remote vault requires a new private claim.

### Manage the running release

Rerun `python tools/deploy.py` after code or values changes. After a reboot,
restart just the forward in Git Bash.

```bash
python tools/forward.py start
```

To inspect the reader logs, run this in WSL.

```bash
kubectl --context docker-desktop -n mcp logs deployment/obsidian-reader-mcp -c reader
```

To uninstall Obsidian alone, stop the forward and remove its release in Git Bash.
The media and monitoring releases have their own lifecycles.

```bash
python tools/forward.py stop
./target/helm/windows-amd64/helm.exe --kube-context docker-desktop -n mcp uninstall obsidian-mcp
```

Use `helm` in place of the executable path for a system installation.
Stop the forward before uninstalling or cleaning `target`. Uninstall preserves
host vaults. The smoke tests check the live reader, mount flags, tool annotations
and receipt IDs, then exercise the deployed image on a temporary synthetic vault
including edits, renames and deletion. Web testing is separate.

The previous Compose files and their private `config.yaml` and
`compose.override.yaml` are only needed for fallback. To switch back, stop
the forward and run `docker compose up -d --build mcp`. The isolated Headless
proof continues to use its own Compose project.

## Docker Desktop MCP Toolkit (optional)

Helm manages the reader. Docker MCP Toolkit can reuse it through
the Streamable HTTP endpoint on Windows. The `remote` server type in
[`tools/obsidian-mcp.yaml`](tools/obsidian-mcp.yaml) means the Gateway
connects by URL. The service stays on loopback.

With Docker MCP CLI v0.44.3, copy the definition into Docker's local catalog
directory and add it to an existing [profile](https://docs.docker.com/ai/mcp-catalog-and-toolkit/cli/).
Use the profile ID from `docker mcp profile list`. This example uses `chatgpt`.

```bash
docker mcp profile list
catalog="$HOME/.docker/mcp/catalogs"
mkdir -p "$catalog"
cp tools/obsidian-mcp.yaml "$catalog/"
docker mcp profile server add chatgpt --server file://obsidian-mcp.yaml
docker mcp profile server ls --filter profile=chatgpt
```

Reopen **MCP Toolkit → Profiles → ChatGPT → Servers**. Registration can
succeed with an OAuth discovery warning about HTTPS. The local server has
no OAuth endpoint. At runtime the Gateway also rejects HTTP and loopback
by default, even if the server appears in the list.

For a local test, create a separate profile with only this server. The
following command scopes Docker's [development exception](https://github.com/docker/mcp-gateway/blob/v0.44.3/docs/security.md)
to a child process. It applies to **all** remote URLs in that process.
Keep it out of system and user environment settings.

```bash
docker mcp profile create --name Obsidian-Local --id obsidian-local --server file://obsidian-mcp.yaml
DOCKER_MCP_ALLOW_INSECURE_REMOTE_URLS=1 \
  docker mcp gateway run --profile obsidian-local --watch=false --log-calls=false
```

The Gateway uses stdio and waits for an MCP client. Stop it with **Ctrl+C**.
Docker may also expose management tools such as `mcp-add` and `code-mode`.
Review the full tool list before connecting any client. The separate OpenAI
tunnel probe below does not use this Gateway.

To unregister the server from the example profile, run
`docker mcp profile server remove chatgpt --name obsidian-mcp`.
This leaves the Helm deployment running.

### Optional Kubernetes permissions

[`kubernetes/chatgpt-mcp.yaml`](kubernetes/chatgpt-mcp.yaml) creates the
`default:chatgpt-mcp` ServiceAccount on the selected cluster.

- The `chatgpt-workload-reader` ClusterRoleBinding allows namespace discovery
  and reads of ConfigMaps, workloads, networking resources and events across
  all current and future namespaces, including system namespaces. It excludes
  Secrets, pod logs, exec, port forwarding and proxy access. Keep credentials
  out of ConfigMaps, workload specs and events.
- `chatgpt-deployment-scaler` binds a Role allowing `get`, `patch` and
  `update` on `deployments/scale`. This covers every current and future
  Deployment in `default`. RBAC does not bound the replica count.
  Scaling to zero stops pods and can discard ephemeral data. Record the
  previous replica count before scaling down.

To install on a fresh Docker Desktop cluster and inspect effective access,
run the following from the repository root in WSL.

```bash
kubectl --context=docker-desktop create -f kubernetes/chatgpt-mcp.yaml
identity=(
  '--as=system:serviceaccount:default:chatgpt-mcp'
  '--as-group=system:serviceaccounts'
  '--as-group=system:serviceaccounts:default'
  '--as-group=system:authenticated'
)
kubectl --context=docker-desktop "${identity[@]}" auth can-i --list -n default
kubectl --context=docker-desktop "${identity[@]}" auth can-i list configmaps -A  # yes
kubectl --context=docker-desktop "${identity[@]}" auth can-i list secrets -A  # no
kubectl --context=docker-desktop "${identity[@]}" auth can-i patch deployments.apps \
  --subresource=scale -n kube-system  # no
```

To revoke scaling while keeping read access, remove the scaler binding.

```bash
kubectl --context=docker-desktop -n default delete rolebinding chatgpt-deployment-scaler
```

The manifest disables automatic token mounting and contains no credentials.
It leaves Docker MCP Toolkit and the tunnel unchanged. Give the Kubernetes
server a dedicated single-context kubeconfig such as
`~/.kube/config-chatgpt-mcp`. Keep the main kubeconfig out of the server
even if it also contains a restricted context.

Prefer short-lived tokens when renewal is available. A manually created
[service account token Secret](https://kubernetes.io/docs/tasks/configure-pod-container/configure-service-account/#manually-create-a-long-lived-api-token-for-a-serviceaccount)
has no scheduled expiry. Protect every kubeconfig containing the token.
Deleting the backing Secret revokes all copies of that token.

After installing the dedicated file and adding a `chatgpt-mcp` context to
the main file, test both from WSL without changing the active context.
Replace `example` with your Windows user folder to check the same files
the Windows helpers use. Both identity checks should report
`system:serviceaccount:default:chatgpt-mcp`.

```bash
kube_dir='/mnt/c/Users/example/.kube'
kubectl --kubeconfig="$kube_dir/config-chatgpt-mcp" auth whoami
kubectl --kubeconfig="$kube_dir/config" --context=chatgpt-mcp auth whoami
kubectl --kubeconfig="$kube_dir/config" --context=chatgpt-mcp get deployments -A
kubectl --kubeconfig="$kube_dir/config" --context=chatgpt-mcp auth can-i list secrets -A  # no
```

## Secure MCP Tunnel probe

Use the [OpenAI Secure MCP Tunnel guide](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)
and the [official Windows client](https://github.com/openai/tunnel-client/releases/latest).
The client starts a separate Rust process over stdio. Its only tool is
`echo_probe`. It has no dependency on the vault server, Docker or Kubernetes.
Leave the Obsidian HTTP endpoint out of this profile.

1. In [Platform Tunnels](https://platform.openai.com/settings/organization/tunnels),
   associate the tunnel with the owning organization and intended ChatGPT
   workspace. The runtime key needs Tunnels Read and Use in that organization.
2. In Git Bash, build and test the probe. Set `client` to the verified
   executable. Create the profile once, using the actual tunnel ID.
   `cygpath -am` gives the Windows client an absolute path with forward slashes.

```bash
cargo build --locked -p tunnel-probe
python tests/tunnel_probe.py
client='/c/path/to/tunnel-client.exe'
"$client" help quickstart
probe=$(cygpath -am target/debug/tunnel-probe.exe)
"$client" init --profile-dir ./target/tunnel-probe --profile obsidian-echo \
  --sample sample_mcp_stdio_local --tunnel-id 'tunnel_REPLACE_ME' \
  --mcp-command "$probe" --health-listen-addr '127.0.0.1:0'
python tools/run_tunnel_probe.py "$client"
```

3. Enter a runtime API key at the hidden prompt. The launcher supplies it
   through the client process environment, runs `doctor`, then starts `run`
   if the checks pass. Keep the window open. The generated profile references
   an environment variable. Never put the key in the profile, a command or chat.
4. In [ChatGPT Plugins](https://chatgpt.com/plugins), add a custom MCP server
   named **Local Echo Probe**. Choose **Tunnel**, select the associated tunnel,
   and select **No authentication** for the probe. Review the warning and
   install the plugin. Confirm that the only tool is `echo_probe`.
5. Open a new chat on chatgpt.com, select the plugin, and ask it to call
   `echo_probe` with a fresh non-sensitive nonce. Request both the nonce and
   the receipt ID. Compare the ID against a **new** entry on this machine.

```bash
tail -n 5 target/debug/tunnel-probe.receipts.log
```

Local tests also generate receipts. A successful health check or an echoed
nonce alone cannot establish that the web call reached this machine.
Press **Ctrl+C** in the launcher window to stop the client and its stdio
child. This leaves the local reader alone. The profile, health URL
and receipt log are in the ignored `target` directory and removed by
`cargo clean`.

## Temporary ChatGPT file transfer test

The [isolated Docker probe](tools/file_probe/README.md) exercises ChatGPT's
native file input through the same tunnel and Docker Gateway. It hashes one
synthetic file in memory. It has no vault access or storage and expires
independently of the Obsidian release.

## Note change events for Dots

Watch saved search membership with `search.results_changed`, provider limits
and recovery with `analysis.provider_blocked`, and missed notifications with
`subscription.history_gap`. All vault events accept `debounce_seconds` and
`aggregate` to control timing and batch related changes. See the
[subscription examples](docs/note-events.md#watch-a-saved-search).

The private Windows tunnel offers `daily_note.changed` to follow today's
daily note in the computer's local time zone. Set [`days_ahead`](docs/note-events.md#follow-daily-notes)
to include up to 30 upcoming days. Midnight itself is silent. The same
optional filter works on note, task, property, comment, media and search events.
Use [`task.changed`](docs/note-events.md#watch-task-changes) for individual
checkbox transitions by section, nesting depth, status or marker.
Use [`property.changed`](docs/note-events.md#watch-a-frontmatter-property)
to follow a frontmatter key or a specific transition.
For broader monitoring use `note.changed`. Subscribe
to one vault and optionally filter by exact note path, [path glob](docs/note-events.md#path-globs),
folder or change kinds.
For comment edits and moves use `comment.changed`. For changes in Sync state
or reader readiness use `sync.status_changed`. To follow media work on notes
and comments use `image.processing_changed` or `video.processing_changed`.
Filter by `statuses: ["ready"]` and `stages: ["analysis"]` for completed
descriptions only. The signed webhook carries identifiers and outcome metadata.
Read the current content separately. See the [setup and examples](docs/note-events.md)
for activation, delivery limits, status and recovery.

## Synthetic event probe for Dots

The [event probe](docs/event-probe.md) adds one temporary event and a
read-only receipt tool to the existing Windows tunnel. It is off by default.
It never watches real tasks or sends vault contents.

## Secure MCP Tunnel with Docker MCP Toolkit

The Windows launcher uses the `chatgpt-toolkit` tunnel profile and Docker
Desktop's **ChatGPT Tunnel** profile (`chatgpt-tunnel`). The separate
`chatgpt` profile is unchanged. Anyone authorized to call these tools can
read configured vaults, inspect the Kubernetes resources described above,
and scale Deployments in `default`, including to zero.

The [writer planner](docs/headless-writer.md#tunnel-access) uses a separate
authenticated Gateway connection on loopback. The Gateway exposes sixteen
planner tools and keeps the Kubernetes allowlist unchanged. Track proposal
outcomes with `list_edit_changes` or subscribe to
[`edit.status_changed`](docs/note-events.md#watch-edit-proposals).
With `writes.enabled: true`, every authorized tunnel caller can submit
proposals for that vault. **Automatic approval permits unattended publication.**

### Automatic startup on Windows

The `ObsidianMcpTunnel` Windows service starts at boot as LocalService.
It starts a limited Task Scheduler worker (`ObsidianMcpTunnelWorker`) in the
installing user's session. **The tunnel connects after Windows sign-in**,
when Docker Desktop, the local cluster and the user's credentials are
available. Locking the workstation leaves the session running. Signing out
stops the worker. Enable Docker Desktop's automatic start at sign-in.

Complete [first-time setup](#first-time-setup-or-recovery) and stop any
foreground poller first. From Git Bash as the Windows user who runs Docker
Desktop, save the dedicated runtime key once in the masked dialog and
approve the service installation under that same account.

```bash
python -I -B tools/tunnel_key.py
python -I -B tools/tunnel_service.py install
python -I -B tools/tunnel_service.py status
```

Installation uses the Windows .NET Framework compiler, Task Scheduler and
the Python installation's `pythonw.exe`. The service binary lives in Program
Files. The worker continues to use **this checkout**, its verified client
and its ignored Toolkit profile under `target/tunnel-probe`. Keep this
checkout trusted. Moving it or changing Python paths requires removing
and reinstalling the service. Restore the client and profile after
`cargo clean`. Keep a single poller for each tunnel.

The runtime key is stored in Windows Credential Manager as
`ObsidianMcpTunnel/ControlPlane`. Processes running as your user can read
it. The worker supplies it to the client through its process environment.
The Gateway launcher strips it from Docker's environment. Run
`python -I -B tools/tunnel_key.py` again to rotate it. The worker detects
the change. Revoke retired keys separately in the OpenAI dashboard.

The worker restores a missing loopback forward, runs the client doctor
check and polls the reader's `tools/list` about every 15 seconds. Two
consecutive matching discoveries of a changed tool set, description,
annotation or schema trigger a client and Gateway restart. The worker also
watches the planner configuration and image digest
recorded by `tools/deploy.py`. A failed
discovery interrupts that count. A stopped worker is relaunched within
about 15 seconds while signed in. Six consecutive failed tunnel readiness
checks also trigger recovery. To force a reload, for example after
editing the Kubernetes allowlist, use the following commands.

```bash
python -I -B tools/tunnel_service.py restart
python -I -B tools/tunnel_service.py status
```

Check again for `Worker ready` and `Tunnel ready: True` after the reload,
then [refresh the ChatGPT connection](#adding-obsidian-tools).
Local readiness alone cannot prove that a new chat sees the tools.

To pause or resume, stop or start **ObsidianMcpTunnel** in `services.msc`.
Stopping the service closes the worker's process tree. An independently
started port-forward can remain running. To uninstall, remove the service
and its task before deleting the saved key.

```bash
python -I -B tools/tunnel_service.py remove
python -I -B tools/tunnel_key.py forget
```

### Restart an existing setup

For foreground use, stop the [Windows service](#automatic-startup-on-windows)
first. Start Docker Desktop and the local cluster. Stop any other client polling
the same tunnel. From the repository root, use the verified client path.

```bash
python tools/forward.py start
client='./target/tunnel-probe/client-0.0.23/tunnel-client.exe'
python tools/run_tunnel_probe.py "$client" --toolkit
```

Enter the runtime key in the hidden prompt. The launcher runs `doctor`
before starting the poller. Keep the console open. Check tunnel readiness
from a second Git Bash terminal at the repository root.

```bash
health_url=$(tr -d '\r\n' < target/tunnel-probe/toolkit-health.url)
curl -fsS "$health_url/readyz"
```

After [tool or schema changes](#adding-obsidian-tools), restart the Toolkit
launcher **before** selecting **Refresh** in [ChatGPT Plugins](https://chatgpt.com/plugins).
Start a new chat. Test `list_vaults` and ask
`kubectl_get` to list Deployments in `kube-system`.

Stop with **Ctrl+C**. To roll back, start the saved echo profile with
`python tools/run_tunnel_probe.py "$client"` and refresh the connection again.

### First-time setup or recovery

Use the verified client and tunnel ID from the probe setup. Prepare the
dedicated kubeconfig and RBAC first. Docker MCP Gateway v0.44.3 blocks
direct host mounts under `.kube`. The pinned Kubernetes image accepts its
configuration via `KUBECONFIG_YAML`. The helper checks the service account
and sends the dedicated config as single-line JSON to Docker MCP's local
secret store via stdin. Rerun the helper after credential rotation and
restart the tunnel. Deleting a local file does not revoke the credential.

```bash
catalog="$HOME/.docker/mcp/catalogs"
mkdir -p "$catalog"
cp tools/obsidian-mcp.yaml tools/kubernetes-mcp.yaml "$catalog/"
python tools/set_toolkit_secret.py
docker mcp profile create --id chatgpt-tunnel --name "ChatGPT Tunnel" \
  --server file://kubernetes-mcp.yaml --server file://obsidian-mcp.yaml
# Only for deployments with writes enabled
cp tools/obsidian-writer-mcp.yaml "$catalog/"
docker mcp profile server add chatgpt-tunnel --server file://obsidian-writer-mcp.yaml
python tests/toolkit_gateway.py
```

The smoke test checks discovery, an echo nonce and the CoreDNS deployment.
It makes no changes to workloads. Create the local tunnel profile once,
using the same tunnel ID as the echo test. Set `client` to the verified
executable in this shell. The command below assumes Python and the repository
are installed in paths without spaces.

```bash
client='/c/path/to/tunnel-client.exe'
python_exe=$(cygpath -am "$(command -v python.exe)")
gateway=$(cygpath -am tools/toolkit_gateway.py)
"$client" init --profile-dir ./target/tunnel-probe --profile chatgpt-toolkit \
  --sample sample_mcp_stdio_local --tunnel-id 'tunnel_REPLACE_ME' \
  --mcp-command "$python_exe $gateway" --health-listen-addr '127.0.0.1:0'
```

### Adding Obsidian tools

The [Gateway launcher](tools/toolkit_gateway.py) uses `obsidian-mcp:*` and
an explicit list of seven Kubernetes tools. Docker's `--tools` takes precedence
over profile tool selections. The wildcard exposes **every** tool on the
Obsidian server, including the four Redis comment mutations. The worker
checks their annotations during schema discovery. The Gateway does not
enforce them. Set `comments.enabled: false` to disable comment access.
When upgrading from a worker that required every tool to be read-only,
run `python -I -B tools/tunnel_service.py restart` once after deployment
to load the new discovery check.

The Gateway starts with `--watch=false` and can keep advertising old tool
definitions across reader upgrades. ChatGPT's **Refresh** queries that same
Gateway. Follow these steps for new tools and changes to existing schemas.

1. Run `python tools/deploy.py`, then `python tests/toolkit_gateway.py`.
   The test compares names, descriptions and input/output schemas against
   the reader using a **fresh** Gateway. The tunnel's Gateway runs separately.
2. With the [Windows service](#automatic-startup-on-windows), wait for the
   automatic reload and check status. Allow about a minute after deployment.
   With the foreground launcher, press **Ctrl+C** and
   [start it again](#restart-an-existing-setup) once the reader is ready.
3. [Refresh the existing connection](https://developers.openai.com/plugins/deploy/connect-chatgpt)
   in ChatGPT and check the advertised metadata. In a new chat check for
   `list_task_changes`, `list_comment_changes` and `list_media_changes`, plus `idempotency_key` on
   `create_comment`, `snapshot` on `list_comments`, `expected_version` on
   `get_comment` and `analysis_snapshot` on `get_note_info`. Tool counts alone
   cannot identify which version a chat sees.

With the [vault event relay](docs/note-events.md) enabled, run
`python -I -B tools/tunnel_service.py status` before and after Refresh.
The last `tools/list` line reports the UTC time and total tool count
forwarded by this relay. It compares the descriptions and input/output
schemas of the Obsidian tools in that response against the current reader.
It lists missing or different reader tools. Kubernetes and the optional
probe count toward the total only. The relay stores tool names and hashes
in its encrypted local database. A new relay clears the previous receipt.

A full match confirms what the Gateway sent to the tunnel client. It cannot
confirm what ChatGPT saved or made available to a particular conversation.
An unchanged timestamp means the relay observed no new tool list. Event
discovery and a successful tool call are separate from tool discovery. If
the Gateway is missing tools, reload the service and compare again after
Refresh. If the timestamp advances and schemas match, check the selected
connection and any workspace restrictions before investigating client caching.

The tunnel ID, profile and Kubernetes allowlist stay the same.

Dynamic management tools and call logging are off
for this process. Docker's local HTTP exception applies to every remote
endpoint in this Gateway. Keep the profile dedicated to these two servers.
To retire the integration, stop the client and remove the Toolkit copy with
`docker mcp secret rm kubernetes.chatgpt`. Revoke the underlying Kubernetes
token separately if it is no longer needed.
