"""Prepare offline or explicitly submit, collect and grade a frozen experiment."""
import argparse
import http.client
import json
import math
import os
import re
import sqlite3

from experiment import (ROOT, WORK, RUBRIC, batch, cost, estimate, fingerprint, identifier,
                        inputs, load, metadata, plan, review, save, tasks)


def key(service):
    value = os.environ.get(service.upper() + "_API_KEY")
    if not value:
        import yaml
        documents = yaml.safe_load_all((ROOT.parents[1] / "secrets.yaml").read_bytes())
        value = next((d["stringData"]["apiKey"] for d in documents if d
                      and d["metadata"]["name"] == "obsidian-mcp-" + service), "")
    if not value or value.strip() == "REPLACE_ME":
        raise ValueError("Missing credential for " + service)
    return value.strip()


def call(service, path, token, payload=None, *, diagnostic=False):
    # Fixed HTTPS hosts. Never automatically follow redirects or retry a POST.
    host = {"youtube": "youtube.googleapis.com", "gemini": "generativelanguage.googleapis.com",
            "openai": "api.openai.com"}[service]
    headers = {"Authorization": "Bearer " + token} if service == "openai" else {"x-goog-api-key": token}
    headers["Content-Type"] = "application/json"
    connection = http.client.HTTPSConnection(host, timeout=150)
    try:
        body = json.dumps(payload).encode() if payload is not None else None
        connection.request("GET" if body is None else "POST", path, body, headers)
        response = connection.getresponse()
        if response.status != 200:
            if diagnostic:
                # Capture only known validation topics, never raw provider errors.
                body = response.read(65536).lower()
                topics = [term for term in ("agentic", "auto", "static", "mediaProcessing",
                          "media_processing", "mime", "youtube", "candidateCount", "thinking",
                          "invalid argument", "not supported", "not allowed")
                          if term.lower().encode() in body]
                return {"error": {"code": response.status, "topics": topics}}
            raise RuntimeError(f"{service} HTTP {response.status}")
        return json.loads(response.read(64 * 1024 * 1024))
    finally:
        connection.close()


def fetch_metadata(cases):
    ids = ",".join(c["url"][-11:] for c in cases)
    path = "/youtube/v3/videos?part=snippet,contentDetails,status&id=" + ids
    save(WORK / "metadata.json", metadata(cases, call("youtube", path, key("youtube"))["items"]))


def groups(rows):
    for stage in ("pilot", "main"):
        for model in sorted({r["model"] for r in rows}):
            selected = [r for r in rows if r["model"] == model and r["stage"] == stage]
            if selected:
                yield stage + "-" + model, selected


def prepare(cases, cfg, meta, rows):
    if any(meta[c["id"]]["url"] != c["url"] for c in cases):
        raise ValueError("Stale metadata")
    for name, group in groups(rows):
        save(WORK / "requests" / (name + ".json"), batch(group))
    frozen = fingerprint([cases, cfg, meta, rows, RUBRIC])
    save(WORK / "manifest.json", {"digest": frozen, "rows": [r["key"] for r in rows]})
    print("Prepared", frozen[:16], "locally")
    return frozen


def connect(path, digest):
    db = sqlite3.connect(path, timeout=5)
    with db:
        db.execute("CREATE TABLE IF NOT EXISTS manifest(id INTEGER PRIMARY KEY, hash TEXT)")
        db.execute("INSERT OR IGNORE INTO manifest VALUES (1,?)", (digest,))
        if db.execute("SELECT hash FROM manifest").fetchone()[0] != digest:
            raise ValueError("Inputs differ from this run. Preserve the existing ledger.")
        db.execute("CREATE TABLE IF NOT EXISTS jobs(id TEXT PRIMARY KEY, status TEXT, usd REAL)")
        db.execute("CREATE TABLE IF NOT EXISTS answers(id TEXT PRIMARY KEY, value TEXT)")
    return db


def spent(db):
    return db.execute("SELECT coalesce(sum(usd),0) FROM jobs").fetchone()[0]


