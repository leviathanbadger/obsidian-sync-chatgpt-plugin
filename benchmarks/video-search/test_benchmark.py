"""No network or credentials. Full offline rehearsal including the Rust ranker."""
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import experiment as e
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
        self.assertEqual(len(set(r["key"] for r in self.rows)), 495)
        self.assertEqual(len({q for c in self.cases for q in c["queries"].values()}), 60)
        self.assertEqual({r["limit"] for r in self.rows if r["prompt"] != "reference"}, {2048, 8192})
        self.assertEqual(self.cfg["models"]["gemini-3.8-flash"]["output"], 7.5)
        urls = {c["id"]: c["url"] for c in self.cases}
        self.assertTrue(urls["raccoon"].endswith("Iu0XA53WQeM"))
        self.assertTrue(urls["solver"].endswith("OXBms4cpc6A"))
        for row in self.rows:
            if row["prompt"] == "reference":
                continue
            video, prompt = row["request"]["contents"][0]["parts"]
            self.assertEqual(prompt, {"text": self.cfg["prompts"][row["prompt"]]})
            self.assertEqual(video["fileData"], {"fileUri": urls[row["case"]]})
            if row["model"] == "gemini-3.1-flash-lite":
                self.assertNotIn("mediaProcessing", video)
            else:
                self.assertEqual(video["mediaProcessing"], "AUTO")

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

    def test_no_implicit_payment(self):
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
        self.assertAlmostEqual(result["usd"], (200*.5 + 102*1.5)/2e6)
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
                grade.update(humor=1, cue="fixture", reason="synthetic")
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
                run.submit(db, "main", self.rows, self.cfg, 50)
            for stage in ["pilot", "main"]:
                for _ in range(2):
                    run.submit(db, stage, self.rows, self.cfg, 50)
                    run.collect(db, self.rows, self.cfg)
            for _ in range(2):
                run.grade(db, self.cases, self.meta, self.rows, self.cfg, 50)
        self.assertEqual(len(grades), 480)
        self.assertEqual(sum(map(len, jobs.values())), 495)
        self.assertEqual(len(jobs), 8)
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            report.report(self.cases, self.cfg, self.meta, run.answers(db), folder)
            self.assertEqual(len(e.load(folder / "raccoon.json")), 32)
            self.assertEqual(len((folder / "summary.csv").read_text().splitlines()), 33)
            self.assertEqual(len((folder / "retrieval.csv").read_text().splitlines()), 34*60+1)


if __name__ == "__main__":
    unittest.main()
