import json
from pathlib import Path
from subprocess import CompletedProcess
import unittest
from unittest.mock import patch

import driver


def solution(**changes):
    return {
        "compile": True,
        "proof": True,
        "functional": True,
        "engine_agreement": True,
        "proof_coverage": 1.0,
        "purity_violations": 0,
        "tokens": 10,
        **changes,
    }


class SummarizeTests(unittest.TestCase):
    def test_empty_attempts(self):
        with self.assertRaises(ValueError):
            driver.summarize([])

    def test_first_solution_stops_counting_but_keeps_first_metrics(self):
        first = solution(proof=False, functional=None, engine_agreement=False,
                         proof_coverage=0.25, purity_violations=2, tokens=3)
        result = driver.summarize([first, solution(tokens=8), {}])
        self.assertIs(result["compile_pass_at_1"], True)
        self.assertIs(result["proof_pass_at_1"], False)
        self.assertIsNone(result["functional_pass_at_1"])
        self.assertIs(result["engine_agreement"], False)
        self.assertEqual(result["proof_coverage"], 0.25)
        self.assertEqual(result["purity_violations"], 2)
        self.assertIs(result["solved"], True)
        self.assertEqual(result["repair_rounds"], 1)
        self.assertEqual(result["tokens_to_solution"], 11)

    def test_zero_tokens_on_first_try(self):
        result = driver.summarize([solution(tokens=0)])
        self.assertIs(result["solved"], True)
        self.assertEqual(result["repair_rounds"], 0)
        self.assertEqual(result["tokens_to_solution"], 0)

    def test_each_failed_or_unknown_requirement_prevents_solution(self):
        for key in ("compile", "proof", "functional", "engine_agreement", "purity_violations"):
            with self.subTest(key=key):
                failed = solution()
                failed[key] = 1 if key == "purity_violations" else False
                missing = solution()
                del missing[key]
                attempts = [failed, missing]
                if key != "purity_violations":
                    attempts.append(solution(**{key: None}))
                result = driver.summarize(attempts)
                self.assertIs(result["solved"], False)
                self.assertEqual(result["repair_rounds"], len(attempts) - 1)
                self.assertIsNone(result["tokens_to_solution"])

    def test_missing_first_metrics_and_unknown_token_cost(self):
        result = driver.summarize([{}, solution()])
        for key in ("compile_pass_at_1", "proof_pass_at_1", "functional_pass_at_1",
                    "engine_agreement", "proof_coverage", "purity_violations"):
            self.assertIsNone(result[key], key)
        self.assertIs(result["solved"], True)
        self.assertIsNone(result["tokens_to_solution"])


class ReplayTests(unittest.TestCase):
    def test_frontend_and_unknown_status_skip_both_engines(self):
        task = {"ensures": "r == x", "cases": [[1, 2, 1]]}
        for status, exit_code, compiled, error in (
            ("FRONTEND_ERROR", 1, False, "parse error"),
            ("FUTURE_STATUS", 0, None, "unexpected check status"),
        ):
            with self.subTest(status=status), patch.object(driver, "invoke") as invoke:
                report = {"status": status, "typed_holes": [], "tier1_verifications": [],
                          "tier0_diagnostics": [{"code": "PARSE_ERROR"}] if exit_code else []}
                invoke.return_value = CompletedProcess("check", exit_code, json.dumps(report), "")
                row = driver.replay("axiom", task, "x")
                invoke.assert_called_once()
                self.assertEqual(invoke.call_args.args[2:], ("check", "sample.ax", "--json"))
                self.assertIs(row.get("compile"), compiled)
                self.assertEqual(row["error"], error)

    def test_custom_harness_runs_both_engines_even_after_failed_proof(self):
        task = {
            "setup": "struct Bucket { tokens: u64 }",
            "signature": "fn solve(b: Bucket) -> u64",
            "requires": "b.tokens > 0",
            "ensures": "r == b.tokens - 1",
            "cases": [{"call": "solve(new Bucket { tokens: 8 })", "expected": 7}],
        }
        driver.validate_task(task)
        calls = []

        def invoke(binary, directory, command, filename, *flags):
            self.assertEqual(binary, "axiom")
            source = (Path(directory) / filename).read_text()
            calls.append((command, flags, source.split()))
            if command == "check":
                report = {
                    "status": "PROOF_FAILED", "typed_holes": [], "tier0_diagnostics": [],
                    "tier1_verifications": [{
                        "symbol": "sample.solve#0", "status": "PROOF_FAILED",
                        "obligations_checked": 1, "obligations_proven": 0,
                    }],
                }
                return CompletedProcess(command, 1, json.dumps(report), "")
            return CompletedProcess(command, 0, "=> 8" if "--jit" in flags else "=> 7")

        with patch.object(driver, "invoke", invoke):
            row = driver.replay("axiom", task, "b.tokens")
        header = "pure module sample struct Bucket { tokens: u64 } fn solve(b: Bucket) -> u64 "
        check = header + "requires { b.tokens > 0 } ensures |r| { r == b.tokens - 1 } { b.tokens }"
        run = header + "{ b.tokens } fn main() -> u64 { solve(new Bucket { tokens: 8 }) }"
        self.assertEqual(calls, [
            ("check", ("--json",), check.split()),
            ("run", (), run.split()),
            ("run", ("--jit",), run.split()),
        ])
        self.assertIs(row["proof"], False)
        self.assertEqual(row["outputs"], [[7, 8]])
        self.assertIs(row["functional"], False)
        self.assertIs(row["engine_agreement"], False)

    def test_default_signature_case(self):
        case = [3, 5, 2**64 - 1]
        driver.validate_task({"ensures": "r >= x", "cases": [case]})
        self.assertEqual(driver.harness(case), ("solve(3, 5)", 2**64 - 1))


