"""Offline utility, measured retrieval, costs and humor. Never calls a provider."""
import csv
import json
import statistics
import subprocess

from experiment import KINDS, ROOT, WEIGHTS, WORK, identifier, load, save, settings


def rank(corpora, queries):
    # Neutral filenames keep answer keys out of the search engine.
    payload = "".join(json.dumps({"notes": notes, "queries": queries}) + "\n" for notes in corpora)
    result = subprocess.run(["cargo", "run", "--locked", "--offline", "--quiet", "-p", "obsidian-search",
                             "--example", "rank_notes"], cwd=ROOT.parents[1], text=True,
                            input=payload, stdout=subprocess.PIPE, check=True)
    ranks = [json.loads(line) for line in result.stdout.splitlines()]
    if len(ranks) != len(corpora) or any(len(row) != len(queries) for row in ranks):
        raise ValueError("Incomplete rankings")
    return ranks


def accepted(result):
    return result.get("status") == "STOP" and 0 < len(result["text"].encode()) <= 16384 and "\0" not in result["text"]


def with_metadata(cases, meta):
    published = []
    for c in cases:
        m = meta[c["id"]]
        published.append(c["note"] + " "*128 + "\n".join([m["title"], m["channel"], m["description"],
                                                         " ".join(m["tags"])]))
    return published


def retrieval(cases, cfg, meta, results, ranker=rank):
    labels = [("notes", "", "", 0), ("metadata", "", "", 0)]
    notes = [c["note"] for c in cases]
    published = with_metadata(cases, meta)
    corpora = [notes, published]
    for config in settings(cfg):
        answers = [results.get(identifier(c, *config)) for c in cases]
        if None in answers:
            continue
        labels.append(config)
        corpora.append([text + ("\n" + a["text"] if accepted(a) else "")
                        for text, a in zip(published, answers)])
    queries = [(i, k, c["queries"][k]) for i, c in enumerate(cases) for k in KINDS]
    groups = ranker(corpora, [q for _, _, q in queries])
    records = []
    for (model, mode, prompt, limit), rankings in zip(labels, groups):
        for (i, kind, query), hits in zip(queries, rankings):
            target = f"n{i:04}.md"
            pos = hits.index(target) + 1 if target in hits else 0
            records.append(dict(model=model, mode=mode, prompt=prompt, limit=limit, case=cases[i]["id"], kind=kind,
                                query=query, rank=pos or None, rr=1/pos if pos else 0,
                                top1=int(pos == 1), top3=int(0 < pos <= 3)))
    return records


def summarize(records):
    buckets = {}
    for row in records:
        for kind in (row["kind"], "all"):
            buckets.setdefault((row["model"], row["mode"], row["prompt"], row["limit"], kind), []).append(row)
    for (model, mode, prompt, limit, kind), rows in buckets.items():
        yield dict(model=model, mode=mode, prompt=prompt, limit=limit, kind=kind, queries=len(rows),
                   **{k: round(statistics.mean(r[k] for r in rows), 5) for k in ("rr", "top1", "top3")})


def scoring_rules(cases):
    # Deliberately independent of the frozen provider inputs and blind rubric.
    rules = load(ROOT / "scoring.json")
    if not isinstance(rules, dict) or not set(rules) <= {c["id"] for c in cases}:
        raise ValueError("Unknown case in scoring.json")
    maxima = {**dict.fromkeys(WEIGHTS, 4), "humor": 3}
    for case, criteria in rules.items():
        if not isinstance(criteria, dict) or not set(criteria) <= set(maxima):
            raise ValueError(f"Invalid scoring criteria for {case}")
        for field, rule in criteria.items():
            if (not isinstance(rule, dict) or set(rule) != {"minimum", "penalty"}
                    or type(rule["minimum"]) is not int or not 1 <= rule["minimum"] <= maxima[field]
                    or type(rule["penalty"]) is not int or not 0 <= rule["penalty"] <= 100):
                raise ValueError(f"Invalid scoring rule for {case}.{field}")
    return rules


