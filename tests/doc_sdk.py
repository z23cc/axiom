"""Run python3 tests/doc_sdk.py after building target/debug/axiom."""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from sdk.axiom_docs import Docs

AXIOM = ROOT / "target" / "debug" / "axiom"
SOURCE = """module guide
/// Keep café unchanged.
/// ```axiom
/// assert_eq(identity(7), 8);
/// ```
pub fn identity(x: u64) -> u64 requires { x > 0 } { x }
priv fn secret(x: u64) -> u64 { x }
pub struct Rect { w: u64 }
impl Rect { pub fn width(self) -> u64 { self.w } }
"""


class DocSdk(unittest.TestCase):
    def test_search_defaults_and_visibility(self):
        with Docs(axiom=AXIOM) as docs:
            std = docs.search("clamp", module="std_math", limit=1)
            self.assertEqual(std["schema"], "axiom.doc.query.v1")
            self.assertEqual(std["results"][0]["path"], "std_math::clamp")
            opts = dict(source=SOURCE, kind="fn", input="u64", returns="u64", pure=True)
            limited = docs.search(**opts, public_only=False, limit=1)
            self.assertEqual(limited["total"], 2)
            self.assertTrue(limited["truncated"])
            self.assertEqual(len(limited["results"]), 1)
            public = docs.search(**opts, public_only=True)
            self.assertEqual([r["path"] for r in public["results"]], ["guide::identity"])

    def test_inline_queries(self):
        with Docs(axiom=AXIOM) as docs:
            shown = docs.show("guide::identity", source=SOURCE)
            symbol = shown["id"]
            contracts = docs.contracts(symbol, source=SOURCE)
            examples = docs.examples(symbol, source=SOURCE)
            context = docs.context(symbol, source=SOURCE, level="deep", budget=8000)
            related = docs.related("guide::Rect", source=SOURCE)
            for reply in (shown, contracts, examples, context, related):
                self.assertEqual(reply["schema"], "axiom.doc.query.v1")
            self.assertEqual(contracts["results"][0]["requires"], ["x > 0"])
            self.assertEqual(contracts["results"][0]["verification"], "not_checked")
            self.assertEqual(examples["results"][0]["code"].strip(), "assert_eq(identity(7), 8);")
            self.assertEqual(context["level"], "deep")
            self.assertEqual(context["results"][0], shown["results"][0])
            self.assertIn("guide::Rect.width", [r["path"] for r in related["results"]])

    def test_invalid_arguments_and_recovery(self):
        with Docs(axiom=AXIOM) as docs:
            for option in (dict(action="show"), dict(path="main.ax"), dict(root="."), dict(text=None),
                           dict(verify=True), dict(limit=True), dict(source=42),
                           dict(source=SOURCE, public_only=1)):
                with self.subTest(option=option), self.assertRaises(TypeError):
                    docs.search(**option)
            with self.assertRaises(ValueError):
                docs.search(public_only=False)
            with self.assertRaisesRegex(RuntimeError, "budget"):
                docs.context("identity", source=SOURCE, budget=1)
            recovered = docs.show("identity", source=SOURCE)
            self.assertEqual(recovered["results"][0]["name"], "identity")

    def test_process_lifetime(self):
        docs = Docs(axiom=AXIOM)
        with self.assertRaises(RuntimeError):
            docs.search()
        with docs:
            first = docs._process
            assert first is not None
            self.assertIsNone(first.poll())
        self.assertIsNotNone(first.returncode)
        with self.assertRaises(RuntimeError):
            docs.search()
        with self.assertRaisesRegex(RuntimeError, "missing_symbol"):
            with docs:
                second = docs._process
                docs.show("missing_symbol", source=SOURCE)
        assert second is not None
        self.assertIsNotNone(second.returncode)


if __name__ == "__main__":
    unittest.main()
