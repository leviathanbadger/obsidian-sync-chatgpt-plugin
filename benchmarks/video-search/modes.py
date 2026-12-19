"""Compare Flash 3.8 video processing modes without changing the frozen benchmark."""
import argparse
import copy
import math
import re

import run
from report import KINDS, accepted, rank, with_metadata

MODEL = "gemini-3.8-flash"
ENDPOINT = "/v1beta/models/" + MODEL
JOB = "mode-comparison"


def variants(rows, video_mime=False):
    original, = [r for r in rows if r["model"] == MODEL and r["stage"] == "pilot"]
    if original["request"]["contents"][0]["parts"][0].get("mediaProcessing") != "AUTO":
        raise ValueError("Expected an AUTO pilot")
    result = []
    for mode in ("AUTO", "STATIC", "AGENTIC"):
        row = copy.deepcopy(original)
        row["mode"] = mode
        if mode != "AUTO":
            row["key"] += "." + mode
        video = row["request"]["contents"][0]["parts"][0]
        video["mediaProcessing"] = mode
        if video_mime:
            row["key"] += ".mp4"
            video["fileData"]["mimeType"] = "video/mp4"
        result.append(row)
    return result


def group(rows):
    if "mimeType" in rows[0]["request"]["contents"][0]["parts"][0]["fileData"]:
        return JOB + "-mp4", rows
    # Reuse the original AUTO pilot for the comparison without a MIME type.
    return JOB, rows[1:]


def submit(db, rows, cfg, budget):
    name, extra = group(rows)
    if name == JOB and rows[0]["key"] not in run.answers(db):
        raise ValueError("Collect the original AUTO pilot first")
    token = run.key("gemini")
    if run.reserve(db, name, 1.2 * sum(run.estimate(r, cfg) for r in extra), budget):
        job = run.call("gemini", ENDPOINT + ":batchGenerateContent", token, run.batch(extra))["name"]
        if not re.fullmatch(r"batches/[a-zA-Z0-9_-]+", job):
            raise ValueError("Unexpected job identifier")
        # Keep the main runner's collector scoped to the original experiment.
        with db:
            db.execute("UPDATE jobs SET status=? WHERE id=?", ("diagnostic/" + job, name))
        print("Submitted", ", ".join(r["mode"] for r in extra))


def collect(db, rows, cfg):
    name, extra = group(rows)
    job = db.execute("SELECT status FROM jobs WHERE id=?", (name,)).fetchone()
    if not job or job[0] == "done":
        return
    if not re.fullmatch(r"diagnostic/batches/[a-zA-Z0-9_-]+", job[0]):
        raise ValueError("Check the diagnostic submission with Google before proceeding")
    result = run.call("gemini", "/v1beta/" + job[0].removeprefix("diagnostic/"), run.key("gemini"))
    state = result.get("metadata", {}).get("state", "UNKNOWN")
    print(state)
    if state in ("BATCH_STATE_SUCCEEDED", "JOB_STATE_SUCCEEDED"):
        run.finish(db, name, run.decode_batch(result, extra, cfg))


def retry(db, rows, cfg, budget):
    results = run.answers(db)
    for row in rows:
        failed = results.get(row["key"])
        if not failed or accepted(failed):
            continue
        name = "standard-" + row["key"]
        token = run.key("gemini")
        # The frozen planning rates assume a 50% Batch discount.
        if not run.reserve(db, name, 2 * 1.2 * run.estimate(row, cfg), budget):
            continue
        response = run.call("gemini", ENDPOINT + ":generateContent", token, row["request"],
                            diagnostic=True)
        result = run.decode_response(response, row, cfg, standard=True)
        if "error" in response:
            result["error_code"] = response["error"]["code"]
            result["topics"] = response["error"]["topics"]
        run.finish(db, name, {name: result})


def show(db, rows):
    results = run.answers(db)
    report = {}
    for row in rows:
        for method, prefix in [("batch", ""), ("standard", "standard-")]:
            item = results.get(prefix + row["key"])
            if item:
                label = row["mode"] + " " + method
                report[label] = item
                print(label, item["status"], "usable", accepted(item),
                      "estimate" if item["estimated"] else "usage", "%.6f USD" % item["usd"])
                if "error_code" in item:
                    print("Provider error", item["error_code"], *item.get("topics", []))
    print("Cumulative spent or reserved %.6f USD" % run.spent(db))
    return report


def compare(cases, meta, results):
    # Hold the other 14 notes fixed. Only the target receives an extra passage.
    index, = [i for i, case in enumerate(cases) if case["id"] == "raccoon"]
    queries = [cases[index]["queries"][k] for k in KINDS]
    target = f"n{index:04}.md"
    published = with_metadata(cases, meta)
    corpora = {"metadata": published}
    for label, item in results.items():
        if accepted(item):
            notes = published.copy()
            notes[index] += "\n" + item["text"]
            corpora[label] = notes
    print("Rank among", len(cases), "notes:", *KINDS)
    for label, rankings in zip(corpora, rank(list(corpora.values()), queries)):
        print(label, *(hits.index(target) + 1 if target in hits else "-" for hits in rankings))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["batch", "collect", "retry", "status", "rank"])
    parser.add_argument("--allow-paid", action="store_true")
    parser.add_argument("--budget", type=float)
    parser.add_argument("--video-mime", action="store_true",
                        help="Compare all three modes with explicit video/mp4 on the YouTube fileData")
    args = parser.parse_args()
    if args.action in ("batch", "retry") and not (
            args.allow_paid and args.budget and math.isfinite(args.budget) and args.budget > 0):
        parser.error("Paid steps need --allow-paid and --budget USD")
    cases, cfg = run.inputs()
    rows = list(run.tasks(cases, cfg))
    meta = run.load(run.WORK / "metadata.json")
    digest = run.fingerprint([cases, cfg, meta, rows, run.RUBRIC])
    if run.load(run.WORK / "manifest.json")["digest"] != digest:
        raise ValueError("Inputs changed. Check the frozen manifest.")
    db = run.connect(run.WORK / "ledger.sqlite", digest)
    try:
        modes = variants(rows, args.video_mime)
        if args.action == "batch":
            submit(db, modes, cfg, args.budget)
        elif args.action == "collect":
            collect(db, modes, cfg)
        elif args.action == "retry":
            retry(db, modes, cfg, args.budget)
        filename = "modes-mp4.json" if args.video_mime else "modes.json"
        results = show(db, modes)
        run.save(run.WORK / filename, results)
        if args.action == "rank":
            compare(cases, meta, results)
    finally:
        db.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        raise SystemExit(str(exc) if type(exc) in (ValueError, RuntimeError) else
                         f"{type(exc).__name__}. Check the ledger before retrying.") from None
