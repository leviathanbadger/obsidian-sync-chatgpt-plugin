"""Independent paid vision benchmark. Run 'python run.py plan' before 'run'."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import csv
import hashlib
import io
import itertools
import json
import os
from pathlib import Path
import random
import sqlite3
import threading
import time
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

from PIL import Image
import openai
import yaml

ROOT = Path(__file__).resolve().parent
WORK = ROOT / ".work"
MAX_IMAGE_BYTES = 20_000_000
DIMENSIONS = ("alignment", "grounding", "retrieval")
SCHEMA = {
    "type": "json_schema", "json_schema": {
        "name": "caption_review", "strict": True, "schema": {
            "type": "object", "additionalProperties": False,
            "required": [*DIMENSIONS, "reason"],
            "properties": {
                **{k: {"type": "integer", "minimum": 0, "maximum": 4} for k in DIMENSIONS},
                "reason": {"type": "string"},
            },
        },
    },
}


def load(name):
    return json.loads((ROOT / name).read_text(encoding="utf-8"))


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(value):
    return digest(json.dumps(value, sort_keys=True).encode())


def image_url(value):
    """Allow credential-free HTTPS sources only, including any redirect."""
    if not isinstance(value, str) or any(c.isspace() or ord(c) < 32 for c in value):
        raise ValueError("Expected an HTTPS image URL")
    try:
        url = urlsplit(value)
        if (url.scheme == "https" and url.hostname and url.username is None
                and url.port != 0 and "\\" not in value):
            return value
    except ValueError:
        pass
    raise ValueError("Expected an HTTPS image URL without user information")


class ImageRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return super().redirect_request(req, fp, code, msg, headers, image_url(newurl))


def image(case):
    sha = case["sha256"]
    if len(sha) != 64 or any(c not in "0123456789abcdef" for c in sha):
        raise ValueError("Invalid SHA-256 digest")
    path = WORK / "images" / sha
    if path.is_symlink():
        raise ValueError("Expected a regular cached image")
    if path.exists():
        if not path.is_file():
            raise ValueError("Expected a regular cached image")
        with path.open("rb") as stream:
            data = stream.read(MAX_IMAGE_BYTES + 1)
    else:
        req = Request(image_url(case["url"]), headers={"User-Agent": "ImageBenchmark/1.0"})
        with build_opener(ImageRedirect()).open(req, timeout=45) as response:
            data = response.read(MAX_IMAGE_BYTES + 1)
    if len(data) > MAX_IMAGE_BYTES or digest(data) != sha:
        raise ValueError(f"{case['id']} changed or is too large. Verify the source before updating its hash.")
    with Image.open(io.BytesIO(data)) as img:
        if img.size != (case["width"], case["height"]) or max(img.size) > 2048:
            raise ValueError(f"Check dimensions for {case['id']}")
        mime = {"PNG": "png", "WEBP": "webp", "JPEG": "jpeg"}[img.format]
        img.verify()
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as stream:
            stream.write(data)
    return f"data:image/{mime};base64," + base64.b64encode(data).decode()


def matrix(cfg, cases, study=None):
    """Every round visits every configuration, rotating through a common case list."""
    cells = list(itertools.product(cfg["models"], cfg["prompts"], cfg["maxCompletionTokens"]))
    if not cells or not cases or len({c["id"] for c in cases}) != len(cases):
        raise ValueError("Need cases with unique IDs and a nonempty matrix")
    if len(set(cells)) != len(cells) or len(set(cfg["prompts"].values())) != len(cfg["prompts"]):
        raise ValueError("Duplicate matrix inputs")
    if len({c["sha256"] for c in cases}) != len(cases):
        raise ValueError("Use a unique image per case")
    if cfg["judge"] in cfg["models"]:
        raise ValueError("Choose an independent grading model")
    if set(cfg["weights"]) != set(DIMENSIONS) or not abs(sum(cfg["weights"].values()) - 1) < 1e-9:
        raise ValueError("Supply a weight for each dimension summing to one")
    if any(w < 0 for w in cfg["weights"].values()):
        raise ValueError("Negative weight")
    for model in [*cfg["models"], cfg["judge"]]:
        rates = cfg["ratesPerMillion"][model]
        if any(not 0 <= rates[k] < float("inf") for k in ["input", "cached", "output", *rates]):
            raise ValueError("Invalid USD rate")
    if any(type(n) is not int or n <= 0 for n in [cfg["judgeTokens"], *cfg["maxCompletionTokens"]]):
        raise ValueError("Supply positive token caps")
    if study is not None:
        shortlist = [tuple(c) for c in study["shortlist"]]
        temps = study["temperatures"]
        if not shortlist or len(set(shortlist)) != len(shortlist) or not set(shortlist) <= set(cells):
            raise ValueError("Expected distinct baseline configurations")
        if (not temps or len(set(temps)) != len(temps)
                or any(type(t) not in (int, float) or not 0 <= t <= 2 for t in temps)):
            raise ValueError("Expected distinct temperatures between zero and two")
        conditions = [(None, None), ("none", None)] + [("none", t) for t in temps]
        cells = [(*cell, *condition) for cell in shortlist for condition in conditions]
    rng = random.Random(489)
    order = rng.sample(cases, len(cases))
    for case in order:
        rng.shuffle(cells)
        for cell in cells:
            yield (case, *cell)


def caption_request(cfg, model, prompt, limit, url, effort=None, temperature=None):
    # Never serialize the case dictionary, filenames, context, or original URL here.
    body = {"model": model, "store": False, "max_completion_tokens": limit, "messages": [
        {"role": "user", "content": [
            {"type": "text", "text": cfg["prompts"][prompt]},
            {"type": "image_url", "image_url": {"url": url, "detail": cfg["detail"]}},
        ]}
    ]}
    if effort is not None:
        body["reasoning_effort"] = effort
    if temperature is not None:
        body["temperature"] = temperature
    return body


def review_request(cfg, context, caption, url):
    return {"model": cfg["judge"], "store": False, "max_completion_tokens": cfg["judgeTokens"],
            "response_format": SCHEMA, "messages": [
                {"role": "system", "content": cfg["rubric"]},
                {"role": "user", "content": [
                    {"type": "text", "text": json.dumps({"note": context, "caption": caption}, ensure_ascii=False)},
                    {"type": "image_url", "image_url": {"url": url, "detail": cfg["detail"]}},
                ]},
            ]}


def charge(rate, usage):
    details = usage.get("prompt_tokens_details") or {}
    cached = details.get("cached_tokens") or 0
    written = details.get("cache_write_tokens") or 0
    ordinary = max(0, usage["prompt_tokens"] - cached - written)
    return (ordinary * rate["input"] + cached * rate["cached"] + written * rate.get("write", rate["input"])
            + usage["completion_tokens"] * rate["output"]) / 1e6


def reserve(rate, body):
    # 2048 x 2048 = 4096 patches, up to 1.62x for the configured models.
    # Allow 8192 image tokens, UTF-8 bytes for text, and framing/JSON schema.
    text = sum(len((p["content"] if isinstance(p["content"], str) else p["content"][0]["text"]).encode())
               for p in body["messages"])
    return ((9216 + text) * max(rate["input"], rate["cached"], rate.get("write", 0))
            + body["max_completion_tokens"] * rate["output"]) / 1e6


def parse(response, kind):
    choice = response.choices[0]
    if choice.finish_reason != "stop":
        return choice.finish_reason or "incomplete", None
    if choice.message.refusal:
        return "refused", None
    content = (choice.message.content or "").strip()
    if not content or len(content.encode()) > 16384:
        return "invalid", None
    if kind == "caption":
        return "ok", content
    try:
        scores = json.loads(content)
        if (isinstance(scores, dict) and set(scores) == {*DIMENSIONS, "reason"}
                and isinstance(scores["reason"], str)
                and all(type(scores[k]) is int and 0 <= scores[k] <= 4 for k in DIMENSIONS)):
            return "ok", scores
    except (ValueError, TypeError, KeyError):
        pass
    return "invalid", None


class Ledger:
    """Persist reservations before sending. A crash retains its full reservation."""
    def __init__(self, path, budget):
        self.db = sqlite3.connect(path, check_same_thread=False)
        self.db.execute("""CREATE TABLE IF NOT EXISTS calls(
            id INTEGER PRIMARY KEY, key TEXT, kind TEXT, model TEXT, status TEXT, usd REAL,
            response TEXT, usage TEXT, snapshot TEXT, seconds REAL)""")
        self.budget = budget
        self.lock = threading.Lock()
        self.spent = self.db.execute("SELECT coalesce(sum(usd),0) FROM calls").fetchone()[0]
        self.done = {key: (status, json.loads(result), usd) for key, status, result, usd in
                     self.db.execute("SELECT key,status,response,usd FROM calls WHERE response IS NOT NULL")}
        self.pending = 0
        self.changed = threading.Condition(self.lock)

    def start(self, key, kind, model, ceiling, pause=None):
        with self.changed:
            while self.spent + ceiling > self.budget:
                if not self.pending or (pause is not None and pause.is_set()):
                    return None
                self.changed.wait()
            # A pending call can both release budget and trigger a global
            # stop. Check again before recording or sending a new request.
            if pause is not None and pause.is_set():
                return None
            with self.db:
                row = self.db.execute("INSERT INTO calls(key,kind,model,status,usd) VALUES(?,?,?,'pending',?)",
                                      (key, kind, model, ceiling)).lastrowid
            self.spent += ceiling
            self.pending += 1
            return row

    def finish(self, row, key, ceiling, usd, status, result, usage, snapshot, elapsed):
        with self.changed:
            encoded = json.dumps(result) if usage else None
            with self.db:
                self.db.execute("""UPDATE calls SET status=?,usd=?,response=?,usage=?,snapshot=?,seconds=?
                                   WHERE id=?""", (status, usd, encoded, json.dumps(usage), snapshot, elapsed, row))
            self.spent += usd - ceiling
            self.pending -= 1
            self.changed.notify_all()
            if usage:
                self.done[key] = (status, result, usd)


def keys(cfg, case, model, prompt, limit, *sampling):
    # Use the verified digest in place of the large data URL for checkpoint identities.
    key = fingerprint(caption_request(cfg, model, prompt, limit, case["sha256"], *sampling))
    return key, fingerprint([key, review_request(cfg, case["context"], "", case["sha256"])])


def credentials(path):
    if path:
        try:
            with open(path, encoding="utf-8-sig") as stream:
                values = [d["stringData"]["apiKey"] for d in yaml.safe_load_all(stream)
                          if isinstance(d, dict) and isinstance(d.get("stringData"), dict)
                          and "apiKey" in d["stringData"]]
        except (OSError, UnicodeError, yaml.YAMLError):
            # PyYAML diagnostics may include an entire line from the Secret.
            raise SystemExit("Cannot read the supplied Secret file") from None
        if len(values) != 1 or not isinstance(values[0], str):
            raise SystemExit("Expected exactly one stringData.apiKey")
        key = values[0].strip()
    else:
        key = os.environ.get("OPENAI_API_KEY", "").strip()
    return key if key != "REPLACE_ME" else ""


class Runner:
    def __init__(self, cfg, ledger, images, client):
        self.cfg, self.ledger, self.images, self.client = cfg, ledger, images, client
        self.pause = threading.Event()
        self.errors = 0
        self.cooldown = {}

    def call(self, key, kind, body):
        if key in self.ledger.done:
            return self.ledger.done[key]
        model = body["model"]
        rate = self.cfg["ratesPerMillion"][model]
        ceiling = reserve(rate, body)
        for attempt in range(5):
            if self.pause.wait(max(0, self.cooldown.get(model, 0) - time.monotonic())):
                return
            row = self.ledger.start(key, kind, model, ceiling, self.pause)
            if row is None:
                if not self.pause.is_set():
                    self.pause.set()
                    print("Paused for budget", flush=True)
                return
            started = time.monotonic()
            usd, result, usage, snapshot = ceiling, None, None, None
            status = "unknown"
            retry = False
            try:
                reply = self.client.chat.completions.create(**body)
                snapshot = reply.model
                usage = reply.usage.model_dump(exclude_none=True)
                usd = charge(rate, usage)
                status, result = parse(reply, kind)
            except openai.APIStatusError as exc:
                status = f"http_{exc.status_code}"
                if exc.status_code < 500:
                    usd = 0
                if exc.status_code == 429 and exc.code in ("insufficient_quota", "credit_balance_exhausted"):
                    self.pause.set()
                elif exc.status_code == 429:
                    retry = True
                    delay = exc.response.headers.get("retry-after", "")
                    self.cooldown[model] = time.monotonic() + (int(delay) if delay.isdigit() else 2 ** (attempt + 1))
            except Exception as exc:
                status = type(exc).__name__
            finally:
                if status in ("http_401", "http_403") or usd > ceiling:
                    self.pause.set()
                self.ledger.finish(row, key, ceiling, usd, status, result, usage, snapshot, time.monotonic() - started)
            if retry and attempt < 4:
                continue
            if not usage or usd > ceiling:
                self.errors += 1
                print("Request issue:", kind, model, status, flush=True)
                if self.errors >= 5:
                    self.pause.set()
                return
            return status, result, usd

    def pair(self, cell):
        if self.pause.is_set():
            return
        case, model, prompt, limit, *sampling = cell
        ck, gk = keys(self.cfg, *cell)
        url = self.images[case["id"]]
        caption = self.call(ck, "caption", caption_request(self.cfg, model, prompt, limit, url, *sampling))
        if caption and caption[0] == "ok":
            self.call(gk, "grade", review_request(self.cfg, case["context"], caption[1], url))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["plan", "fetch", "run", "report"])
    parser.add_argument("--budget", type=float, help="cumulative USD per ledger, including past runs")
    parser.add_argument("--secrets", type=Path, help="optional YAML file instead of OPENAI_API_KEY")
    parser.add_argument("--workers", type=int, default=12)
    parser.add_argument("--limit", type=int, help="first N matrix cells, including completed cells")
    parser.add_argument("--experiment", default="main")
    parser.add_argument("--temperature-study", action="store_true", help="Use the frozen temperature shortlist")
    args = parser.parse_args()
    cfg, cases = load("matrix.json"), load("cases.json")
    study = load("temperature.json") if args.temperature_study else None
    cells = list(matrix(cfg, cases, study))
    print(f"{len(cases)} images, {len(cells)} captions, up to {len(cells)} grades", flush=True)
    if args.action == "plan":
        WORK.mkdir(exist_ok=True)
        plan = "temperature-plan.csv" if study else "plan.csv"
        with (WORK / plan).open("w", newline="", encoding="utf-8") as out:
            writer = csv.writer(out)
            sampling = ["reasoning_effort", "temperature"] if study else []
            writer.writerow(["case", "model", "prompt", "maxCompletionTokens", *sampling, "judge"])
            writer.writerows((case["id"], *options, cfg["judge"]) for case, *options in cells)
        return
    if not args.experiment.replace("-", "").isalnum():
        parser.error("Use a simple experiment name")
    directory = WORK / args.experiment
    directory.mkdir(exist_ok=True, parents=True)
    if args.action in ("fetch", "run"):
        with ThreadPoolExecutor(5) as pool:
            images = dict(zip([case["id"] for case in cases], pool.map(image, cases)))
        print("Verified image checksums and dimensions", flush=True)
        if args.action == "fetch":
            return
    if args.action == "run":
        if not args.budget or not 0 < args.budget < float("inf") or args.workers < 1:
            parser.error("Set --budget to a positive USD amount and --workers to a positive count")
        if args.limit is not None and args.limit < 1:
            parser.error("Use a positive --limit")
        key = credentials(args.secrets)
        if not key:
            parser.error("Set OPENAI_API_KEY or pass --secrets")
        # Use an OS file lock so a second process cannot spend the same budget.
        with (directory / "run.lock").open("a+b") as lock:
            if os.name == "nt":
                import msvcrt
                lock.seek(0)
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            ledger = Ledger(directory / "calls.sqlite", args.budget)
            config_path = directory / ("last-temperature.json" if study else "last-config.json")
            config_path.write_text(json.dumps(cfg | (study or {}), indent=2), encoding="utf-8")
            with openai.OpenAI(api_key=key, base_url="https://api.openai.com/v1", max_retries=0,
                               timeout=120) as client, ThreadPoolExecutor(args.workers) as pool:
                runner = Runner(cfg, ledger, images, client)
                try:
                    for index, _ in enumerate(pool.map(runner.pair, cells[:args.limit]), 1):
                        if runner.pause.is_set():
                            break
                        if index % 42 == 0:
                            print(f"{index} cells visited, {len(ledger.done)} calls saved, "
                                  f"USD {ledger.spent:.3f} including reservations", flush=True)
                except KeyboardInterrupt:
                    runner.pause.set()
            print(f"Saved {len(ledger.done)} results. Budget used including uncertain calls: USD {ledger.spent:.4f}")
            if runner.pause.is_set() or runner.errors:
                raise SystemExit(2)
    else:
        from report import report
        report(directory, cfg, cells, keys)


if __name__ == "__main__":
    main()
