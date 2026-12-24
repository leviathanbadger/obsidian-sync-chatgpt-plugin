# Offline edit conflicts and recovery

For an enabled [Headless author](headless-writer.md#verify-and-recover),
use the live transfer state and independent pull verification. The offline
evidence commands below cannot clear a Headless transfer.

These procedures apply to the [isolated writer](limited-writes.md#try-the-offline-writer).
Use synthetic files only. The reader and the pull-only Headless replicas have
no writer tools. The operator owns the private journal, local approval and
any manual reconciliation.

## Choose the next action

| Situation | Action |
| --- | --- |
| A preview fails | Run `check_edit_conflicts` with the original batch. It diagnoses independent operations without issuing a proposal. |
| A note changes before review | Read `get_edit_status`. For an eligible semantic proposal call `rebase_edits` with the original `proposal_id` and a fresh `idempotency_key`. |
| A task disappeared, moved ambiguously or changed materially | Withdraw any unapproved proposal with `cancel_edits`. Refresh `list_blocks`, verify the intended target and construct a new request. Never guess the closest line. |
| A field conflicts | Use `get_note_properties` to compare the current value to the intended change. |
| An exact patch is stale | Reread the note and construct a new patch. Stale patches never relocate. |
| Save outcome uncertain | Check the historical receipt. Stop retries and reconcile the journal. |
| Verified save needs reversal | Call `preview_undo` with its `proposal_id` and a new `idempotency_key`. |

`check_edit_conflicts` reports each denied property edit (`property_denied`)
or disabled patch (`patch_disabled`) with its operation ID. It leaves those
edits out of the simulation and checks the remaining operations together,
so you can see selector errors, invalid placements and both sides of an
overlap in the same response. Remove or correct every denied operation
before calling `preview_edits`. Policy violations reject the entire preview
even with `best_effort`.

A null `operation_id` marks a batch-wide issue. Invalid request bounds,
duplicate IDs and unauthorized destinations stop diagnosis before individual
checks. Missing or stale inputs can prevent structural checks. The dry run
uses the bounded fingerprint cache without reserving a key or changing the
transaction's failure policy.
The receipt for a best-effort preview also identifies skipped edits.
`get_edit_status` checks current identities and revisions for active proposals.
The exact diff and the original operation outcomes remain historical.

## Rebase and undo

For example, pass this object to `rebase_edits`. Use the actual proposal ID
returned by the writer and choose a distinct key.

```json
{"proposal_id":"<original proposal ID>","idempotency_key":"recheck-2"}
```

Rebasing uses the saved semantic request, initial target fingerprints,
source and destination identities, original conflict policy and failure
policy. A successful rebase supersedes the old proposal, including any
queued approval. Follow `superseded_by` to the replacement. A failed plan
leaves the old one intact. Retry an interrupted rebase with the same pair of
arguments. No replacement can queue until the parent points to it.
Missing or expired fingerprints, changed file identities, a strict revision
mismatch or a legacy record without a semantic request require fresh discovery.
An expired review may still have usable fingerprints. Only unsaved previews,
pending manual reviews, conflicts and expired proposals are eligible. A rebased `preview_only`
result still cannot queue.

For `preview_undo` use the same argument shape with a saved proposal ID.
The writer checks the authorized file identity, backup hash, recorded byte
range, reconstructed result and current contents. It reverses only that
record's exact diff. Subsequent edits require manual review, even if they
are unrelated. There is no API to provide replacement bytes for undo.
[Conditional approval](headless-writer.md#conditional-approval) evaluates
the inverse effects against current rules, including heading and property
filters. Check `approval_preview` before submission.
Both tools return a fresh preview. Inspect the result, queue it with
`apply_edits` and approve through the local terminal in manual mode.
In [automatic mode](headless-writer.md#approval-queue) submission authorizes publication. An unchanged result
requires no save.

## Interrupted saves

The writer checks the journal when `serve` starts. An operator can also run
the following command with other writer processes stopped.

```bash
obsidian-writer-mcp recover POLICY.json
```

For a multi-note proposal, the writer backs up all destinations before
recording one durable save intent. If staging stops before the group is
marked saved, recovery restores known after-images from validated backups.
It leaves originals alone. Unexpected bytes, missing backups or replaced
files block Sync until the operator resolves them. Once publication may
have started, recovery never rolls back automatically. Verify the entire
group through [Headless](headless-writer.md#verify-and-recover).
Older writers cannot load grouped journals. Preserve the author claim
when upgrading. `preview_undo` and offline Sync evidence accept single-note
proposals only. To reverse a group, rediscover its destinations and
preview a new proposal covering all necessary changes.

For a single note recovery changes only the journal. It checks the private backup and recorded
revisions, reconstructs the exact reviewed result and compares it to the
allowlisted file with the recorded identity.

| Finding | Result |
| --- | --- |
| Exact approved result after durable save intent | `saved_locally` |
| Exact original | `original_intact`, a terminal receipt with no retry |
| Partial content, unrecognized version, replaced or missing file, invalid backup | `recovery_required`, with submissions and further saves blocked |

A backup left just before the intent was persisted cannot establish a
successful save. If blocked, preserve the file and journal privately,
inspect the before-image and approved diff, and reconcile the existing
file manually to a verified version before rerunning recovery. If identity
or evidence cannot be established, keep the journal for investigation and
start a separate isolated fixture. Never replay a mutation to recover.

## Compare Sync evidence offline

A separate CLI path exercises post-save reconciliation using operator-supplied
data. It never contacts Obsidian or monitors a live replica. Use the evidence
from one synthetic observation for one verified local save. A missing
observation means Sync is unknown.

```json
{
  "vault": "fixture",
  "path": "List.md",
  "remote": {"state":"present","text":"## Tasks\n- [x] Example\n"},
  "conflict_copies": []
}
```

For a deletion supply `{"state":"deleted"}` as `remote`. Supply each conflict
copy's text in `conflict_copies`. Optionally supply `indexed_revision` to compare
the reader's observed revision with the local one. Input is limited to 1 MiB,
eight conflict copies and 256 KiB per note. Paths must match the saved
destination and never specify a source to open.

```bash
obsidian-writer-mcp observe-sync POLICY.json "$id" < observation.json
```

`get_edit_status.sync_observation` reports the comparison, time, revisions,
copy count and optional index match. A lagging index alone never triggers
a save. A missing or different version or a conflict copy blocks new queues
and approvals. The first divergent observation and available local text
are retained privately in `divergence-*.json`. Keep later evidence separately.
The historical save status remains `saved_locally`.

After manually resolving both copies, inspect a fresh observation with no
conflict copies. Explicitly accept only the revision you verified. The writer
requires the local and supplied remote contents to agree at that revision.

```bash
obsidian-writer-mcp reconcile-sync POLICY.json "$id" "$verified_revision" < resolved.json
```

This records reconciliation only. It never transfers a file, changes a note
or grants approval. A live Sync adapter must independently establish
freshness and completeness of remote observations before live writes.
