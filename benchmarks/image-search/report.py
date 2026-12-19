"""Offline summaries. Only the OpenAI judge assigns scores."""
import csv
from collections import Counter, defaultdict
import json
from pathlib import Path
import random
import sqlite3
from statistics import mean


def usage_fields(call, prefix):
    usage = json.loads(call["usage"]) if call else {}
    details = usage.get("prompt_tokens_details") or {}
    return {
        prefix + "_snapshot": call["snapshot"] if call else "",
        prefix + "_status": call["status"] if call else "missing",
        prefix + "_usd": call["usd"] if call else 0.0,
        prefix + "_input": usage.get("prompt_tokens", 0),
        prefix + "_cached": details.get("cached_tokens") or 0,
        prefix + "_writes": details.get("cache_write_tokens") or 0,
        prefix + "_output": usage.get("completion_tokens", 0),
        prefix + "_reasoning": (usage.get("completion_tokens_details") or {}).get("reasoning_tokens") or 0,
        prefix + "_seconds": round(call["seconds"], 3) if call else None,
    }


def evaluate(cfg, cell, caption, grade):
    case, model, prompt, limit, *sampling = cell
    row = dict(case=case["id"], style=case["style"], genre=case["genre"], model=model,
               prompt=prompt, limit=limit, **usage_fields(caption, "caption"), **usage_fields(grade, "grade"))
    if sampling:
        effort, temp = sampling
        row.update(effort=effort or "default", temperature=str(temp) if temp is not None else "default")
    # Reprice repeated prefixes as fresh writes (or ordinary input on older models).
    rate = cfg["ratesPerMillion"][model]
    row["cold_usd"] = (row["caption_usd"] + row["caption_cached"] *
                       (rate.get("write", rate["input"]) - rate["cached"]) / 1e6)
    scores = json.loads(grade["response"]) if grade and grade["status"] == "ok" else {}
    for name in cfg["weights"]:
        row[name] = scores.get(name)
    row["score"] = (25 * sum(w * scores[k] for k, w in cfg["weights"].items())) if scores else None
    # The reader discards truncated/refused responses. Failed evaluations are unknown.
    row["utility"] = 0 if caption and caption["status"] != "ok" else row["score"]
    row["caption"] = json.loads(caption["response"]) if caption else None
    row["reason"] = scores.get("reason")
    return row


def average(rows, column):
    values = [r[column] for r in rows if r[column] is not None]
    return mean(values) if values else None


def summarize(rows):
    completed = [r for r in rows if r["caption_status"] != "missing"]
    real = [r for r in rows if r["style"] == "houdini"]
    other = [r for r in rows if r["style"] != "houdini"]
    cold = mean(r["cold_usd"] for r in completed) * 200 if completed else None
    return dict(n=len(completed), graded=sum(r["score"] is not None for r in rows),
                evaluated=sum(r["utility"] is not None for r in rows),
                truncated=sum(r["caption_status"] == "length" for r in rows),
                usable=sum(r["caption_status"] == "ok" for r in rows),
                utility=average(rows, "utility"), score=average(rows, "score"),
                houdini=average(real, "utility"), synthetic=average(other, "utility"),
                alignment=average(rows, "alignment"), grounding=average(rows, "grounding"),
                retrieval=average(rows, "retrieval"), caption_usd=sum(r["caption_usd"] for r in rows),
                grade_usd=sum(r["grade_usd"] for r in rows), cold_200=cold)


def group(rows, *columns):
    groups = defaultdict(list)
    for row in rows:
        groups[tuple(row[k] for k in columns)].append(row)
    return [(dict(zip(columns, key), **summarize(data)), data) for key, data in sorted(groups.items())]


def write_csv(path, rows):
    with path.open("w", newline="", encoding="utf-8") as out:
        writer = csv.DictWriter(out, fieldnames=rows[0].keys())
        writer.writeheader()
        for row in rows:
            # Avoid executable spreadsheet formulas in untrusted model text.
            writer.writerow({k: ("'" + v if isinstance(v, str) and v.lstrip().startswith(("=", "+", "-", "@"))
                                 else round(v, 9) if isinstance(v, float) else v)
                             for k, v in row.items()})


