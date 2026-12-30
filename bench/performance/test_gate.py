"""Synthetic trial pairs for the performance gate. No benchmark binaries required."""

import argparse
from contextlib import redirect_stderr
import io
import json
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

if __package__:
    from .gate import Gate, add_arguments, assess
else:
    from gate import Gate, add_arguments, assess


class GateTests(unittest.TestCase):
    def test_sample_minimums(self):
        for pairs, p50, p95 in (
            (20, "insufficient", "insufficient"),
            (21, "fail", "insufficient"),
            (100, "fail", "insufficient"),
            (101, "fail", "fail"),
        ):
            with self.subTest(pairs=pairs):
                result = assess([100] * pairs, [120] * pairs, "exec")
                self.assertEqual(result["pairs"], pairs)
                self.assertEqual(result["p50"]["status"], p50)
                self.assertEqual(result["p95"]["status"], p95)
                self.assertEqual(result["status"], p50)

    def test_p50_thresholds(self):
        for metric, warn, block in (
            ("exec", 3, 5),
            ("compile", 5, 10),
            ("warm_compile", 3, 8),
            ("rss", 5, 10),
        ):
            for delta, status in (
                (warn, "pass"), (warn + 1, "warn"), (block, "warn"), (block + 1, "fail")
            ):
                with self.subTest(metric=metric, delta=delta):
                    result = assess([100] * 21, [100 + delta] * 21, metric)
                    self.assertAlmostEqual(result["p50"]["delta_pct"], delta)
                    self.assertEqual(result["p50"]["status"], status)
                    self.assertEqual(result["status"], status)

    def test_p95_only_regression(self):
        for metric in ("exec", "compile", "warm_compile", "rss"):
            for delta, status in ((8, "pass"), (9, "warn"), (15, "warn"), (16, "fail")):
                with self.subTest(metric=metric, delta=delta):
                    candidate = [100] * 81 + [100 + delta] * 20
                    result = assess([100] * 101, candidate, metric)
                    self.assertEqual(result["p50"]["status"], "pass")
                    self.assertAlmostEqual(result["p95"]["delta_pct"], delta)
                    self.assertEqual(result["p95"]["status"], status)
                    self.assertEqual(result["status"], status)

    def test_nearest_rank_p95_with_uncertain_tail(self):
        # Rank 97 of 102. A resample can easily miss enough tail trials to move P95.
        candidate = [100] * 96 + [120, 130, 140, 150, 160, 170]
        result = assess([100] * 102, candidate, "exec")
        self.assertAlmostEqual(result["p95"]["delta_pct"], 20)
        self.assertAlmostEqual(result["p95"]["lo_pct"], 0)
        self.assertEqual(result["p95"]["status"], "warn")
        self.assertEqual(result["status"], "warn")

    def test_ratio_of_medians_for_even_sample(self):
        baseline = [90] * 11 + [110] * 11
        candidate = [90] * 11 + [122] * 11
        result = assess(baseline, candidate, "exec")
        self.assertAlmostEqual(result["p50"]["delta_pct"], 6)
        self.assertEqual(result["status"], "warn")

    def test_jitter_is_repeatable_and_does_not_block(self):
        baseline = [100] * 25
        candidate = list(range(94, 119))
        result = assess(baseline, candidate, "exec")
        self.assertEqual(result, assess(baseline, candidate, "exec"))
        self.assertAlmostEqual(result["p50"]["delta_pct"], 6)
        self.assertLess(result["p50"]["lo_pct"], 5)
        self.assertGreater(result["p50"]["hi_pct"], 6)
        self.assertEqual(result["p50"]["status"], "warn")
        self.assertEqual(result["status"], "warn")

    def test_bootstrap_preserves_trial_pairs(self):
        baseline = list(range(1, 102))
        candidate = [1.25 * value for value in baseline]
        result = assess(baseline, candidate, "exec")
        for percentile in ("p50", "p95"):
            for field in ("delta_pct", "lo_pct", "hi_pct"):
                self.assertAlmostEqual(result[percentile][field], 25)

        # Sorting each series before pairing would erase this uncertainty.
        reversed_trials = assess(baseline, baseline[::-1], "exec")
        self.assertAlmostEqual(reversed_trials["p50"]["delta_pct"], 0)
        self.assertLess(reversed_trials["p50"]["lo_pct"], 0)
        self.assertGreater(reversed_trials["p50"]["hi_pct"], 0)
        self.assertEqual(reversed_trials["status"], "pass")

    def test_unchanged_and_improved_controls(self):
        for value in (100, 85, 0):
            with self.subTest(value=value):
                result = assess([100] * 101, [value] * 101, "exec")
                for percentile in ("p50", "p95"):
                    self.assertAlmostEqual(result[percentile]["delta_pct"], value - 100)
                    self.assertEqual(result[percentile]["status"], "pass")
                self.assertEqual(result["status"], "pass")

    def test_invalid_inputs(self):
        valid = [100] * 21
        with self.assertRaises(ValueError):
            assess(valid, valid, "unknown")
        with self.assertRaises(ValueError):
            assess([], [], "exec")
        with self.assertRaises(ValueError):
            assess(valid, valid[:-1], "exec")
        with self.assertRaises(ValueError):
            assess(valid[:-1] + [0], valid, "exec")
        for value in (-1, math.inf, -math.inf, math.nan):
            with self.subTest(value=value):
                invalid = valid[:-1] + [value]
                with self.assertRaises(ValueError):
                    assess(invalid, valid, "exec")
                with self.assertRaises(ValueError):
                    assess(valid, invalid, "exec")


class GateModeTests(unittest.TestCase):
    def make_gate(self, *args, runs=21):
        parser = argparse.ArgumentParser()
        parser.add_argument("--runs", type=int)
        add_arguments(parser)
        return Gate(parser, parser.parse_args(["--runs", str(runs), *args]))

    def test_exit_status(self):
        for mode, value, code in (
            ("advisory", 120, 0),
            ("enforce", 120, 1),
            ("enforce", 104, 0),
            ("enforce", 100, 0),
        ):
            with self.subTest(mode=mode, value=value), redirect_stderr(io.StringIO()):
                gate = self.make_gate("--gate", mode)
                gate.record("chain", "warm", "exec_ms", "exec", [100] * 21, [value] * 21)
                self.assertEqual(int(gate.failed()), code)

    def test_enforcement_rejects_too_few_pairs(self):
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
            self.make_gate("--gate", "enforce", runs=20)
        self.assertEqual(error.exception.code, 2)

    def test_report_defaults_to_advisory_and_preserves_trial_order(self):
        baseline = [12, 8, 11]
        candidate = [10, 20, 13]
        with TemporaryDirectory() as folder, redirect_stderr(io.StringIO()):
            path = Path(folder) / "gate.json"
            gate = self.make_gate("--report", str(path), runs=3)
            gate.record("chain", "cold", "compile_ms", "compile", baseline, candidate)
            self.assertFalse(gate.failed())
            report = json.loads(path.read_text())
        self.assertEqual(report["mode"], "advisory")
        self.assertEqual(report["failures"], 0)
        row, = report["results"]
        self.assertEqual(row["status"], "insufficient")
        self.assertEqual(row["samples"], [[12, 10], [8, 20], [11, 13]])


if __name__ == "__main__":
    unittest.main()
