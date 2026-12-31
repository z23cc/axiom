import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare
import driver


def manifest(**changes):
    spec = driver.TASKS.read_bytes()
    return {
        "language": "axiom", "condition": "contracts", "trial": "seed-1",
        "model": "synthetic-test-only", "context": "protocol-v1",
        "tasks_sha256": hashlib.sha256(spec).hexdigest(),
        "hidden_suite_sha256": "a" * 64, "max_attempts": 2, "max_tokens": 100,
        "tasks": {name: [{}] for name in json.loads(spec)}, **changes,
    }


class ComparisonTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def write(self, name, data):
        path = self.root / name
        path.write_text(json.dumps(data))
        return path

    def test_hidden_and_proof_are_independent_and_last_submission_counts(self):
        passed = dict(functional=True, proof=False, hidden_tests=True, tokens=10, elapsed_ms=2)
        failed = dict(functional=True, proof=True, hidden_tests=False, tokens=20, elapsed_ms=5)
        histories = [[passed, failed], [failed, passed], [failed], [dict(tokens=0, elapsed_ms=0)]]
        result = compare.summarize(histories)
        self.assertEqual(result["task_runs"], 4)
        self.assertEqual(result["first"]["functional"]["passed"], 3)
        self.assertEqual(result["final"]["hidden_tests"],
                         dict(known=3, unknown=1, passed=1, rate=1 / 3))
        self.assertEqual(result["final"]["proof"]["passed"], 2)
        self.assertEqual(result["final"]["proof_given_hidden_failure"],
                         dict(known=2, unknown=0, passed=2, rate=1))
        self.assertEqual(result["repair_rounds"], dict(total=2, mean=0.5))
        self.assertEqual(result["tokens"], dict(total=80, per_correct=80, missing_attempts=0))
        self.assertEqual(result["elapsed_ms"], dict(total=19, per_correct=19, missing_attempts=0))

    def test_missing_measurements_and_zero_correct(self):
        summary = compare.summarize([[{"proof": True, "tokens": 0}, {"elapsed_ms": 5}]])
        self.assertIsNone(summary["first"]["hidden_tests"]["rate"])
        self.assertEqual(summary["tokens"], dict(total=None, missing_attempts=1, per_correct=None))
        self.assertIsNone(summary["elapsed_ms"]["total"])
        self.assertIsNone(compare.summarize([[{"tokens": 3}]])["tokens"]["per_correct"])

    def test_paired_groups_are_order_independent_and_never_invoke_cli(self):
        paths = []
        for condition in ("typecheck", "contracts"):
            for trial in ("a", "b"):
                data = manifest(condition=condition, trial=trial)
                data["tasks"]["reserve"] = [{"hidden_tests": False}, {"hidden_tests": True}]
                paths.append(self.write(condition + trial, data))
        with patch.object(driver, "invoke", side_effect=AssertionError):
            result = compare.compare(paths)
            self.assertEqual(result, compare.compare(reversed(paths)))
        self.assertEqual(len(result["groups"]), 2)
        group = result["groups"][0]
        self.assertEqual(group["condition"], "contracts")
        self.assertEqual(group["task_runs"], 36)
        self.assertEqual(group["first"]["hidden_tests"]["passed"], 0)
        self.assertEqual(group["final"]["hidden_tests"]["passed"], 2)
        self.assertEqual(group["manifests_sha256"]["a"], hashlib.sha256(paths[2].read_bytes()).hexdigest())
        with self.assertRaisesRegex(ValueError, "duplicate trial"):
            compare.compare(paths + paths[:1])
        with self.assertRaisesRegex(ValueError, "same trial IDs"):
            compare.compare(paths[:-1])

    def test_mismatched_controls(self):
        first = self.write("first", manifest())
        for key, value in (("tasks_sha256", "0" * 64), ("hidden_suite_sha256", "b" * 64),
                           ("model", "other"), ("context", "other"),
                           ("max_attempts", 3), ("max_tokens", 50)):
            other = self.write("other", manifest(language="rust", **{key: value}))
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                compare.compare([first, other])

    def test_reject_bad_evidence(self):
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            compare.read_trial(b'{"tasks": {}, "tasks": {}}')
        for attempts in ([], [{}, {}, {}], [None], [{"body": "unreviewed"}],
                         [{"hidden_tests": 1}], [{"hidden_test": True}], [{"tokens": -1}],
                         [{"elapsed_ms": True}], [{"elapsed_ms": -2}], [{"tokens": 51}, {"tokens": 50}]):
            data = manifest()
            data["tasks"]["reserve"] = attempts
            with self.subTest(attempts=attempts), self.assertRaises(ValueError):
                compare.read_trial(json.dumps(data))
        for change in ({"model": None}, {"condition": " "}, {"max_tokens": True},
                       {"tasks": {}}, {"hidden_suite_sha256": "none"}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                compare.read_trial(json.dumps(manifest(**change)))