class TaskTests(unittest.TestCase):
    def test_invalid_task_fields_and_cases(self):
        task = {"ensures": "r == x", "cases": [[1, 2, 1]]}
        for changes in (
            {"category": "other"}, {"setup": " "}, {"requires": None},
            {"signature": ""}, {"ensures": 1}, {"cases": []},
            {"signature": "fn solve(x: u64) -> u64"},
            {"cases": [[1, 2]]}, {"cases": [[-1, 2, 1]]},
            {"cases": [[1, True, 1]]}, {"cases": [{"call": " ", "expected": 0}]},
            {"cases": [{"call": "solve(1, 2)"}]},
            {"cases": [{"call": "solve(1, 2)", "expected": 2**64}]},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                driver.validate_task({**task, **changes})

    def test_offline_fixtures_cover_all_tasks(self):
        tasks = json.loads(driver.TASKS.read_bytes())
        fixtures = json.loads(driver.TASKS.with_name("fixtures.json").read_bytes())
        self.assertEqual(tasks.keys(), fixtures["tasks"].keys())
        self.assertEqual(len(tasks), 18)
        self.assertEqual({t["category"] for t in tasks.values()}, set(driver.CATEGORIES))
        for name, task in tasks.items():
            with self.subTest(name=name):
                driver.validate_task(task)
                self.assertTrue(task["prompt"].strip())
                attempts = fixtures["tasks"][name]
                self.assertTrue(1 <= len(attempts) <= fixtures["max_attempts"])
                for attempt in attempts:
                    driver.validate(attempt)
                    self.assertTrue(attempt["body"].strip())

    def test_category_rates_exclude_unknowns_and_count_repairs_as_solved(self):
        default = {"ensures": "r == x", "cases": [[1, 2, 1]]}
        tasks = {"a": default, "b": default, "c": default,
                 "d": dict(default, category="bitwise")}
        data = {
            "language": "axiom", "model": None, "context": "", "max_attempts": 2,
            "tasks": {"a": [solution()], "b": [solution(proof=False), solution()],
                      "c": [solution(proof=None)], "d": [{}]},
        }
        with patch.object(driver, "TASKS") as spec:
            spec.read_bytes.return_value = json.dumps(tasks).encode()
            report = driver.evaluate(data, None)
        categories = report["by_category"]
        self.assertEqual(set(categories), {"arithmetic", "bitwise"})
        self.assertEqual(categories["arithmetic"], {
            "total": 3, "solved": 2, "pass_at_1": {
                "compile": dict(passed=3, known=3, unknown=0, rate=1),
                "proof": dict(passed=1, known=2, unknown=1, rate=0.5),
                "functional": dict(passed=3, known=3, unknown=0, rate=1),
            },
        })
        self.assertEqual(categories["bitwise"]["pass_at_1"]["proof"],
                         dict(passed=0, known=0, unknown=1, rate=None))
        self.assertEqual(report["pass_at_1"]["proof"],
                         dict(passed=1, known=2, unknown=2, rate=0.5))


if __name__ == "__main__":
    unittest.main()
