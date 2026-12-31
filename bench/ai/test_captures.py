from copy import deepcopy
import json
import unittest

import captures as compare
import driver


def capture():
    return {
        "model": "offline",
        "context": "single turn",
        "prompts_sha256": compare.prompt_hash(),
        "outputs": {name: {"body": name} for name in compare.prompts()},
    }


class CaptureTests(unittest.TestCase):
    def test_prompts_cover_tasks_without_replay_cases(self):
        tasks = json.loads(driver.TASKS.read_bytes())
        prompts = compare.prompts()
        self.assertEqual(prompts.keys(), tasks.keys())
        for name, task in tasks.items():
            with self.subTest(task=name):
                prompt = prompts[name]
                self.assertIsInstance(prompt, str)
                self.assertIn(task["prompt"], prompt)
                self.assertIn(task.get("signature", driver.DEFAULT_SIGNATURE), prompt)
                self.assertIn(task["ensures"], prompt)
                for field in ("setup", "requires"):
                    if field in task:
                        self.assertIn(task[field], prompt)
        self.assertNotIn("1000000", prompts["distance"])
        self.assertNotIn("solve(11, 3, 9)", prompts["clamp_range"])
        digest = compare.prompt_hash()
        self.assertRegex(digest, r"^[0-9a-f]{64}$")
        self.assertEqual(compare.prompt_hash(), digest)

    def test_prepare_preserves_one_verbatim_attempt_per_task(self):
        data = capture()
        data["outputs"]["reserve"] = {"body": "", "tokens": 0}
        data["outputs"]["cap"] = {"body": "  ```axiom\r\nx\r\n```\n", "tokens": 8}
        manifest = compare.prepare(deepcopy(data))
        self.assertEqual(manifest["language"], "axiom")
        self.assertEqual(manifest["max_attempts"], 1)
        self.assertEqual(manifest["model"], "offline")
        self.assertEqual(manifest["context"], "single turn")
        self.assertEqual(manifest["tasks"].keys(), data["outputs"].keys())
        for name, output in data["outputs"].items():
            with self.subTest(task=name):
                attempt, = manifest["tasks"][name]
                self.assertEqual(attempt["body"], output["body"])
                self.assertEqual(attempt.get("tokens"), output.get("tokens"))

    def test_rejects_wrong_prompt_set_or_invalid_metadata(self):
        for field, value in (("prompts_sha256", "0" * 64), ("model", ""),
                             ("model", 42), ("context", ""), ("context", None)):
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                compare.prepare({**capture(), field: value})

    def test_rejects_missing_or_extra_tasks(self):
        data = capture()
        del data["outputs"]["reserve"]
        with self.assertRaises(ValueError):
            compare.prepare(data)
        data = capture()
        data["outputs"]["extra"] = {"body": "x"}
        with self.assertRaises(ValueError):
            compare.prepare(data)

    def test_rejects_invalid_attempts(self):
        for output in ({}, {"body": 1}, [{"body": "x"}, {"body": "y"}],
                       {"body": "x", "tokens": -1}, {"body": "x", "tokens": True}):
            data = capture()
            data["outputs"]["reserve"] = output
            with self.subTest(output=output), self.assertRaises(ValueError):
                compare.prepare(data)


class PairedTests(unittest.TestCase):
    def test_exact_two_sided_tail_uses_only_discordant_known_pairs(self):
        left = dict(a=True, b=True, c=True, d=True, e=True, f=False, g=True,
                    h=False, i=None, j=True, k=None)
        right = dict(k=None, j=None, i=False, h=False, g=True, f=True, e=False,
                     d=False, c=False, b=False, a=False)
        # For five wins and one loss, each binomial tail has mass (1 + 6) / 64.
        self.assertEqual(compare.paired(left, right),
                         dict(left_only=5, right_only=1, both=1, neither=1,
                              unknown=3, p_exact=14 / 64))
        self.assertEqual(compare.paired(right, left),
                         dict(left_only=1, right_only=5, both=1, neither=1,
                              unknown=3, p_exact=14 / 64))

    def test_no_known_pairs_and_no_discordance_are_distinct(self):
        self.assertIsNone(compare.paired({"a": None}, {"a": False})["p_exact"])
        self.assertEqual(compare.paired({"a": False}, {"a": False})["p_exact"], 1)
        self.assertEqual(compare.paired({"a": True, "b": False},
                                        {"a": False, "b": True})["p_exact"], 1)


if __name__ == "__main__":
    unittest.main()
