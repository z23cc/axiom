"""Exercise the offline benchmark with synthetic documentation and CLI output."""

import io
import json
import unittest
from contextlib import redirect_stdout
from unittest.mock import Mock, call, patch

import agreement
import doctests
import retrieval
import run


TASK = dict(id="math-inc", query="increment", expected="math.inc", returns="Int", max_rank=2)
IDENTITY = dict(id="inc", path=TASK["expected"], verification="verified")
CONTRACTS = dict(IDENTITY, requires=[], ensures=["result > x"], fails=[], decreases=[])
METADATA = dict(parameters=["x"], type_parameters=[], fields=[], bounds=[], effects=[],
                returns="Int", requires=[], ensures=["result > x"], fails=[], decreases=[])
DOC = dict(IDENTITY, kind="function", signature="inc(x: Int) -> Int", metadata=METADATA)
OTHER = dict(path="math.increment")


class RetrievalTests(unittest.TestCase):
    def test_first_exact_match_and_context_bytes(self):
        query = Mock(side_effect=[([OTHER, DOC, DOC], 900), ([DOC, OTHER], 320)])
        self.assertEqual(retrieval.retrieve(query, TASK), (2, DOC, DOC, 320))
        self.assertEqual(query.call_args_list, [
            call("search", TASK["query"], "--limit", "5"),
            call("context", TASK["expected"], "--level", "usage", "--budget", "4096"),
        ])

    def test_miss_still_measures_target(self):
        query = Mock(side_effect=[([OTHER], 100), ([DOC], 320)])
        self.assertEqual(retrieval.retrieve(query, TASK), (None, None, DOC, 320))

    def test_malformed_results(self):
        for search, context in [
            (([{}], 100), ([DOC], 320)),
            (([DOC] * 6, 100), ([DOC], 320)),
            (([DOC], 100), ([DOC], True)),
            (([DOC], 100), ([], 320)),
            (([DOC], 100), ([OTHER, DOC], 320)),
        ]:
            with self.subTest(search=search, context=context), self.assertRaises(ValueError):
                retrieval.retrieve(Mock(side_effect=[search, context]), TASK)

    def test_summary_includes_misses(self):
        rows = [dict(rank=rank, context_bytes=size, agreement=agree)
                for rank, size, agree in [(1, 100, True), (2, 200, False), (None, 600, False)]]
        self.assertEqual(retrieval.summarize(rows), dict(
            top1_accuracy=1/3, top5_accuracy=2/3, mrr=0.5,
            mean_context_bytes=300, agreement_rate=1/3))
        for bad in ([], [dict(rows[0], rank=True)], [dict(rows[0], agreement=1)]):
            with self.subTest(rows=bad), self.assertRaises(ValueError):
                retrieval.summarize(bad)


class AgreementTests(unittest.TestCase):
    def agrees(self, hit=DOC, context=DOC, contracts=CONTRACTS):
        query = Mock(side_effect=[([DOC], 500), ([contracts], 200)])
        return agreement.agrees(query, TASK, hit, context)

    def test_match_miss_and_drift(self):
        self.assertTrue(self.agrees())
        self.assertFalse(self.agrees(hit=None))
        self.assertFalse(self.agrees(hit=dict(DOC, verification="unknown")))
        changed = dict(METADATA, effects=["io"])
        self.assertFalse(self.agrees(context=dict(DOC, metadata=changed)))
        self.assertFalse(self.agrees(contracts=dict(CONTRACTS, ensures=[])))

    def test_malformed_contract_is_an_error_even_on_miss(self):
        with self.assertRaises(ValueError):
            self.agrees(hit=None, contracts=dict(CONTRACTS, requires=None))


def output(count):
    cases = "".join(f"example {i}: doctest (run) ... ok\n" for i in range(count))
    return cases + f"doc tests: {count} passed, 0 ignored\n"


class DoctestTests(unittest.TestCase):
    @patch("doctests.subprocess.run")
    def test_verified_summary(self, invoke):
        invoke.return_value.stdout = output(2)
        self.assertEqual(doctests.measure("/axiom"), dict(passed=2, total=2, failed=0, ignored=0, run=2, no_run=0))
        self.assertEqual(invoke.call_args.args[0], ["/axiom", "doc", "--stdlib", "--test"])
        mixed = output(2).replace("(run) ... ok", "(ignore) ... ignored", 1)
        invoke.return_value.stdout = mixed.replace("2 passed, 0 ignored", "1 passed, 1 ignored")
        self.assertEqual(doctests.measure("/axiom"), dict(passed=1, total=2, failed=0, ignored=1, run=1, no_run=0))
        invoke.return_value.stdout = output(2).replace("(run)", "(no_run)", 1)
        self.assertEqual(doctests.measure("/axiom")["no_run"], 1)
        for raw in (mixed, output(0), "doc tests: 2 passed\n", output(1) * 2,
                    output(2).replace("2 passed", "1 passed"),
                    output(1) + "bad: doctest ... failed\n"):
            invoke.return_value.stdout = raw
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                doctests.measure("/axiom")


class OfflineCliTests(unittest.TestCase):
    @patch("run.corpus", return_value=([TASK], "digest"))
    @patch("doctests.subprocess.run")
    @patch("run.subprocess.check_output")
    def test_regression_gate(self, query, invoke, _corpus):
        for rank, size, passed, expected in [
            (2, 4096, 14, []),
            (3, 4096, 14, [TASK["id"]]),
            (2, 4097, 14, [TASK["id"]]),
            (2, 4096, 13, ["doctests"]),
        ]:
            with self.subTest(rank=rank, size=size, passed=passed):
                views = dict(search=[OTHER] * (rank - 1) + [DOC], context=[DOC],
                             show=[DOC], contracts=[CONTRACTS])

                def reply(command, **_kwargs):
                    view = command[2]
                    raw = json.dumps(dict(schema="axiom.doc.query.v1", results=views[view]))
                    return raw.encode().ljust(size if view == "context" else 0)

                query.side_effect = reply
                invoke.return_value.stdout = output(passed)
                with redirect_stdout(io.StringIO()) as stdout:
                    status = run.main(["offline", "--axiom", __file__])
                result = json.loads(stdout.getvalue())
                self.assertEqual(status, 1 if expected else 0)
                self.assertEqual(result["regressions"], expected)
                self.assertEqual(result["tasks"][0]["rank"], rank)
                self.assertEqual(result["tasks"][0]["context_bytes"], size)

    @patch("run.subprocess.check_output")
    def test_invalid_query_envelope(self, query):
        for raw in (b'{"results":[]}', b'{"schema":"axiom.doc.query.v1","results":[1]}'):
            query.return_value = raw
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                run.query_cli("/axiom", "show", TASK["expected"])
