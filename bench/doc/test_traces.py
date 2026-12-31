"""Offline documentation benchmark tests using only synthetic responses."""

from contextlib import redirect_stdout
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import adapter
import metrics
import run
import traces


TASKS, DIGEST = run.corpus()
META = dict(run_id="unit", model="stub", compiler="fixture")
ATTEMPT = dict(api=None, compiled=None, proven=None, context_bytes=0, evidence="stub")


def trial(index, *attempts):
    return dict(id=TASKS[index]["id"], attempts=list(attempts))


def trace(*trials):
    return dict(schema="axiom.doc.trace.v1", corpus_sha256=DIGEST, trials=list(trials), **META)


class TraceTests(unittest.TestCase):
    def test_strict_json(self):
        for raw in ('{"nested":{"x":1,"x":2}}', "NaN", "Infinity", "-Infinity", "1e999", "{} {}"):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                traces.loads(raw)

    def test_reject_invalid_trace(self):
        one = trial(0, ATTEMPT)
        valid = trace(one)
        for invalid in (
            valid | {"schema": "other"}, valid | {"corpus_sha256": "0" * 64},
            valid | {"model": " "}, valid | {"extra": 1}, trace(), trace(one, one),
            trace(one | {"id": "unknown"}), trace(one | {"extra": 1}), trace(trial(0)),
            trace(dict(id=one["id"])),
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                traces.validate(invalid, TASKS, DIGEST)

    def test_reject_invalid_attempt(self):
        for changes in (
            {"extra": 1}, {"api": " "}, {"evidence": ""}, {"compiled": 1},
            {"proven": True}, {"compiled": False, "proven": False},
            {"compiled": True, "proven": 1}, {"context_bytes": True},
            {"context_bytes": 0.5}, {"context_bytes": -1},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                traces.validate(trace(trial(0, ATTEMPT | changes)), TASKS, DIGEST)

    def test_unmeasured_rates_and_partial_coverage(self):
        partial = traces.validate(trace(trial(1, ATTEMPT)), TASKS, DIGEST)
        result = metrics.score(partial, TASKS)
        self.assertEqual(result["coverage_rate"], 1 / len(TASKS))
        self.assertEqual(result["first_api_abstention_rate"], 1)
        for key in ("first_compile_rate", "first_proof_rate", "repair_attempt_rate", "recovery_rate"):
            self.assertIsNone(result[key])

    def test_first_results_and_repair_denominators(self):
        def correct(index, compiled, proven=None):
            return dict(ATTEMPT, api=TASKS[index]["expected"], compiled=compiled,
                        proven=proven, context_bytes=10)

        failed = dict(ATTEMPT, api="wrong", compiled=False, context_bytes=2)
        mixed = trace(
            trial(0, failed, failed, correct(0, True, True)),
            trial(1, failed, failed),
            trial(2, correct(2, False)),
            trial(3, correct(3, True, True)),
            trial(4, correct(4, True, False)),
            trial(5, ATTEMPT),
        )
        result = metrics.score(traces.validate(mixed, TASKS, DIGEST), TASKS)
        self.assertEqual(result, dict(
            corpus_tasks=len(TASKS), trials=6, coverage_rate=6 / len(TASKS),
            first_api_correct=3, first_api_accuracy=3 / 6,
            first_api_wrong=2, first_api_wrong_rate=2 / 6,
            first_api_abstained=1, first_api_abstention_rate=1 / 6,
            first_compile_measured=5, first_compile_passed=2, first_compile_rate=2 / 5,
            first_proof_measured=2, first_proof_passed=1, first_proof_rate=1 / 2,
            context_bytes_total=48, context_bytes_mean_per_trial=8,
            first_compile_failed=3, repair_attempted=2, repair_attempt_rate=2 / 3,
            recovered=1, recovery_rate=1 / 3,
        ))


class AdapterTests(unittest.TestCase):
    def test_collect_and_score_without_disclosing_answers(self):
        stub = """
import json, sys
request = json.load(sys.stdin)
attempt = dict(api=None, compiled=None, proven=None, context_bytes=0,
               evidence=json.dumps([request, sys.argv[1:]]))
print(json.dumps(dict(id=request["id"], attempts=[attempt])))
"""
        output = io.StringIO()
        with redirect_stdout(output):
            self.assertEqual(run.main([
                "collect", "--run-id", "unit", "--model", "stub", "--compiler", "fixture",
                "--", sys.executable, "-B", "-S", "-c", stub,
            ]), 0)
        collected = json.loads(output.getvalue())
        self.assertEqual(len(collected["trials"]), len(TASKS))
        for task, item in zip(TASKS, collected["trials"]):
            request, args = json.loads(item["attempts"][0]["evidence"])
            self.assertEqual(request, {"id": task["id"], "query": task["query"]})
            self.assertEqual(args, [])

        report = io.StringIO()
        with tempfile.NamedTemporaryFile("w", encoding="utf-8") as saved, redirect_stdout(report):
            saved.write(output.getvalue())
            saved.flush()
            self.assertEqual(run.main(["score", saved.name]), 0)
        self.assertEqual(json.loads(report.getvalue()), dict(
            schema="axiom.doc.score.v1", corpus_sha256=DIGEST, **META,
            metrics=metrics.score(collected, TASKS),
        ))

    def test_invalid_reply_stops_before_second_request(self):
        for reply in (b"{", json.dumps(trial(1, ATTEMPT)).encode(),
                      json.dumps(trial(0, ATTEMPT | {"compiled": 1})).encode()):
            with self.subTest(reply=reply), patch("adapter._invoke", return_value=reply) as call:
                with self.assertRaises(ValueError):
                    adapter.collect(["stub"], TASKS, DIGEST, **META)
                call.assert_called_once()

    @unittest.skipUnless(os.name == "posix", "requires POSIX process groups")
    def test_timeout_kills_adapter_process_group(self):
        command = ["stub", "private-argument"]
        with patch("adapter.subprocess.Popen") as popen, patch("adapter.os.killpg") as killpg:
            process = popen.return_value.__enter__.return_value
            process.pid = 12345
            process.communicate.side_effect = subprocess.TimeoutExpired(command, adapter.TIMEOUT_SECONDS)
            with self.assertRaises(ValueError) as error:
                adapter.collect(command, TASKS, DIGEST, **META)
            self.assertIs(popen.call_args.kwargs["start_new_session"], True)
            self.assertEqual(process.communicate.call_args.kwargs["timeout"], adapter.TIMEOUT_SECONDS)
            killpg.assert_called_once_with(process.pid, signal.SIGKILL)
            self.assertEqual(str(error.exception), f"adapter timed out for {TASKS[0]['id']}")
            self.assertTrue(error.exception.__suppress_context__)
