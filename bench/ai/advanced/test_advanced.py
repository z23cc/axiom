import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import grade
import oracle
import prompts

FINGERPRINT = "0be5610e32297e82ee80776933fd2fd4a644658e3f0ebf5213dea48e24bba0d0"


class AdvancedTests(unittest.TestCase):
    def test_prompt_export_needs_no_grading_files(self):
        with tempfile.TemporaryDirectory() as directory:
            for name in ("prompts.py", "public.json"):
                (Path(directory) / name).write_bytes((grade.ROOT / name).read_bytes())
            raw = subprocess.check_output([sys.executable, "-B", "prompts.py"], cwd=directory)
        data = json.loads(raw)
        self.assertEqual(data["prompts_sha256"], FINGERPRINT)
        tasks, private = grade.suite()
        self.assertEqual(data["prompts"].keys(), tasks.keys())
        self.assertEqual(len(tasks), 7)
        self.assertEqual(sum(len(t["cases"]) for t in tasks.values()), 60)
        for name, text in data["prompts"].items():
            self.assertIn(tasks[name]["signature"], text)
            for key in ("ensures", "reference", "mutant"):
                self.assertNotIn(private[name][key], text)

    def test_load_rejects_wrong_protocol_missing_or_duplicate_tasks(self):
        public = prompts.export()
        capture = dict(context="one-shot", model="test", prompts_sha256=FINGERPRINT,
                       outputs={name: {"body": ""} for name in public["prompts"]})
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "capture.json"
            path.write_text(json.dumps(capture))
            self.assertEqual(grade.load(path, public)["outputs"], capture["outputs"])
            for raw in (json.dumps(dict(capture, prompts_sha256="0" * 64)),
                        json.dumps(dict(capture, outputs={})),
                        json.dumps(capture).replace('"lease":', '"lease": {}, "lease":')):
                path.write_text(raw)
                with self.assertRaises(ValueError):
                    grade.load(path, public)

    def test_oracle_boundaries(self):
        m = oracle.MAX
        self.assertEqual(oracle.answer("even_midpoint", [m, m - 1]), m - 1)
        self.assertEqual(oracle.answer("page_span", [m, m]), 1)
        self.assertEqual(oracle.answer("ring_distance", [10, 8, 3]), 5)
        self.assertEqual(oracle.answer("replay_window", [64, 6, 0]), 6)
        self.assertEqual(oracle.answer("lease", [3, 7, 7, 2, 1]), (2, 8))
        self.assertEqual(oracle.answer("refill", [1, 1, 5, m, 6]), (5, m))
        self.assertEqual(oracle.answer("settlement", [m, m, m, 1]), ("Err", 2))

    def test_unmeasured_evidence_is_not_a_pass(self):
        tasks = {"t": {"cases": [{"expected": 1}]}}
        with patch.object(grade.driver, "replay", return_value={"compile": True}):
            result = grade.score(None, tasks, {"outputs": {"t": {"body": ""}}})
        self.assertIsNone(result["strict"]["t"])
        self.assertEqual(result["hidden_cases"], {"known": 0, "unknown": 1, "passed": 0})

    @unittest.skipUnless(os.getenv("AXIOM_BIN"), "set AXIOM_BIN for actual proof and both engines")
    def test_reviewed_controls_on_real_engines(self):
        result = grade.grade(Path(os.environ["AXIOM_BIN"]).resolve(), [])
        reference, mutant = result["reports"]
        self.assertEqual(reference["hidden_cases"]["passed"], 60)
        self.assertEqual(mutant["hidden_cases"]["passed"], 44)
        for name in reference["tasks"]:
            with self.subTest(name=name):
                self.assertIs(reference["strict"][name], True)
                wrong = mutant["tasks"][name]
                self.assertIs(wrong["compile"], True)
                self.assertIs(wrong["engine_agreement"], True)
                self.assertEqual(wrong["hidden"]["unknown"], 0)
                self.assertIs(wrong["functional"], False)
                self.assertIsNot(wrong.get("proof"), True)
                self.assertIs(mutant["strict"][name], False)