def score(grade, weights, criteria):
    if not grade or any(grade.get(k) is None for k in weights):
        return None, None, None
    base = sum(grade[k] * w / 4 for k, w in weights.items())
    if any(grade.get(k) is None for k in criteria):
        return base, None, None
    deduction = sum(rule["penalty"] for k, rule in criteria.items() if grade[k] < rule["minimum"])
    penalty = min(base, deduction)
    return base, penalty, base - penalty


def rows_for(cases, cfg, results, rules):
    for config in settings(cfg):
        for c in cases:
            key = identifier(c, *config)
            answer = results.get(key)
            if not answer:
                continue
            judge = results.get("grade-" + key, {})
            grade = judge.get("grade", {})
            base, penalty, utility = score(grade, cfg["weights"], rules.get(c["id"], {}))
            usage = answer["usage"]
            yield dict(model=config[0], mode=config[1], prompt=config[2], limit=config[3], case=c["id"],
                       group="practice" if c["practice"] else "generated", seconds=c["seconds"],
                       status=answer["status"], usable=accepted(answer), usd=answer["usd"],
                       cost_estimated=answer["estimated"], grade_usd=judge.get("usd"),
                       input_tokens=usage.get("promptTokenCount"), output_tokens=usage.get("candidatesTokenCount"),
                       thought_tokens=usage.get("thoughtsTokenCount"), tool_tokens=usage.get("toolUsePromptTokenCount"),
                       total_tokens=usage.get("totalTokenCount"), base_utility=base, penalty=penalty, utility=utility,
                       **{k: grade.get(k) for k in (*WEIGHTS, "humor", "cue", "reason")})


def table(path, rows):
    if not rows:
        return
    with path.open("w", encoding="utf8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]))
        writer.writeheader()
        for row in rows:
            # Model-generated strings must not become spreadsheet formulas.
            writer.writerow({k: ("'" + v if isinstance(v, str) and v.lstrip().startswith(("=", "+", "-", "@"))
                                  else v) for k, v in row.items()})


def report(cases, cfg, meta, results, directory=WORK, ranker=rank):
    rules = scoring_rules(cases)
    records = retrieval(cases, cfg, meta, results, ranker)
    summary = list(summarize(records))
    details = list(rows_for(cases, cfg, results, rules))
    save(directory / "scoring.json", rules)
    table(directory / "retrieval.csv", records)
    table(directory / "ranking.csv", summary)
    table(directory / "measurements.csv", details)
    save(directory / "raccoon.json", [
        {**row, "analysis": results[identifier({"id": row["case"]}, row["model"], row["mode"],
                                                row["prompt"], row["limit"])]["text"]}
        for row in details if row["case"] == "raccoon"])
    baseline = next(x for x in summary if x["kind"] == "all" and x["model"] == "metadata")
    scores = []
    for s in summary:
        if not s["limit"] or s["kind"] != "all":
            continue
        group = [r for r in details if all(r[k] == s[k] for k in ("model", "mode", "prompt", "limit"))]
        original = [r["base_utility"] for r in group if r["base_utility"] is not None and r["usable"]]
        graded = [r["utility"] for r in group if r["utility"] is not None and r["usable"]]
        usable = sum(r["usable"] for r in group)
        scores.append({**s, "mrr_lift": s["rr"] - baseline["rr"], "usable": usable, "graded": len(graded),
                       "base_utility": statistics.mean(original) if original else None,
                       "base_adjusted": sum(original)/len(group) if len(original) == usable else None,
                       "utility": statistics.mean(graded) if graded else None,
                       "adjusted": sum(graded)/len(group) if len(graded) == usable else None,
                       "generation_usd": sum(r["usd"] for r in group),
                       "grade_usd": sum(r["grade_usd"] or 0 for r in group)})
    table(directory / "summary.csv", scores)
    print(f"{len(scores)} complete retrieval configurations. Metadata baseline MRR {baseline['rr']:.3f}.")
