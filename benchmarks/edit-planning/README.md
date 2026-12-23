# Offline edit planning performance

The [synthetic benchmark](../../crates/obsidian-edits/src/benchmark.rs) measures how
much work a batch adds as both the document and the number of edits grow.
[All 45 measurements](results.csv) include median nanoseconds and the ratio of
baseline to optimized time. The planner still accepts up to 64 operations.

## Reproduce

Run from the repository root in Bash on each revision. The test runs entirely
in memory and requires no vault, credentials or network service.

```bash
EDIT_SAMPLES=5 cargo test -q --release --locked -p obsidian-edits --lib synthetic_edits -- --ignored --nocapture
```

Use an odd sample count of at least three. The output lines starting with
`bench,` contain the byte size, operation count, case and median time per
invocation. Use the same machine and toolchain for comparisons.

## Results

Measured on Windows x86-64 with Rust 1.101.0-nightly (32dba69d6), release
builds of `46b0375` and `6038ba9`. Each cell shows baseline → optimized
milliseconds for 64 operations.

| Note size | Checkbox changes | Task appends | Property sets | Stale task resolution |
| --- | ---: | ---: | ---: | ---: |
| 4.2 KiB | 9.44 → 0.33 | 16.98 → 0.75 | 12.97 → 5.17 | 0.305 → 0.096 |
| 33.4 KiB | 74.44 → 3.00 | 74.27 → 3.32 | 92.96 → 6.43 | 1.394 → 0.302 |
| 200.7 KiB | 529.08 → 15.57 | 563.84 → 15.12 | 554.31 → 19.21 | 10.019 → 1.573 |

At 200.7 KiB, independent overlap checks alone fell from 24.22 to 1.67 µs
and colliding pairs from 29.75 to 4.88 µs. The larger savings in planning
come from sharing full Markdown parses. A compatible run of 64 edits needs
one initial parse and one verification parse. Property sets still parse and
check each intermediate YAML header. Stale resolution benefits most when
many targets share a list. At eight operations the 33.4 KiB rebase changed
by only 3%, small enough to be measurement noise.

## What the timer covers

Each fixture contains one heading and a flat list of tagged, numbered
checkboxes. Setup and result assertions run outside the timed samples.
Each measurement uses one warmup and five samples. Short samples repeat
until at least 8 ms elapse and use the mean time per invocation within that
sample. The rebase case uses one compilation per sample with fresh snapshots.

- `independent` and `pairs` isolate overlap detection on an already parsed
  input. Every pair in the latter edits the same row. The benchmark checks
  that all participants are flagged.
- `markers`, `append` and `fields` measure planning from text through revision
  checks, parsing, conflict detection, edits, structure checks and preview
  generation. Requests within the public limit are validated outside the
  timer. The 128, 256 and 512 operation rows exercise only internal marker
  planning and conflict detection on the middle fixture.
- `rebase` measures request compilation, including validation, after inserting
  an introduction above the list. The original block references must resolve
  two lines lower. Snapshot capture and request deserialization are excluded.

These measurements exclude file access, journal persistence and Sync.
Complex moves, patches, tag changes and edits requiring fresh structural
information can still take a full parse per operation. Failed groups retry
serially to preserve error ordering and partial success. Densely overlapping
anchors can still require quadratic work. The oversized cases demonstrate
scaling for a favorable workload and do not establish a safe higher batch
limit. Scheduling and CPU frequency vary, so use the figures as a local
baseline and avoid absolute timing assertions in CI.