def paired_interval(a, b):
    """Percentile bootstrap over shared cases. Keep the two estimates paired."""
    first = {r["case"]: r["utility"] for r in a}
    second = {r["case"]: r["utility"] for r in b}
    diff = [first[i] - second[i] for i in sorted(first.keys() & second.keys())
            if first[i] is not None and second[i] is not None]
    if not diff:
        return None
    rng = random.Random(120)
    values = sorted(mean(rng.choices(diff, k=len(diff))) for _ in range(2000))
    return mean(diff), values[49], values[1949]


def frontier(complete):
    best = -1
    for row, cases in sorted(complete, key=lambda pair: (pair[0]["cold_200"], -pair[0]["utility"])):
        if row["utility"] > best:
            best = row["utility"]
            yield row, cases


def table(lines, rows, columns):
    lines.extend(["", "| " + " | ".join(columns.values()) + " |",
                  "|" + "---|" * len(columns)])
    for row in rows:
        cells = []
        for k in columns:
            v = row[k]
            if v is None:
                cells.append("—")
            elif k in ("caption_usd", "grade_usd", "cold_200"):
                cells.append(f"${v:.4f}")
            elif k == "delta_cost_200":
                cells.append(f"{v:+.4f}")
            elif isinstance(v, float):
                cells.append(f"{v:.2f}")
            else:
                cells.append(str(v))
        lines.append("| " + " | ".join(cells) + " |")
    lines.append("")


def label(row):
    name = f"{row['model']} / {row['prompt']} / {row['limit']}"
    if "effort" in row:
        name += f" / {row['effort']} / {row['temperature']}"
    return name


