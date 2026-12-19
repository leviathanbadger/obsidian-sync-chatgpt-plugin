# Video search benchmark

Use this standalone experiment to ask whether a description makes a video
easier to find when the searcher remembers only part of the scene. It reads
no vaults, runs no Kubernetes workloads, and ignores the reader's settings.
The local Rust example supplies the search engine. No model output is checked in.

## Fixed design

[Cases](cases.json) pairs 15 public YouTube URLs with notes and 60 prewritten
queries. Five notes condense the author's linked public Houdini practice logs.
Ten are simulated notes written for these videos. The selected videos total
2 h 7 min 9 s, including the [English Houdini FLIP masterclass](https://www.youtube.com/watch?v=OXBms4cpc6A)
(1:00:12) and [raccoon clip](https://www.youtube.com/watch?v=Iu0XA53WQeM)
(1:17). The MPM walkthrough and non-English recipe were excluded.

[Matrix](matrix.json) freezes four prompts (reader default, evidence, recall
and timeline), two output limits (2,048 and 8,192), three models (Gemini
3.8 Flash, Hydrogen and Carbon) and two video processing modes (AUTO and
AGENTIC). The 48 configurations generate 720 candidates. Each request receives
only the URL and prompt. No queries, notes, editorial labels or separately
fetched metadata are included. The platform may expose publisher information
when reading a YouTube URL.

Compare [automatic routing with forced agentic processing](https://ai.google.dev/gemini-api/docs/video-understanding#agentic-video-understanding)
on the same videos. AUTO may select agentic processing, so the modes can
overlap. Each video part declares `fileData.mimeType` as `video/mp4` alongside
the YouTube URL and sets `mediaProcessing` through the
[generateContent API](https://ai.google.dev/api/generate-content).
The mode is part of each candidate ID, grade key and retrieval group.
No clips, custom sampling or client-side routing heuristics are used.

## Independent evaluation

* A separate 4,096-token Flash 3.8 AUTO observation pass per video supplies
  a single viewing sheet shared across the 48 configurations. It can miss
  details and may favor Flash or AUTO. Treat it as supporting evidence.
* The blind GPT-5.4 mini judge sees the candidate, note, viewing sheet,
  channel, title and full publisher description. It receives no configuration
  labels or retrieval queries. It scores alignment (25%), grounding (25%),
  added search value (25%), coverage and sequence (15%) and conciseness (10%).
  Each score runs from 0 to 4. The weighted total runs from 0 to 100.
* The judge separately records humor as absent (0), a label (1), a specific
  comic beat (2), or the central focus (3). No generation prompt singles
  out the raccoon or a joke. Inspect `raccoon.json` for each variant and cue.
* The four query types are precise, vague, wrong detail and wrong order.
  The last two are intentionally unreliable recollections, never ground truth.
  All queries were fixed before model generation. Do not tune against this
  set and then treat the same scores as independent validation.

### Case-specific scoring

The offline report applies [scoring.json](scoring.json) after blind grading.
Only the raccoon clip currently requires a humor cue. A humor score below
1 deducts 10 points from that description, down to a floor of zero. A brief
mention earns the same treatment as a detailed explanation. This changes
the 15-case average by at most 0.67 points. A missing grade or missing
required field leaves the final score blank.

Each rule names a case ID and a numeric judge field with a minimum score
and a point deduction. Set the file to `{}` to disable all deductions.
Re-run `python run.py report` to rescore locally without changing the
frozen requests, paying for new grades or affecting search rankings.
The output includes a snapshot of the rules. Compare `base_utility` with
`utility` and `base_adjusted` with `adjusted` in `summary.csv`. The adjusted
columns count unusable descriptions as zero. See `measurements.csv` for
the actual `penalty` on each description. Keep the policy fixed before
comparing the full matrix to avoid tuning it to the winning configuration.

### Retrieval

The [Rust adapter](../../crates/obsidian-search/examples/rank_notes.rs)
feeds each corpus to `obsidian_search::Index` with neutral filenames.
It ranks the notes alone, then notes plus title/channel/description/tags,
then the same metadata plus each configuration's accepted analysis.
The 128-space gap approximates separate passages. This tests search ranking
on flattened text, without watching a vault or testing MCP transport.
Each target competes with the other 14 notes. A missing hit scores zero.
MRR is the mean reciprocal rank (1 for first, 0.5 for second, and so on).
Look at changes relative to the metadata baseline for each query type.

### Offline baseline

These are measured results using the public metadata snapshot retrieved on
2026-12-19. Publisher edits or search engine changes can alter these scores.

| Query group | First with notes | First with metadata | Top three with metadata |
|---|---:|---:|---:|
| Precise | 11/15 | 15/15 | 15/15 |
| Vague | 6/15 | 7/15 | 11/15 |
| Wrong detail | 7/15 | 11/15 | 11/15 |
| Wrong order | 3/15 | 7/15 | 12/15 |
| All | 27/60 | 40/60 | 49/60 |

Notes alone achieved MRR 0.560 and metadata achieved 0.740. Precise queries
are already at ceiling for first place. The three harder groups have room
for improvement. No generated analysis was used in this baseline.

## Reproduce without paid calls

Run from this directory with Python 3.11+ and the repository's Rust toolchain.
Install dependencies with `python -m pip install -r requirements.txt` for
the optional local secrets file. The Rust adapter needs the dependencies
from the root Cargo.lock cached locally. Run `cargo fetch --locked` if needed.

```bash
python run.py plan
python -m unittest -v
```

The tests simulate all submissions, results and grades in memory, then use
the real local search engine. They never contact a model or read credentials.

On a fresh checkout only, `python run.py metadata` uses one YouTube Data
API `videos.list` request for all 15 videos. This consumes YouTube quota.
It checks that the public videos still match their expected durations.
Use `YOUTUBE_API_KEY` or the corresponding Kubernetes Secret document in
the ignored root `secrets.yaml`. Skip this step if `.work/auto-agentic/metadata.json`
already exists and you want to retain the original snapshot.

```bash
python run.py prepare
python run.py baseline
```

Preparation stages one two-request pilot and one main batch per model
under ignored `.work/auto-agentic/requests/`. The new run directory keeps
the earlier single-mode experiment intact. Preparation freezes the notes, queries, metadata,
settings, rubric and requests. Baseline writes `baseline.csv` and
`baseline-summary.csv`. Neither step submits anything.

## Later execution and cost

Using [Gemini Batch pricing](https://ai.google.dev/gemini-api/docs/pricing)
and [GPT-5.4 mini pricing](https://developers.openai.com/api/docs/models/gpt-5.4-mini),
the planning estimate is **$70.93 USD** before credits or retries. It uses
the doubled January 2027 Flash 3.8 price throughout. Generation costs
about $64.35 ($13.79 for Flash, $13.79 for Hydrogen and $36.77 for Carbon),
observation sheets $0.80, and up to 720 grades about $5.77.
Estimates use 75 video/metadata tokens and 25 audio tokens per second,
150 prompt tokens, full output caps and 2,500 extra input tokens per grade.
Both modes use the same planning assumptions. Frame selection, tool calls,
thinking and grading lengths can change the actual cost. For example, halving
duration-based input tokens across both modes and the viewing sheets would
reduce the estimate to about $49.28 with the same output assumptions.

**Paid steps are disabled unless explicitly requested.** For a later run
supply `GEMINI_API_KEY` and `OPENAI_API_KEY` or use the matching
`obsidian-mcp-gemini` and `obsidian-mcp-openai` documents in `secrets.yaml`.
Each of `pilot`, `main` and `grade` requires both `--allow-paid` and
`--budget USD`. That amount is cumulative for this experiment. No budget
is inherited from the separate image benchmark or the reader.

1. Run the `pilot` step first. Each model receives the raccoon video in
   both modes with the default prompt at 2,048 tokens. This checks batch
   compatibility with public YouTube inputs. Those six rows count toward
   the matrix. No automatic fallback to a different mode or service occurs.
2. Run `python run.py collect` to poll Google once per outstanding batch
   and save finished results. Each line shows the stage, model, job state,
   total requests and any successful, failed or pending counts Google
   reports. Missing counts are unknown. Repeat later if pending.
   The [Batch API](https://ai.google.dev/gemini-api/docs/batch-api)
   targets 24 hours per wave. Inspect `python run.py status` and check for
   provider errors before proceeding. The `status` command only reads the
   local ledger, including batch identifiers and estimated spend.
3. After pilots succeed, `main` submits the remaining 714 candidates and
   15 references. Collect again until complete. Then `grade` evaluates
   complete candidates with a complete reference. Repeating these steps
   skips previously reserved work.
4. Run `python run.py report` locally. Inspect `.work/auto-agentic/measurements.csv`,
   `summary.csv`, `retrieval.csv`, `ranking.csv` and `raccoon.json`.
   Truncated responses are recorded but never indexed. Text over the
   reader's 16 KiB limit is marked unusable even if the judge accepts it.
   Unusable responses fall back to metadata for retrieval and score zero
   in adjusted utility. Missing grades leave adjusted utility blank.
   Only configurations with all 15 generation outcomes enter retrieval.

The SQLite ledger reserves each batch estimate plus 20% before submission.
This is a planning guard, not a guaranteed invoice ceiling. It reserves
each grade separately. Actual token counts are repriced at the matrix rates
with no cache discounts. Missing usage retains an estimate. The ledger
preserves unconfirmed reservations after ambiguous network failures to
prevent accidental duplicate charges. Check provider job history against
the staged display name before reconciling a failure. Keep the ledger and
metadata together. Archive the entire `.work/` directory before intentionally
starting a separate experiment.

## Flash 3.8 processing comparison

`modes.py` uses the public raccoon pilot and the same 2,048-token cap. It
keeps diagnostic results separate from the main matrix and counts them
against the same cumulative budget. With `--video-mime` the comparison
reuses the collected AUTO and AGENTIC pilots and submits only STATIC.
Omitting the flag reproduces the original missing-MIME diagnostic for
all three modes, which previously failed validation.
The YouTube URL, prompt and generation settings remain identical.

Run from this directory. Set `BUDGET_USD` to the cumulative amount approved
for this experiment before using the two paid commands.

```bash
python modes.py batch --video-mime --allow-paid --budget "$BUDGET_USD"
python modes.py collect --video-mime
# Repeat collect until the batch finishes, then retry only unusable responses.
python modes.py retry --video-mime --allow-paid --budget "$BUDGET_USD"
python modes.py rank --video-mime
```

Each standard retry sends the same generation request once. The runner
keeps the original Batch result, including failures, in the ledger. See
`modes.json` and `modes-mp4.json` in `.work/auto-agentic/` for descriptions, error codes,
usage and costs. Missing usage retains a conservative estimate, including
for validation errors. The `rank` step reruns the four frozen queries with
the other 14 notes held at their metadata baseline. This measures the
effect of one description and cannot establish a winner for the full corpus.
