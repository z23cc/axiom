import json
import os
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

import spec_eval as bench

TASKS = json.loads((bench.ROOT / "controls.json").read_bytes())


class SpecificationTests(unittest.TestCase):
    def test_truth_tables_match_independent_math(self):
        for x in range(4):
            for y in range(4):
                expected = {
                    "arbiter": (0 if x == 0 else 3) if x == y else (1 if x > y else 2),
                    "blend": round((2 * x + y) / 3),
                    "grants": x & ~y,
                    "hysteresis": [x, min(x + 1, 3), max(x - 1, 0), 0][y],
                }
                self.assertEqual(
                    {k: t["table"][x][y] for k, t in TASKS.items()}, expected
                )

    def test_prompts_exclude_grading_material(self):
        data = bench.export()
        self.assertEqual(data["prompts"].keys(), TASKS.keys())
        for name, text in data["prompts"].items():
            self.assertIn(bench.DOMAIN, text)
            self.assertIn("/* SPEC */", text)
            task = TASKS[name]
            for code in [
                *bench.controls(task).values(),
                task["reference"],
                *task["mutants"].values(),
            ]:
                self.assertNotIn(code, text)

    def test_no_unreviewed_or_malformed_fragments(self):
        for source in (
            "",
            "true } { false",
            "x == y //",
            "r == helper(x)",
            "true, false",
            "r == 1;",
        ):
            with self.subTest(source=source):
                self.assertFalse(bench.expression(source))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            json.loads('{"arbiter":1,"arbiter":2}', object_pairs_hook=bench.unique)

    def test_unknowns_and_safety_faults_cannot_earn_credit(self):
        items = []
        for key, status, fault in [
            ("no_obligations", "PROVEN", None),
            ("timeout", "FALLBACK_SIM", None),
            ("fault", "PROOF_FAILED", "overflow"),
        ]:
            items.append(
                {
                    "symbol": f"sample.{key}#1",
                    "tier": "SMT_T1",
                    "status": status,
                    "obligations_checked": 0,
                    "obligations_proven": 0,
                    "counterexample": {"fault": fault},
                }
            )
        doc = {
            "status": "PROOF_FAILED",
            "typed_holes": [],
            "tier1_verifications": items,
        }
        run = subprocess.CompletedProcess([], 2, json.dumps(doc))
        names = ["no_obligations", "timeout", "fault", "missing"]
        self.assertEqual(bench.proofs(run, names), dict.fromkeys(names, "unknown"))
        with patch.object(bench, "invoke", return_value=None):
            row = bench.grade(None, TASKS["grants"], "true")
        self.assertFalse(row["passed"])
        summary = bench.summarize({"grants": row})
        self.assertEqual(summary["proofs_unknown"], 4)
        self.assertEqual(summary["known_inputs"], 0)


@unittest.skipUnless(
    os.getenv("AXIOM_BIN"), "set AXIOM_BIN to exercise the actual interpreter and SMT"
)
class EngineTests(unittest.TestCase):
    def setUp(self):
        self.binary = Path(os.environ["AXIOM_BIN"]).resolve()

    def test_each_mutant_is_observably_wrong(self):
        for name, task in TASKS.items():
            expected = sum(
                value << (2 * (4 * x + y))
                for x, row in enumerate(task["table"])
                for y, value in enumerate(row)
            )
            for variant, body in {
                "reference": task["reference"],
                **task["mutants"],
            }.items():
                source = (
                    "pure module sample\nfn solve(x: u64, y: u64) -> u64 { "
                    + body
                    + " }\n"
                    + """
fn main() -> u64 {
    let mut encoded: u64 = 0;
    for i in 0..16 {
        let v = solve(i / 4, i % 4);
        if v > 3 { return U64.MAX; }
        encoded = encoded | (v << (2*i));
    }
    encoded
}
"""
                )
                with self.subTest(task=name, variant=variant):
                    run = bench.invoke(self.binary, source, "run", "sample.ax")
                    self.assertEqual(run.returncode, 0, run.stderr)
                    value = int(run.stdout.split()[-1])
                    self.assertLess(value, 2**32)
                    self.assertEqual(value == expected, variant == "reference")

    def test_four_contract_families(self):
        groups = bench.evaluate(self.binary)["groups"]
        for name, passed, reference, rejected, admits, unique, exact in [
            ("correct", 4, 4, 8, 64, 64, 64),
            ("too_strong", 0, 0, 8, 48, 48, 48),
            ("too_weak", 0, 4, 4, 64, 50, 50),
            ("wrong_unique", 0, 0, 4, 50, 64, 50),
        ]:
            with self.subTest(group=name):
                summary = groups[name]["summary"]
                self.assertEqual(summary["passed"], passed)
                self.assertEqual(summary["reference_proven"], reference)
                self.assertEqual(summary["mutants_rejected"], rejected)
                self.assertEqual(summary["proofs_unknown"], 0)
                self.assertEqual(summary["known_inputs"], 64)
                self.assertEqual(summary["inputs"]["admits_expected"], admits)
                self.assertEqual(summary["inputs"]["unique"], unique)
                self.assertEqual(summary["inputs"]["exact"], exact)

    def test_full_result_domain_matters_even_for_a_perfect_table(self):
        task = TASKS["grants"]
        row = bench.grade(self.binary, task, f"({task['correct']}) || r == 4")
        self.assertEqual(row["table"]["exact"], 16)
        self.assertEqual(row["proofs"]["bounded"], "rejected")
        self.assertFalse(row["passed"])
