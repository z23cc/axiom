import unittest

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


if __name__ == "__main__":
    unittest.main()