def reserve(db, name, usd, budget):
    # Commit before submission. An ambiguous timeout must never duplicate paid work.
    with db:
        db.execute("BEGIN IMMEDIATE")
        if db.execute("SELECT 1 FROM jobs WHERE id=?", (name,)).fetchone():
            return False
        if not math.isfinite(budget) or usd <= 0 or spent(db) + usd > budget:
            raise ValueError(f"Paused before {name}. Already reserved or spent {spent(db):.4f} USD.")
        db.execute("INSERT INTO jobs VALUES (?, 'unconfirmed', ?)", (name, usd))
    return True


def answers(db):
    return {k: json.loads(v) for k, v in db.execute("SELECT id,value FROM answers")}


def finish(db, name, records):
    with db:
        db.executemany("INSERT INTO answers VALUES (?,?)",
                       [(k, json.dumps(v)) for k, v in records.items()])
        db.execute("UPDATE jobs SET status='done', usd=? WHERE id=?",
                   (sum(v["usd"] for v in records.values()), name))


def submit(db, stage, rows, cfg, budget):
    if stage == "main":
        saved = answers(db)
        if any(r["key"] not in saved or saved[r["key"]]["status"] not in ("STOP", "MAX_TOKENS")
               for r in rows if r["stage"] == "pilot"):
            raise ValueError("Collect successful pilots before requesting the remaining cells")
    token = key("gemini")
    for name, group in groups(rows):
        if group[0]["stage"] != stage:
            continue
        payload = batch(group)
        if not reserve(db, name, 1.20 * sum(estimate(r, cfg) for r in group), budget):
            continue
        path = "/v1beta/models/" + group[0]["model"] + ":batchGenerateContent"
        job = call("gemini", path, token, payload)["name"]
        if not re.fullmatch(r"batches/[a-zA-Z0-9_-]+", job):
            raise ValueError("Unexpected job identifier")
        with db:
            db.execute("UPDATE jobs SET status=? WHERE id=?", (job, name))
        print("Submitted", name, len(group))


def decode_response(output, row, cfg, *, standard=False):
    candidate = (output.get("candidates") or [{}])[0]
    status = candidate.get("finishReason", "ERROR")
    text = "\n".join(p["text"] for p in candidate.get("content", {}).get("parts", [])
                     if "text" in p and not p.get("thought")).strip()
    if status == "STOP" and not text:
        status = "EMPTY"
    usage = output.get("usageMetadata", {})
    known = "totalTokenCount" in usage
    usd = cost(usage, cfg["models"][row["model"]]) if known else estimate(row, cfg)
    # Matrix costs include a 50% Batch discount.
    return dict(status=status, text=text, usage=usage, usd=usd * (2 if standard else 1),
                estimated=not known)


def decode_batch(result, group, cfg):
    entries = result["response"]["inlinedResponses"]
    if isinstance(entries, dict):
        entries = entries["inlinedResponses"]
    expected = {r["key"]: r for r in group}
    records = {}
    for entry in entries:
        k = entry["metadata"]["key"]
        if k in records or k not in expected:
            raise ValueError("Unexpected batch member")
        records[k] = decode_response(entry.get("response", {}), expected[k], cfg)
        if "error" in entry:
            records[k]["error_code"] = entry["error"].get("code")
    if set(expected) != set(records):
        raise ValueError("Incomplete batch. Reservations retained.")
    return records


def collect(db, rows, cfg):
    pending = dict(groups(rows))
    jobs = db.execute("SELECT id,status FROM jobs WHERE status LIKE 'batches/%'").fetchall()
    if not jobs:
        print("No outstanding Gemini batches.")
        return
    token = key("gemini")
    for name, job in jobs:
        if not re.fullmatch(r"batches/[a-zA-Z0-9_-]+", job):
            raise ValueError("Unexpected job identifier")
        result = call("gemini", "/v1beta/" + job, token)
        meta = result.get("metadata", {})
        state = meta.get("state", "UNKNOWN")
        stats = meta.get("batchStats") or {}
        counts = [f"total={stats.get('requestCount', len(pending[name]))}"]
        for field in ("successful", "failed", "pending"):
            count = stats.get(field + "RequestCount")
            if count is not None:
                counts.append(f"{field}={count}")
        print(name, state, *counts)
        # The REST discovery schema uses BATCH_STATE_ while Google's examples use JOB_STATE_.
        if state in ("BATCH_STATE_SUCCEEDED", "JOB_STATE_SUCCEEDED"):
            finish(db, name, decode_batch(result, pending[name], cfg))


