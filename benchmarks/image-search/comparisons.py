"""Matched comparisons for the temperature study. Each image is one bootstrap unit."""
from collections import defaultdict
from statistics import mean, pstdev

from report import paired_interval, summarize, table, write_csv

BASE = ("default", "default")
CONTROL = ("none", "default")


def condition(key):
    effort, temp = key
    return "Baseline" if key == BASE else "Control" if key == CONTROL else f"T={temp}"


def split(rows):
    arms = defaultdict(list)
    for row in rows:
        arms[row["effort"], row["temperature"]].append(row)
    return arms


def matched(left, right):
    def indexed(rows):
        return {(r["case"], r["model"], r["prompt"], r["limit"]): r
                for r in rows if r["utility"] is not None}

    first, second = indexed(left), indexed(right)
    return [(first[k], second[k]) for k in sorted(first.keys() & second.keys())]


def compare(left, right):
    pairs = matched(left, right)
    if not pairs:
        return None
    per_image = defaultdict(list)
    deltas = []
    for before, after in pairs:
        delta = after["utility"] - before["utility"]
        per_image[before["case"]].append(delta)
        deltas.append(delta)
    # Keep all configurations on the same image together when resampling.
    image_means = [{"case": k, "utility": mean(v)} for k, v in per_image.items()]
    zero = [dict(r, utility=0) for r in image_means]
    delta, lo, hi = paired_interval(image_means, zero)
    return dict(pairs=len(pairs), images=len(per_image), delta=delta, low=lo, high=hi,
                wins=sum(d > 0 for d in deltas), ties=deltas.count(0), losses=sum(d < 0 for d in deltas),
                mean_abs_change=mean(map(abs, deltas)),
                delta_truncated=sum((b["caption_status"] == "length") - (a["caption_status"] == "length")
                                    for a, b in pairs),
                delta_cost_200=200 * mean(b["cold_usd"] - a["cold_usd"] for a, b in pairs))


def temperature_report(lines, directory, rows):
    arms = split(rows)
    temps = sorted((k for k in arms if k not in (BASE, CONTROL)), key=lambda k: float(k[1]))
    order = [BASE, CONTROL, *temps]
    contrasts = [(BASE, CONTROL), *((CONTROL, k) for k in temps), *zip(temps, temps[1:])]
    new = summarize(arms[CONTROL] + [r for k in temps for r in arms[k]])
    lines.extend(["## Sampling conditions", "",
                  "The shortlist was selected on baseline utility, breaking ties by lower estimated fresh cost. "
                  "The original default settings are the baseline. The control disables reasoning and omits "
                  "temperature. The explicit temperatures also disable reasoning. "
                  "Use the control for temperature comparisons. The baseline has a selection advantage.", "",
                  f"Excluding baseline rows, the new conditions used ${new['caption_usd']:.4f} for captions "
                  f"and ${new['grade_usd']:.4f} for grading, ${new['caption_usd'] + new['grade_usd']:.4f} combined. "
                  "These amounts exclude compatibility probes and requests with no reported usage."])
    aggregates = []
    for key in order:
        data = arms[key]
        observed = [r["utility"] for r in data if r["utility"] is not None]
        done = [r for r in data if r["caption_status"] != "missing"]
        aggregates.append(dict(condition=condition(key), **summarize(data),
                               spread=pstdev(observed) if observed else None,
                               tokens=mean(r["caption_output"] for r in done) if done else None,
                               reasoning=mean(r["caption_reasoning"] for r in done) if done else None))
    table(lines, aggregates, dict(condition="Condition", n="Calls", utility="Utility", spread="SD",
                                  houdini="Houdini", synthetic="Synthetic", tokens="Output tokens",
                                  reasoning="Of which reasoning", truncated="Cut short",
                                  caption_usd="Captions", grade_usd="Grades", cold_200="200 fresh"))
    lines.extend(["SD describes score variation across cases and configurations. There was only one sample "
                  "per cell, so this study cannot estimate repeatability on the same input.", "",
                  "## Paired changes", "",
                  "Positive deltas favor the second condition. The descriptive 95% intervals resample images "
                  "with all their configurations together. Mean absolute change measures score movement in "
                  "either direction. Differences can also reflect sampling and grading noise. "
                  "Cost changes are USD per 200 fresh captions."])
    subsets = [("All", rows), ("Houdini", [r for r in rows if r["style"] == "houdini"]),
               ("Synthetic", [r for r in rows if r["style"] != "houdini"])]
    subsets.extend((model, [r for r in rows if r["model"] == model]) for model in sorted({r["model"] for r in rows}))
    comparisons = []
    for subset, data in subsets:
        by_arm = split(data)
        for a, b in contrasts:
            result = compare(by_arm[a], by_arm[b])
            if result:
                comparisons.append(dict(subset=subset, change=f"{condition(a)} to {condition(b)}", **result))
    if comparisons:
        by_config = defaultdict(list)
        for row in rows:
            by_config[row["model"], row["prompt"], row["limit"]].append(row)
        details = []
        for (model, prompt, limit), data in by_config.items():
            by_arm = split(data)
            for a, b in contrasts:
                result = compare(by_arm[a], by_arm[b])
                if result:
                    details.append(dict(model=model, prompt=prompt, limit=limit,
                                        change=f"{condition(a)} to {condition(b)}", **result))
        if details:
            write_csv(directory / "paired.csv", details)
        write_csv(directory / "comparisons.csv", comparisons)
        table(lines, comparisons, dict(subset="Set", change="Comparison", pairs="Pairs", delta="Delta",
                                       low="Low", high="High", wins="Wins", ties="Ties", losses="Losses",
                                       mean_abs_change="Mean abs.", delta_truncated="Cut short change",
                                       delta_cost_200="Cost change"))
    else:
        lines.append("No matching pairs yet.")
