"""Set AXIOM to the binary path to include the live session test."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

if __package__:
    from . import session_incremental as bench
else:
    import session_incremental as bench


class SessionTests(unittest.TestCase):
    def test_percentiles(self):
        self.assertEqual(bench.quantiles(reversed(range(1, 101))),
                         dict(p50=50.5, p95=95, p99=99))
        self.assertEqual(bench.quantiles([2, 1, 4]), dict(p50=2, p95=4, p99=4))

    def test_ok_without_proven_caller_is_not_a_match(self):
        report = dict(status="OK", tier1_verifications=[
            dict(symbol="fees.fee#1", status="PROVEN"),
            dict(symbol="fees.rate#2", status="UNCHECKED"),
            dict(symbol="fees.settle0#3", status="UNCHECKED"),
        ])
        run = subprocess.CompletedProcess([], 0, stdout=json.dumps(report))
        with tempfile.TemporaryDirectory() as root, patch.object(subprocess, "run", return_value=run):
            with self.assertRaisesRegex(RuntimeError, "unexpected full check"):
                bench.full_check("axiom", Path(root) / "main.ax", "", 1, False)

    def test_boolean_cannot_stand_in_for_one_hit(self):
        with self.assertRaises(RuntimeError):
            bench.expect({"cache_hits": True}, cache_hits=1)

    @unittest.skipUnless(os.environ.get("AXIOM"), "set AXIOM for live sessions")
    def test_real_session(self):
        out = subprocess.check_output(
            [sys.executable, "-B", bench.__file__, os.environ["AXIOM"],
             "--callers", "3", "--rounds", "2"], text=True, timeout=60)
        rows = [json.loads(line) for line in out.splitlines()]
        self.assertEqual([row["case"] for row in rows],
                         ["contracted_fee", "inline_rate", "invalid_rate"])
        for row, hits in zip(rows, [4, 1, None]):
            self.assertEqual(row["full_matches"], 2)
            self.assertEqual([s["cache_hits"] for s in row["samples"]], [hits, hits])
            self.assertEqual(row["cache_hits"], None if hits is None else 2 * hits)
            self.assertEqual(row["cache_hit_rate"], None if hits is None else hits / 5)
            ops = {"begin", "patch", "full_check"}
            if hits is not None:
                ops.update(["preview", "commit"])
            self.assertEqual(set(row["latency_ms"]), ops)
            for op in ops:
                self.assertEqual(row["latency_ms"][op],
                                 bench.quantiles(s["ms"][op] for s in row["samples"]))


if __name__ == "__main__":
    unittest.main()
