"""Regression tests for sampling parameters, matching and baseline reuse."""
import csv
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock

from comparisons import compare
from report import report
from run import Ledger, Runner, keys, load, matrix
from test_benchmark import response


class TemperatureTests(unittest.TestCase):
    def setUp(self):
        self.cfg = load("matrix.json")
        self.study = load("temperature.json")
        self.cases = load("cases.json")

    def test_checkpoint_keys_are_distinct_and_defaults_match_original(self):
        cells = list(matrix(self.cfg, self.cases, self.study))
        n = len(self.study["shortlist"]) * len(self.cases)
        self.assertEqual(len(cells), n * (2 + len(self.study["temperatures"])))
        checkpoints = [keys(self.cfg, *c) for c in cells]
        for keys_for_stage in zip(*checkpoints):
            self.assertEqual(len(set(keys_for_stage)), len(cells))
        for cell, pair in zip(cells, checkpoints):
            if cell[-2] is None:
                self.assertEqual(pair, keys(self.cfg, *cell[:4]))

    def test_invalid_studies_cannot_schedule_paid_calls(self):
        for study in ({"temperatures": [0.5, 0.5]}, {"temperatures": [3]},
                      {"shortlist": [["invalid", "default", 1024]]},
                      {"shortlist": self.study["shortlist"] * 2}):
            with self.assertRaises(ValueError):
                list(matrix(self.cfg, self.cases, self.study | study))

    def test_temperature_only_reaches_captioner_and_baseline_is_reused(self):
        study = {"shortlist": self.study["shortlist"][:1], "temperatures": [0.5, 0.8]}
        cells = list(matrix(self.cfg, self.cases[:1], study))
        with TemporaryDirectory() as tmp:
            directory = Path(tmp)
            ledger = Ledger(directory / "calls.sqlite", 10)
            client = Mock()
            api = client.chat.completions.create
            api.side_effect = [response("example"), response(json.dumps(
                {"alignment": 4, "grounding": 4, "retrieval": 3, "reason": "fixture"}))] * 4
            runner = Runner(self.cfg, ledger, {self.cases[0]["id"]: "image"}, client)
            runner.pair(cells[0][:4])
            for cell in cells:
                runner.pair(cell)
            ledger.db.close()
            self.assertEqual(api.call_count, 8)
            captions = [call.kwargs for call in api.call_args_list[::2]]
            self.assertEqual({(c.get("reasoning_effort"), c.get("temperature")) for c in captions},
                             {(None, None), ("none", None), ("none", 0.5), ("none", 0.8)})
            self.assertNotIn("temperature", captions[0])
            self.assertNotIn("reasoning_effort", captions[0])
            self.assertTrue(all(g.kwargs == api.call_args_list[1].kwargs for g in api.call_args_list[1::2]))
            report(directory, self.cfg, cells, keys)
            self.assertFalse((directory / "report.md").exists())
            for name in ("matrix", "paired"):
                with (directory / "temperature" / f"{name}.csv").open(encoding="utf-8") as stream:
                    self.assertEqual(len(list(csv.DictReader(stream))), 4)

    def test_pairing_matches_by_configuration_and_excludes_missing_grades(self):
        def row(case, prompt, utility):
            return dict(model="test", case=case, prompt=prompt, limit=1024, utility=utility,
                        cold_usd=0.01, caption_status="ok")
        first = [row("a", "one", 50), row("a", "two", 75), row("b", "one", 50), row("b", "two", 75)]
        second = [row("b", "two", None), row("a", "two", 65), row("a", "one", 60), row("b", "one", 60)]
        stats = compare(first, second)
        self.assertEqual((stats["pairs"], stats["images"]), (3, 2))
        self.assertEqual((stats["wins"], stats["losses"]), (2, 1))
        self.assertEqual(stats["delta"], 5)
        self.assertEqual(stats["mean_abs_change"], 10)
