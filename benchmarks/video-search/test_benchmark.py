"""No network or credentials. Full offline rehearsal including the Rust ranker."""
import contextlib
import csv
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import experiment as e
import modes
import report
import run


class Benchmark(unittest.TestCase):
    def setUp(self):
        self.cases, self.cfg = e.inputs()
        self.rows = list(e.tasks(self.cases, self.cfg))
        self.meta = {c["id"]: dict(title="fixture", url=c["url"], channel="Channel A",
                                   description="Publisher description", tags=[]) for c in self.cases}

    def test_frozen(self):
        self.assertEqual(len(self.cases), 15)
        self.assertEqual(sum(bool(c["practice"]) for c in self.cases), 5)
        self.assertEqual(sum(c["seconds"] for c in self.cases), 7629)
        self.assertEqual(len(self.rows), 735)
        self.assertEqual(len(set(r["key"] for r in self.rows)), 735)
        self.assertEqual(len(list(e.settings(self.cfg))), 48)
        self.assertEqual(set(self.cfg["models"]), {"gemini-3.8-flash", "gemini-4-hydrogen", "gemini-4-carbon"})
        self.assertEqual(self.cfg["processingModes"], ["AUTO", "AGENTIC"])
        self.assertEqual({r["key"] for r in self.rows if r["prompt"] == "reference"},
                         {e.identifier(c, *e.reference(self.cfg)) for c in self.cases})
        self.assertEqual(sorted(len(rows) for _, rows in run.groups(self.rows)), [2, 2, 2, 238, 238, 253])
        self.assertEqual(len({q for c in self.cases for q in c["queries"].values()}), 60)
        self.assertEqual({r["limit"] for r in self.rows if r["prompt"] != "reference"}, {2048, 8192})
        self.assertEqual(self.cfg["models"]["gemini-3.8-flash"]["output"], 7.5)
        urls = {c["id"]: c["url"] for c in self.cases}
        self.assertTrue(urls["raccoon"].endswith("Iu0XA53WQeM"))
        self.assertTrue(urls["solver"].endswith("OXBms4cpc6A"))
        for row in self.rows:
            video, prompt = row["request"]["contents"][0]["parts"]
            text = self.cfg["referencePrompt"] if row["prompt"] == "reference" else self.cfg["prompts"][row["prompt"]]
            self.assertEqual(prompt, {"text": text})
            self.assertEqual(video["fileData"], {"fileUri": urls[row["case"]], "mimeType": "video/mp4"})
            self.assertEqual(video["mediaProcessing"], row["mode"])

    def test_plan(self):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            e.plan(self.cases, self.cfg)
        self.assertIn("720 candidates, 15 references, up to 720 grades", out.getvalue())
        self.assertIn("combined estimate 70.93 USD", out.getvalue())

    def test_judge_is_blind(self):
        case = next(c for c in self.cases if c["id"] == "raccoon")
        req = e.review(case, self.meta[case["id"]], "facts", "candidate", self.cfg["judge"])
        content = json.loads(req["messages"][1]["content"])
        self.assertEqual(content["publisher"]["channel"], "Channel A")
        self.assertEqual(content["publisher"]["description"], "Publisher description")
        self.assertTrue(all(q not in str(req) for q in case["queries"].values()))
        self.assertNotIn("gemini", str(req))
        self.assertNotIn("humor", self.cfg["weights"])
        self.assertIn("humor", req["response_format"]["json_schema"]["schema"]["required"])

    def test_case_penalty_requires_an_explicit_missing_cue(self):
        weights = self.cfg["weights"]
        criteria = {"humor": {"minimum": 1, "penalty": 10}}
        grade = dict.fromkeys(weights, 3)
        self.assertEqual(report.score({}, weights, criteria), (None, None, None))
        self.assertEqual(report.score(grade, weights, criteria), (75, None, None))
        self.assertEqual(report.score(dict(grade, humor=0), weights, {}), (75, 0, 75))
        self.assertEqual(report.score(dict(grade, humor=0), weights, criteria), (75, 10, 65))
        for humor in (1, 2, 3):
            self.assertEqual(report.score(dict(grade, humor=humor), weights, criteria), (75, 0, 75))
        low = dict.fromkeys(weights, 0)
        low.update(humor=0, conciseness=1)
        self.assertEqual(report.score(low, weights, criteria), (2.5, 2.5, 0))

    def test_scoring_rules_are_data_driven(self):
        report.scoring_rules(self.cases)  # Validate the currently selected policy.
        other = next(c["id"] for c in self.cases if c["id"] != "raccoon")
        rule = {"humor": {"minimum": 2, "penalty": 5}}
        with patch.object(report, "load", return_value={other: rule}):
            self.assertEqual(report.scoring_rules(self.cases), {other: rule})
        for invalid in ({"unknown": rule}, {other: {"cue": rule["humor"]}},
                        {other: {"humor": {"minimum": 4, "penalty": 5}}},
                        {other: {"humor": {"minimum": 1, "penalty": -10}}}):
            with patch.object(report, "load", return_value=invalid), self.assertRaises(ValueError):
                report.scoring_rules(self.cases)

    def test_no_implicit_payment(self):
        for step in ("batch", "retry"):
            with patch.object(sys, "argv", ["modes.py", step, "--budget", "1"]), \
                    patch.object(run, "call") as http, contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    modes.main()
                http.assert_not_called()
        for step in ("pilot", "main", "grade"):
            with patch.object(sys, "argv", ["run.py", step, "--budget", "999"]), \
                    patch.object(run, "call") as http, contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    run.main()
                http.assert_not_called()
        db = run.connect(":memory:", "frozen")
        self.addCleanup(db.close)
        self.assertTrue(run.reserve(db, "a", 3, 4))
        self.assertFalse(run.reserve(db, "a", 3, 4))
        with self.assertRaises(ValueError):
            run.reserve(db, "b", 2, 4)
        self.assertEqual(run.spent(db), 3)

    def test_mode_comparison_isolated_and_only_retries_failures(self):
        db = run.connect(":memory:", "comparison")
        self.addCleanup(db.close)
        original = e.fingerprint(self.rows)
        plain = modes.variants(self.rows)
        typed = modes.variants(self.rows, video_mime=True)
        self.assertEqual(original, e.fingerprint(self.rows))
        self.assertEqual([r["mode"] for r in modes.group(typed)[1]], ["STATIC"])
        self.assertEqual(len(modes.group(plain)[1]), 3)
        self.assertEqual([typed[0], typed[2]], [r for r in self.rows
                         if r["model"] == modes.MODEL and r["stage"] == "pilot"])
        with self.assertRaises(ValueError):
            modes.submit(db, typed, self.cfg, 1)
        self.assertEqual(len({r["key"] for r in plain + typed}), 6)
        for left, right in zip(plain, typed):
            self.assertEqual(right["request"]["contents"][0]["parts"][0]["fileData"]["mimeType"],
                             "video/mp4")
            self.assertNotIn("mimeType", left["request"]["contents"][0]["parts"][0]["fileData"])
        success = {"candidates": [{"finishReason": "STOP", "content": {"parts": [{"text": "test"}]}}],
                   "usageMetadata": {"promptTokenCount": 120, "totalTokenCount": 140}}
        results = [{"metadata": {"key": r["key"]},
                    **({"error": {"code": 3}} if r["mode"] == "AUTO" else {"response": success})}
                   for r in reversed(plain)]
        responses = [{"name": "batches/example"},
                     {"metadata": {"state": "BATCH_STATE_SUCCEEDED"},
                      "response": {"inlinedResponses": results}}, success]
        with patch.object(run, "key", return_value="dummy"), \
                patch.object(run, "call", side_effect=responses) as http, \
                contextlib.redirect_stdout(io.StringIO()):
            for _ in range(2):
                modes.submit(db, plain, self.cfg, 1)
                modes.collect(db, plain, self.cfg)
                modes.retry(db, plain, self.cfg, 1)
        self.assertEqual(http.call_count, 3)
        http.assert_called_with("gemini", modes.ENDPOINT + ":generateContent", "dummy",
                                plain[0]["request"], diagnostic=True)
        saved = run.answers(db)
        self.assertEqual(saved[plain[0]["key"]]["error_code"], 3)
        self.assertNotIn(typed[0]["key"], saved)
        self.assertAlmostEqual(saved["standard-" + plain[0]["key"]]["usd"],
                               2 * saved[plain[1]["key"]]["usd"])

    def test_mode_diagnostics_do_not_expose_provider_body(self):
        with patch.object(run.http.client, "HTTPSConnection") as connection:
            response = connection.return_value.getresponse.return_value
            response.status = 400
            response.read.return_value = b'{"message":"media_processing requires a video MIME type, private"}'
            result = run.call("gemini", "/example", "dummy", {}, diagnostic=True)
            self.assertEqual(result, {"error": {"code": 400, "topics": ["media_processing", "mime"]}})
            with self.assertRaisesRegex(RuntimeError, "^gemini HTTP 400$"):
                run.call("gemini", "/example", "dummy", {})

    def test_mode_rankings_only_change_target_and_skip_failures(self):
        target = next(i for i, c in enumerate(self.cases) if c["id"] == "raccoon")
        def rank(corpora, queries):
            before, after = corpora
            self.assertEqual([i for i in range(len(before)) if before[i] != after[i]], [target])
            self.assertEqual(after[target], before[target] + "\nexample")
            self.assertEqual(queries, [self.cases[target]["queries"][k] for k in e.KINDS])
            return [[[] for _ in queries], [[f"n{target:04}.md"] for _ in queries]]
        with patch.object(modes, "rank", side_effect=rank), \
                contextlib.redirect_stdout(io.StringIO()) as output:
            modes.compare(self.cases, self.meta, {"bad": {"status": "ERROR"},
                          "good": {"status": "STOP", "text": "example"}})
        self.assertIn("good 1 1 1 1", output.getvalue())
        self.assertNotIn("bad", output.getvalue())

    def test_partial_or_malformed_outputs(self):
        row = self.rows[0]
        entry = {"metadata": {"key": row["key"]}, "response": {
            "candidates": [{"content": {"parts": [{"text": "ignored", "thought": True}, {"text": "partial"}]},
                            "finishReason": "MAX_TOKENS"}],
            "usageMetadata": {"promptTokenCount": 200, "thoughtsTokenCount": 99,
                              "candidatesTokenCount": 3, "totalTokenCount": 302}}}
        def decode(entries):
            return run.decode_batch({"response": {"inlinedResponses": entries}}, [row], self.cfg)
        result = decode([entry])[row["key"]]
        self.assertNotIn("ignored", result["text"])
        self.assertFalse(report.accepted(result))
        self.assertFalse(report.accepted({"status": "STOP", "text": "é"*8193}))
        self.assertAlmostEqual(result["usd"], (200*1.5 + 102*7.5)/2e6)
        for items in ([], [entry, entry], [{"metadata": {"key": "unknown"}}]):
            with self.assertRaises(ValueError):
                decode(items)

    def test_progress_without_result_or_complete_counts(self):
        db = run.connect(":memory:", "progress")
        self.addCleanup(db.close)
        name, group = next(run.groups(self.rows))
        with db:
            db.execute("INSERT INTO jobs VALUES (?, 'batches/test', 1)", (name,))
        meta = {"state": "BATCH_STATE_RUNNING",
                "batchStats": {"successfulRequestCount": "0", "pendingRequestCount": "1"}}
        with patch.object(run, "key", return_value="dummy"), \
                patch.object(run, "call", return_value={"metadata": meta}) as http, \
                contextlib.redirect_stdout(io.StringIO()) as output:
            run.collect(db, self.rows, self.cfg)
        http.assert_called_once_with("gemini", "/v1beta/batches/test", "dummy")
        self.assertIn(f"{name} BATCH_STATE_RUNNING total={len(group)} successful=0 pending=1",
                      output.getvalue())
        self.assertNotIn("failed=", output.getvalue())
        self.assertEqual(run.spent(db), 1)
        self.assertEqual(run.answers(db), {})

    def test_rehearsal(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.rehearse()

    def rehearse(self):
        # Reverse response order. Identical pilot retries and reruns must not rebill.
        jobs, grades = {}, []
        def simulated(service, path, token, payload=None):
            if service == "openai":
                grades.append(payload)
                grade = dict.fromkeys(e.WEIGHTS, 3)
                grade.update(humor=0, cue="", reason="synthetic")
                return {"choices": [{"message": {"content": json.dumps(grade)}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 500, "completion_tokens": 100}}
            self.assertEqual(service, "gemini")
            if payload:
                name = "batches/fake-" + str(len(jobs))
                jobs[name] = payload["batch"]["input_config"]["requests"]["requests"]
                return {"name": name}
            entries = []
            for r in reversed(jobs[path.removeprefix("/v1beta/")]):
                output = {"candidates": [{"finishReason": "STOP", "content": {
                    "parts": [{"text": "Synthetic example of a raccoon getaway"}]}}],
                          "usageMetadata": {"promptTokenCount": 10, "totalTokenCount": 42}}
                entries.append({"metadata": r["metadata"], "response": output})
            state = "BATCH_STATE_SUCCEEDED" if len(entries) > 1 else "JOB_STATE_SUCCEEDED"
            return {"metadata": {"state": state},
                    "response": {"inlinedResponses": {"inlinedResponses": entries}}}
        db = run.connect(":memory:", "test")
        self.addCleanup(db.close)
        with patch.object(run, "key", return_value="dummy"), patch.object(run, "call", simulated):
            with self.assertRaises(ValueError):
                run.submit(db, "main", self.rows, self.cfg, 100)
            for stage in ["pilot", "main"]:
                for _ in range(2):
                    run.submit(db, stage, self.rows, self.cfg, 100)
                    run.collect(db, self.rows, self.cfg)
            for _ in range(2):
                run.grade(db, self.cases, self.meta, self.rows, self.cfg, 100)
        self.assertEqual(len(grades), 720)
        self.assertEqual(sum(map(len, jobs.values())), 735)
        self.assertEqual(len(jobs), 6)
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            rules = {"raccoon": {"humor": {"minimum": 1, "penalty": 10}}}
            with patch.object(report, "load", return_value=rules):
                report.report(self.cases, self.cfg, self.meta, run.answers(db), folder)
            self.assertEqual(len(e.load(folder / "raccoon.json")), 48)
            self.assertEqual(e.load(folder / "scoring.json"), rules)
            with (folder / "measurements.csv").open() as stream:
                for row in csv.DictReader(stream):
                    self.assertEqual(float(row["penalty"]), 10 if row["case"] == "raccoon" else 0)
            with (folder / "summary.csv").open() as stream:
                scores = list(csv.DictReader(stream))
            self.assertEqual(len(scores), 48)
            self.assertEqual({r["mode"] for r in scores}, {"AUTO", "AGENTIC"})
            self.assertEqual({r["graded"] for r in scores}, {"15"})
            for row in scores:
                self.assertEqual(float(row["base_adjusted"]), 75)
                self.assertAlmostEqual(float(row["adjusted"]), 75 - 10 / 15)
            self.assertEqual(len((folder / "retrieval.csv").read_text().splitlines()), 50*60+1)


if __name__ == "__main__":
    unittest.main()
