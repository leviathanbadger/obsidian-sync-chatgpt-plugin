"""Run offline with python -m unittest -v from this folder."""
from copy import deepcopy
import csv
import json
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import openai
import run

from report import evaluate, frontier, paired_interval, report
from run import Ledger, Runner, caption_request, charge, credentials, keys, load, matrix, parse, reserve, review_request


def response(text, finish="stop"):
    choice = SimpleNamespace(finish_reason=finish, message=SimpleNamespace(refusal=None, content=text))
    usage = Mock()
    usage.model_dump.return_value = {"completion_tokens": 12, "prompt_tokens": 400}
    return SimpleNamespace(choices=[choice], model="fixture-snapshot", usage=usage)


class BenchmarkTests(unittest.TestCase):
    def setUp(self):
        self.cfg = load("matrix.json")
        self.cases = load("cases.json")
        self.cell = next(matrix(self.cfg, self.cases))

    def test_image_source_policy_also_applies_to_redirects_without_network(self):
        for case in self.cases:
            self.assertEqual(run.image_url(case["url"]), case["url"])
        for value in ("http://example.org/photo", "https://", "https://user@example.org/photo"):
            with self.assertRaises(ValueError):
                run.image_url(value)
            with self.assertRaises(ValueError):
                run.ImageRedirect().redirect_request(None, None, 302, "", {}, value)

    def test_cached_images_use_the_download_limit(self):
        with TemporaryDirectory() as directory, patch.object(run, "WORK", Path(directory)), \
                patch.object(run, "MAX_IMAGE_BYTES", 4):
            data = b"photo"
            sha = run.digest(data)
            (run.WORK / "images").mkdir()
            (run.WORK / "images" / sha).write_bytes(data)
            with self.assertRaisesRegex(ValueError, "too large"):
                run.image({"id": "fixture", "sha256": sha})

    def test_grades_require_the_complete_declared_schema(self):
        scores = dict.fromkeys(run.DIMENSIONS, 3)
        for fields in ({}, {"reason": 3}, {"reason": "sample", "extra": True}):
            self.assertEqual(parse(response(json.dumps(scores | fields)), "grade"), ("invalid", None))

    def test_full_cross_product(self):
        cells = list(matrix(self.cfg, self.cases))
        count = len(self.cfg["models"]) * len(self.cfg["prompts"]) * len(self.cfg["maxCompletionTokens"])
        self.assertEqual(len(cells), count * len(self.cases))
        self.assertEqual(len({keys(self.cfg, *c)[0] for c in cells}), len(cells))
        self.assertEqual(len({(m, p, t) for _, m, p, t in cells[:count]}), count)
        self.assertGreaterEqual(len({c["style"] for c in self.cases}), 5)
        self.assertGreaterEqual(sum(c["style"] == "houdini" for c in self.cases), 10)
        self.assertTrue(all(c["url"].startswith("https://") and c["context"] for c in self.cases))

    def test_caption_and_judge_are_blind(self):
        case, model, prompt, limit = self.cell
        body = caption_request(self.cfg, model, prompt, limit, "data:image/png;base64,AA==")
        self.assertFalse(body["store"])
        self.assertEqual(body["messages"][0]["content"][0]["text"], self.cfg["prompts"][prompt])
        self.assertNotIn(case["context"], json.dumps(body))
        self.assertNotIn(case["url"], json.dumps(body))
        grade = review_request(self.cfg, "hidden reference", "sample candidate", "image")
        self.assertIn("hidden reference", json.dumps(grade))
        self.assertIn("sample candidate", json.dumps(grade))
        self.assertNotIn(model, json.dumps(grade))
        self.assertNotIn(self.cfg["prompts"][prompt], json.dumps(grade))

    def test_checkpoint_invalidation(self):
        cfg = deepcopy(self.cfg)
        ck, gk = keys(cfg, *self.cell)
        cfg["rubric"] += "!"
        self.assertEqual(ck, keys(cfg, *self.cell)[0])
        self.assertNotEqual(gk, keys(cfg, *self.cell)[1])
        cfg["prompts"][self.cell[2]] += "!"
        self.assertNotEqual(ck, keys(cfg, *self.cell)[0])
        self.assertNotEqual(gk, keys(cfg, *self.cell)[1])
        self.assertNotEqual(ck, keys(self.cfg, *self.cell[:3], 123)[0])

    def test_secret_diagnostics_are_private(self):
        with TemporaryDirectory() as folder:
            secret = Path(folder) / "fixture.yaml"
            secret.write_text("stringData: {apiKey: REPLACE_ME}")
            self.assertFalse(credentials(secret))
            secret.write_text("stringData: {apiKey: 'fixture}\n")
            with self.assertRaises(SystemExit) as err:
                credentials(secret)
            self.assertNotIn("fixture", str(err.exception))
            self.assertTrue(err.exception.__suppress_context__)

    def test_cost_accounts_for_writes_and_reads_without_double_billing(self):
        usage = {"prompt_tokens": 1000, "completion_tokens": 250,
                 "completion_tokens_details": {"reasoning_tokens": 150},
                 "prompt_tokens_details": {"cached_tokens": 600, "cache_write_tokens": 300}}
        rate = {"input": 8, "cached": 0.4, "output": 40, "write": 10}
        self.assertAlmostEqual(charge(rate, usage), (100 * 8 + 600 * .4 + 300 * 10 + 250 * 40) / 1e6)

    def test_over_budget_and_uncertain_call_survive_restart(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "calls.sqlite"
            ledger = Ledger(path, 1)
            self.assertIsNone(ledger.start("key", "grade", "fixture", 2))
            ledger.start("key", "grade", "fixture", .75)
            ledger.db.close()
            ledger = Ledger(path, 1)
            self.assertAlmostEqual(ledger.spent, .75)
            self.assertIsNone(ledger.start("other", "caption", "fixture", .3))
            ledger.db.close()

    def test_budget_waiter_stops_before_reserving_after_pause(self):
        with TemporaryDirectory() as folder:
            ledger = Ledger(Path(folder) / "calls.sqlite", 1)
            row = ledger.start("first", "caption", "fixture", 1)
            paused, waiting = threading.Event(), threading.Event()
            wait = ledger.changed.wait

            def while_pending():
                waiting.set()
                wait(timeout=2)

            with patch.object(ledger.changed, "wait", while_pending), ThreadPoolExecutor(1) as pool:
                future = pool.submit(ledger.start, "second", "caption", "fixture", 1, paused)
                try:
                    self.assertTrue(waiting.wait(2))
                finally:
                    paused.set()
                    ledger.finish(row, "first", 1, 0, "http_401", None, None, None, 0)
                self.assertIsNone(future.result(timeout=2))
            self.assertEqual(ledger.spent, 0)
            self.assertEqual(ledger.pending, 0)
            ledger.db.close()

    def test_quota_exhaustion_pauses_immediately(self):
        class QuotaError(Exception):
            status_code = 429
            code = "insufficient_quota"

        ledger = Ledger(":memory:", 10)
        self.addCleanup(ledger.db.close)
        client = Mock()
        api = client.chat.completions.create
        api.side_effect = QuotaError()
        runner = Runner(self.cfg, ledger, {self.cell[0]["id"]: "image"}, client)
        with patch.object(openai, "APIStatusError", QuotaError):
            runner.pair(self.cell)
            runner.pair(self.cell)
        self.assertTrue(runner.pause.is_set())
        self.assertEqual(api.call_count, 1)
        self.assertEqual(ledger.spent, 0)

    def test_reservation_covers_the_highest_configured_input_rate(self):
        rate = {"input": 1, "cached": 3, "write": 2, "output": 4}
        cost = reserve(rate, {"messages": [], "max_completion_tokens": 10})
        self.assertEqual(cost, (9216 * 3 + 40) / 1e6)

    def test_resume_and_report(self):
        with TemporaryDirectory() as folder:
            directory = Path(folder)
            path = directory / "calls.sqlite"
            client = Mock()
            api = client.chat.completions.create
            api.side_effect = [response("=untrusted</script>"), response(json.dumps(
                {"alignment": 4, "grounding": 2, "retrieval": 2, "reason": "fixture"}))]
            for _ in range(2):
                ledger = Ledger(path, 5)
                Runner(self.cfg, ledger, {self.cell[0]["id"]: "image"}, client).pair(self.cell)
                ledger.db.close()
            self.assertEqual(api.call_count, 2)
            report(directory, self.cfg, [self.cell], keys)
            with (directory / "pairs.csv").open(encoding="utf-8") as csv_file:
                row, = list(csv.DictReader(csv_file))
            self.assertAlmostEqual(float(row["utility"]), 50 + self.cfg["weights"]["alignment"] * 50)
            self.assertEqual(row["caption"], "'=untrusted</script>")
            for path in ["measurements.csv", "explore.html"]:
                self.assertNotIn("=untrusted</script>", (directory / path).read_text(encoding="utf-8"))
            self.assertGreater(float(row["grade_usd"]), 0)

    def test_length_is_a_paid_zero_and_missing_grades_stay_unknown(self):
        self.assertEqual(parse(response("partial", "length"), "caption"), ("length", None))
        self.assertEqual(parse(response("garbage"), "grade"), ("invalid", None))
        item = {"snapshot": "fixture", "seconds": 1, "usd": .01, "status": "length",
                "usage": "{}", "response": "null"}
        self.assertEqual(evaluate(self.cfg, self.cell, item, None)["utility"], 0)
        self.assertIsNone(evaluate(self.cfg, self.cell, None, None)["utility"])
        item["status"] = "ok"
        self.assertIsNone(evaluate(self.cfg, self.cell, item, None)["utility"])

    def test_cost_frontier_and_paired_difference(self):
        configs = [({"utility": u, "cold_200": c}, []) for u, c in [(60, 2), (65, 1), (70, 3)]]
        self.assertEqual(list(frontier(configs)), configs[1:])
        a = [{"case": "a", "utility": 10}, {"case": "b", "utility": 20}]
        b = [{"case": "b", "utility": 21}, {"case": "a", "utility": 11}]
        self.assertEqual(paired_interval(a, b), (-1, -1, -1))
