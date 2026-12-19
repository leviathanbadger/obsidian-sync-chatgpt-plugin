# Reader performance and crate boundaries

## What changed and how to measure it

The largest measured cost was resolving an image by note and embed index. The reader used to enumerate a whole vault even when the note named the file directly. It now tries the explicit paths first. Inline data also bypasses enumeration. The indexing worker builds a filename lookup lazily for suffix searches.

Run the [discovery benchmark](../tests/discovery_benchmark.py) with two locally built reader images. From a checkout of the version to test, build a distinct tag for each revision. Use the updated benchmark script for both.

```bash
docker --context desktop-linux build -t obsidian-mcp:review .
python -B tests/discovery_benchmark.py --image obsidian-mcp:review --queries
python -B tests/discovery_benchmark.py --image obsidian-mcp:review
```

The query fixture generates 700 notes with aliases, tags, a shared search term, 24 seeded random words per note, a link and a small local image reference. It uses a temporary read-only bind mount on Docker Desktop and one loopback MCP session. Each measurement drops two warmups and takes the median of 13 calls. Three paired runs compared `b2c43c8` with `8535708`, reversing the order in the second run. The table gives the median of the three run medians and their range in milliseconds. Lower is faster.

| Request | Before, ms | After, ms |
| --- | ---: | ---: |
| `read_image` by exact embed | 345.715 (343.598–352.870) | 3.525 (3.209–4.398) |
| `search_notes` for `bicylces` | 5.986 (5.255–6.331) | 3.735 (2.891–5.227) |
| `find_notes` for `Report` | 1.436 (1.356–1.438) | 0.898 (0.868–0.919) |
| `list_tags` | 0.926 (0.863–0.959) | 0.729 (0.723–0.732) |
| `search_notes` for `bicycle` | 1.149 (1.131–1.275) | 1.100 (1.082–1.117) |
| `list_recent_notes` | 0.946 (0.863–1.036) | 0.820 (0.797–1.289) |
| `list_vaults` | 0.704 (0.693–0.710) | 0.642 (0.622–0.836) |

These include transport overhead. The image case measures path resolution with a tiny payload. Large transfers, ambiguous suffixes, cold caches and concurrent users need separate measurements. The typo matcher still visits the vocabulary, but limits the edit-distance work per candidate. The exact-match difference was small. Recent-note and vault-list timings overlapped.

After the queries, resident memory ranged from 34,880 to 35,524 KiB before and 35,108 to 35,164 KiB after. The separate 500-note fixture measured one startup at 2.68 s before and 2.92 s after, with a refresh of 2.24 s in both runs. Those samples support no conclusion about startup or memory improvement. Recheck peak memory with large alias and tag inventories before tuning cache limits.

## Boundaries to preserve

- The vault crate owns file identity, visible paths, safe reads and calendar rules. Resolving a candidate path grants no permission to read it. A live request reopens the file and compares bytes before reusing the parsed structure and revision. A missing short image name can still require a fresh walk to detect ambiguity.
- Markdown owns heading ancestry, exact section selection, link fragments, block IDs and title selection. Search owns the relationships between notes. Repeated links share resolution within their source note while retaining independent source spans and backlinks.
- Search maintains corpus totals and caption postings alongside the documents. Caption offsets live in separate ranges so replacing a description cannot move other images or create a proximity match across passages. Normalized names are cached per document. Tag and property counts are built lazily and invalidated on Markdown replacement or removal in that vault.
- Sync owns the export digest shared with the Headless worker. A timestamp-only touch updates discovery order without changing the content digest. Byte audits still detect timestamp-preserving saves. A failed scan drops unconfirmed entries and reports the failure.
- The analyzer owns the cache policy, including the effective prompt and model. The cache crate handles length-delimited key fields, reservations and bounded results. Changing the key format requires an explicit migration plan because unplanned misses can trigger paid calls.

## Larger refactors in suggested order

### 1. Separate publication from querying

[WatchedIndex](../crates/obsidian-search/src/watcher.rs) still holds one read/write lock across vaults. A broad filtered search can delay updates. Publishing text still tokenizes it under the write lock. First measure lock wait and hold time during concurrent searches, bulk edits and caption completion. Then stage tokenization outside the lock and publish versioned per-vault snapshots containing postings, graph, counts and freshness together. Reconcile in-flight captions against the current source at publication.

For cross-vault queries, pin the participating generations and compute BM25 statistics across the entire eligible set before ranking. Combining independently truncated per-vault results changes relevance. Compare hits, scores and cursor invalidation against the current implementation during edits. Measure peak memory while old snapshots are pinned.

### 2. Track dependencies for links and image jobs

A Markdown edit can still rebuild a vault's [graph](../crates/obsidian-search/src/links/mod.rs) and [image schedule](../crates/obsidian-search/src/watcher/images.rs). Index reverse dependencies by exact path, basename, suffix and alias, including missing and ambiguous references. A new file can invalidate a previously unique match. Re-resolve affected sources and publish both directions together. Keep the full rebuild as an oracle for randomized rename, deletion, duplicate-name, case and alias tests.

For repeated images, group work by vault and effective cache key with a bounded queue. Preserve source identity checks for every subscriber, per-vault limits, key rotation and the shared cooldown. Test one paid attempt per cold key with a fake provider, including when the original note disappears mid-request.

### 3. Separate link traversal from the MCP wire format

[Link views](../crates/obsidian-search/src/links/view.rs) currently own JSON schema types and encode rows to measure response bytes during traversal. Give the server a snapshot-backed iterator over domain records and move wire types, truncation, byte accounting and cursor construction together into the MCP adapter. Verify serialized field names, byte limits with escaped Unicode, stable pagination, redaction and stale-generation rejection against existing responses.

### 4. Reduce replica I/O without weakening readiness

The [exporter](../tools/headless/export.mjs) reads both the private file and its exported counterpart to detect drift. On image-heavy replicas, measure bytes read during unchanged pulls. A durable per-replica manifest could allow incremental reconciliation, with a full scan on startup, lost events, inconsistent identity or interrupted publication and periodic byte audits. Keep private paths inside each worker. Exercise preserved timestamps, export tampering, failed pulls, restart and replacement of a claim before changing the readiness protocol.