def grade(db, cases, meta, rows, cfg, budget):
    token = key("openai")
    results, judge = answers(db), cfg["judge"]
    by_id = {c["id"]: c for c in cases}
    for row in rows:
        k = row["key"]
        name = "grade-" + k
        if row["prompt"] == "reference" or name in results or results.get(k, {}).get("status") != "STOP":
            continue
        c = by_id[row["case"]]
        ref = results.get(identifier(c, cfg["referenceModel"], "reference", cfg["referenceTokens"]))
        if not ref or ref["status"] != "STOP":
            continue
        request = review(c, meta[c["id"]], ref["text"], results[k]["text"], judge)
        allowance = ((len(json.dumps(request).encode()) + 256)*judge["input"]
                     + judge["maxTokens"]*judge["output"])/1e6
        if not reserve(db, name, allowance, budget):
            continue
        response = call("openai", "/v1/chat/completions", token, request)
        usage = response["usage"]
        usd = (usage["prompt_tokens"]*judge["input"] + usage["completion_tokens"]*judge["output"])/1e6
        choice = response["choices"][0]
        value = json.loads(choice["message"]["content"]) if choice["finish_reason"] == "stop" else {}
        finish(db, name, {name: dict(usd=usd, usage=usage, grade=value)})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["plan", "metadata", "prepare", "baseline", "pilot", "main", "collect",
                                           "grade", "status", "report"])
    parser.add_argument("--allow-paid", action="store_true")
    parser.add_argument("--budget", type=float)
    args = parser.parse_args()
    action = args.action
    if action in ("pilot", "main", "grade") and not (
            args.allow_paid and args.budget and math.isfinite(args.budget) and args.budget > 0):
        parser.error("Paid steps need --allow-paid and --budget USD")
    cases, cfg = inputs()
    rows = list(tasks(cases, cfg))
    if action == "plan":
        return plan(cases, cfg)
    if action == "metadata":
        if (WORK / "ledger.sqlite").exists():
            parser.error("Metadata is frozen after starting the run")
        return fetch_metadata(cases)
    meta = load(WORK / "metadata.json")
    digest = fingerprint([cases, cfg, meta, rows, RUBRIC])
    if action == "prepare":
        if (WORK / "ledger.sqlite").exists() and load(WORK / "manifest.json")["digest"] != digest:
            parser.error("Existing run differs. Preserve its .work directory.")
        return prepare(cases, cfg, meta, rows)
    if load(WORK / "manifest.json")["digest"] != digest:
        parser.error("Inputs changed. Check the frozen manifest.")
    if action == "baseline":
        from report import retrieval, summarize, table
        records = retrieval(cases, cfg, meta, {})
        table(WORK / "baseline.csv", records)
        scores = list(summarize(records))
        table(WORK / "baseline-summary.csv", scores)
        for item in scores:
            if item["kind"] == "all":
                print(item)
        return
    if action in ("collect", "status") and not (WORK / "ledger.sqlite").exists():
        print("No benchmark batches submitted from this workspace.")
        return
    db = connect(WORK / "ledger.sqlite", digest)
    try:
        if action in ("pilot", "main"):
            submit(db, action, rows, cfg, args.budget)
        elif action == "collect":
            collect(db, rows, cfg)
        elif action == "grade":
            grade(db, cases, meta, rows, cfg, args.budget)
        elif action == "report":
            from report import report
            report(cases, cfg, meta, answers(db))
        print("Spent or reserved %.4f USD" % spent(db))
        for state, count in db.execute("SELECT status,count(*) FROM jobs GROUP BY status"):
            print(state, count)
        for (name,) in db.execute("SELECT id FROM jobs WHERE status='unconfirmed'"):
            print("Unconfirmed reservation. Check with provider before retrying", name)
    finally:
        db.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        # HTTP and configuration exceptions may contain keys or remote text.
        raise SystemExit(str(exc) if type(exc) in (ValueError, RuntimeError) else
                         f"{type(exc).__name__}. Check inputs and ledger before retrying.") from None
