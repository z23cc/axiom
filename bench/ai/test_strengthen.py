import os
import unittest
from pathlib import Path
from unittest.mock import patch

import strengthen


FEE = dict(params={"amount": "u64", "rate": "u64"}, returns="u64",
           requires="amount <= 1000000000000, rate <= 10000",
           ensures="r <= amount", body="(amount * rate) / 10000")
EXAMPLE = {"inputs": {"rate": 100, "amount": 10000}, "expected": 100}


class ConstraintTests(unittest.TestCase):
    def test_only_literal_examples_can_define_clauses(self):
        clauses, probes = strengthen.constraints(FEE["params"], "u64", [EXAMPLE, EXAMPLE])
        self.assertEqual(clauses, ["(amount != 10000) || (rate != 100) || (r == 100)"])
        self.assertEqual(len(probes), 1)
        self.assertIn("solve(10000, 100)", probes[0])

    def test_conflicts_and_malformed_examples_fail_before_invocation(self):
        with patch.object(strengthen.driver, "invoke", side_effect=AssertionError):
            for examples in ([], [EXAMPLE, dict(EXAMPLE, expected=0)],
                             [dict(EXAMPLE, inputs={"amount": 10000})],
                             [dict(EXAMPLE, expected="100 || true")]):
                with self.subTest(examples=examples), self.assertRaises(ValueError):
                    strengthen.suggest(None, FEE, examples)

    def test_wrong_scalar_type_or_range(self):
        for kind, value in (("bool", 1), ("u64", True), ("i64", 2**63), ("u64", -1),
                            ("u64", 2**64), ("u64", "100 || true")):
            with self.subTest(value=value), self.assertRaises(ValueError):
                strengthen.literal(value, kind)


@unittest.skipUnless(os.getenv("AXIOM_BIN"), "set AXIOM_BIN for Z3-backed strength checks")
class StrengthChecks(unittest.TestCase):
    def suggest(self, spec, examples):
        return strengthen.suggest(Path(os.environ["AXIOM_BIN"]).resolve(), spec, examples)

    def test_fee_example_excludes_scale_zero_and_identity(self):
        report = self.suggest(FEE, [EXAMPLE])
        self.assertEqual(report["excluded"], 3)
        self.assertEqual({m["to"] for m in report["original_survivors"]}, {"100000", "0", "amount"})
        self.assertFalse(report["truncated"])
        self.assertEqual(report["suggestion"],
                         "r <= amount, (amount != 10000) || (rate != 100) || (r == 100)")

    def test_non_distinguishing_example_produces_no_suggestion(self):
        report = self.suggest(FEE, [{"inputs": {"amount": 0, "rate": 100}, "expected": 0}])
        self.assertEqual(report["excluded"], 0)
        self.assertIsNone(report["suggestion"])
        self.assertEqual([m["after"] for m in report["original_survivors"]], ["survived"] * 3)

    def test_wrong_expectation_or_out_of_domain_fails(self):
        with self.assertRaisesRegex(ValueError, "original"):
            self.suggest(dict(FEE, ensures="r == 1"), [EXAMPLE])
        for example in (dict(EXAMPLE, expected=101),
                        {"inputs": {"amount": 0, "rate": 10001}, "expected": 0}):
            with self.subTest(example=example), self.assertRaisesRegex(ValueError, "candidate"):
                self.suggest(FEE, [example])

    def test_only_excluded_mutations_count(self):
        report = self.suggest(FEE, [{"inputs": {"amount": 100, "rate": 0}, "expected": 0}])
        self.assertEqual(report["excluded"], 1)
        self.assertEqual([m["to"] for m in report["original_survivors"]
                          if m["after"] == "rejected_by_ensures"], ["amount"])

    def test_signed_and_boolean_examples(self):
        for kind, body, value, expected in (("i64", "x", -7, -7), ("bool", "!x", False, True)):
            with self.subTest(kind=kind):
                spec = dict(params={"x": kind}, returns=kind, ensures="r == r", body=body)
                report = self.suggest(spec, [{"inputs": {"x": value}, "expected": expected}])
                self.assertGreater(report["excluded"], 0)