def report(directory, cfg, cells, keys):
    path = Path(directory) / "calls.sqlite"
    if not path.is_file():
        raise SystemExit("No saved calls for this experiment")
    db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    calls = list(db.execute("SELECT * FROM calls ORDER BY id"))
    db.close()
    saved = {c["key"]: c for c in calls if c["response"] is not None}
    rows = [evaluate(cfg, cell, *(saved.get(k) for k in keys(cfg, *cell))) for cell in cells]
    config = {"model": "Model", "prompt": "Prompt", "limit": "Limit"}
    study = "temperature" in rows[0]
    if study:
        directory = directory / "temperature"
        directory.mkdir(exist_ok=True)
        config.update(effort="Effort", temperature="Temp")
    rows.sort(key=lambda r: tuple(r[k] for k in (*config, "case")))
    write_csv(directory / "pairs.csv", rows)
    write_csv(directory / "measurements.csv", [
        {k: v for k, v in row.items() if k not in ("caption", "reason")} for row in rows
    ])
    # Embed text as inert JSON. The explorer only requests a source image when
    # explicitly opened and renders provider strings via textContent.
    payload = {"rows": rows, "prompts": cfg["prompts"],
               "cases": {cell[0]["id"]: cell[0] for cell in cells}}
    template = Path(__file__).with_name("explore.html").read_text(encoding="utf-8")
    inert = json.dumps(payload).replace("<", "\\u003c")
    (directory / "explore.html").write_text(template.replace("__DATA__", inert), encoding="utf-8")
    groups = group(rows, *config)
    complete = [(r, data) for r, data in groups if r["evaluated"] == len(data)]
    ranked = sorted(complete, key=lambda pair: (-pair[0]["utility"], pair[0]["cold_200"]))
    write_csv(directory / "matrix.csv", [r for r, _ in groups])
    write_csv(directory / "styles.csv", [r for r, _ in group(rows, *config, "style")])
    write_csv(directory / "calls.csv", [{k: c[k] for k in c.keys() if k != "response"} for c in calls])
    total = summarize(rows)
    tracked = sum(c["usd"] for c in calls)
    uncertain = sum(c["usd"] for c in calls if c["response"] is None)
    counts = Counter(c["status"] for c in calls)
    print(f"{total['n']}/{len(rows)} captions, {total['graded']} grades. Ledger USD {tracked:.4f}", counts)
    lines = ["# Image caption benchmark", "",
             f"{total['n']:,} of {len(rows):,} captions completed. {total['usable']:,} were usable, "
             f"{total['truncated']:,} hit the token limit, and {total['graded']:,} were graded by "
             f"`{cfg['judge']}`. {len(complete)} of {len(groups)} configurations have all cases evaluated.", "",
             f"Estimated spend for the current matrix was ${total['caption_usd']:.4f} on captions and "
             f"${total['grade_usd']:.4f} on grading. The cumulative ledger including outstanding "
             f"reservations and earlier requests totals ${tracked:.4f}. "
             f"It includes ${uncertain:.4f} reserved for calls without reported usage. "
             f"These estimates use API token counts and rates dated {cfg['ratesAsOf']}.", "",
             "Utility is the mean weighted grade out of 100, counting unusable captions as zero. "
             "Grade averages only completed reviews. Missing requests and missing grades do not count as zero. "
             "Houdini and synthetic columns report utility separately. "
             "The 200-image estimate uses observed caption lengths and replaces cached reads with fresh inputs. "
             "It excludes evaluation and application retries.", ""]
    if study:
        from comparisons import temperature_report
        lines[0] = "# Temperature and reasoning benchmark"
        temperature_report(lines, directory, rows)
    metrics = {"utility": "Utility", "score": "Grade", "houdini": "Houdini", "synthetic": "Synthetic",
               "truncated": "Cut short", "caption_usd": "Captions", "grade_usd": "Grades", "cold_200": "200 fresh"}
    if ranked:
        best, best_cases = ranked[0]
        economical, cheap_cases = min((pair for pair in ranked if pair[0]["utility"] >= best["utility"] - 2),
                                        key=lambda pair: pair[0]["cold_200"])
        lines.extend(["## Cost and quality", "",
                      f"The highest observed utility was {best['utility']:.2f} for **{label(best)}** "
                      f"at ${best['cold_200']:.4f} per 200 fresh images.", ""])
        if economical != best:
            lines.extend([f"The cheapest complete configuration within two points was **{label(economical)}** "
                          f"at ${economical['cold_200']:.4f} per 200 fresh images.", ""])
        else:
            lines.extend(["The leader was also the cheapest configuration within two points of the top score.", ""])
        if len(ranked) > 1:
            comparison, compared_cases = ranked[1] if economical == best else (economical, cheap_cases)
            delta, lo, hi = paired_interval(best_cases, compared_cases)
            lines.extend([f"The leader's paired difference against **{label(comparison)}** was {delta:+.2f} points "
                          f"(descriptive 95% bootstrap interval {lo:+.2f} to {hi:+.2f}). "
                          "The interval resamples images. It does not account for selecting the leader on the "
                          "same data, model randomness or systematic judge bias.", ""])
        lines.append("Each row below improves on the utility of every cheaper complete configuration.")
        table(lines, [r for r, _ in frontier(complete)], config | metrics)
        lines.append("### Best complete configuration for each model")
        table(lines, [next(r for r, _ in ranked if r["model"] == m)
                      for m in sorted({r["model"] for r, _ in ranked})], config | metrics)
        lines.extend(["### Shortlists by image set", "",
                      "Each set has a highest-utility row and the cheapest choice within two points. "
                      "Costs here reflect the images in that set alone. Ties favor lower fresh cost."])
        choices = []
        for title, subset in (("All", rows),
                              ("Houdini", [r for r in rows if r["style"] == "houdini"]),
                              ("Synthetic", [r for r in rows if r["style"] != "houdini"])):
            options = [r for r, data in group(subset, *config)
                       if r["evaluated"] == len(data)]
            if not options:
                continue
            leader = max(options, key=lambda r: (r["utility"], -r["cold_200"]))
            value = min((r for r in options if r["utility"] >= leader["utility"] - 2),
                        key=lambda r: (r["cold_200"], -r["utility"]))
            for category, item in (("Leader", leader), ("Value", value)):
                choices.append(dict(item, subset=title, pick=category))
        table(lines, choices, {"subset": "Set", "pick": "Pick"} | config |
              {"utility": "Utility", "truncated": "Cut short", "cold_200": "200 fresh"})
    for k, title in (("model", "Model"), ("prompt", "Prompt"), ("limit", "Token limit"), ("style", "Image style")):
        lines.append("## " + title + " averages")
        table(lines, [r for r, _ in group(rows, k)], {k: title, "n": "Calls", "graded": "Graded"} | metrics)
    lines.append("## All configurations")
    table(lines, [r for r, _ in groups], config | {"n": "Calls", "graded": "Graded"} | metrics)
    (directory / "report.md").write_text("\n".join(lines), encoding="utf-8")
