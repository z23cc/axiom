"""Regression tests for check_guides using a temporary documentation tree."""

import io
import json
import os
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import check_guides

PROGRAM = """module guide
fn answer() -> u64 ensures |r| { r == 42 } { 42 }
fn main() -> u64 { answer() }
"""
WITH_TESTS = """module examples
/// ```axiom
/// assert_eq(answer(), 42);
/// ```
pub fn answer() -> u64 ensures |r| { r == 42 } { 42 }
fn main() -> u64 { answer() }
test result { assert_eq(answer(), 42); }
"""
CHAPTER = Path("docs/book/start.md")


class GuideTests(unittest.TestCase):
    doc_output = "doc tests: 1 passed, 0 ignored\n"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(directory.name)
        for section in ("book", "reference", "cookbook"):
            root = Path("docs") / section
            root.mkdir(parents=True)
            (root / "README.md").write_text("# Quick Start\n", encoding="utf-8")
        Path("docs/README.md").write_text(
            "[Start](book/start.md#first-step)\n", encoding="utf-8"
        )
        self.chapter = f"# First step\n\n```axiom\n{PROGRAM}```\n"
        CHAPTER.write_text(self.chapter, encoding="utf-8")
        self.coverage = {
            "proven": 1,
            "obligations_checked": 2,
            "obligations_proven": 2,
            "proof_failed": 0,
            "fallback_sim": 0,
            "unchecked": 1,
        }
        self.report: dict[str, object] = {"status": "OK", "proof_coverage": self.coverage}
        self.commands = []
        self.sources = {}
        self.fail_command = None

    def axiom(self, args, *, cwd, **_kwargs):
        binary, command, source, *options = args
        self.assertEqual(binary, "axiom")
        self.assertEqual(source.parent, Path(cwd))
        self.commands.append(command)
        if command == "check":
            self.assertIn("--json", options)
            self.sources[source] = source.read_text(encoding="utf-8")
        elif command == "doc":
            self.assertIn("--test", options)
        if command == self.fail_command:
            return subprocess.CompletedProcess(args, 1, "", "failed fixture")
        stdout = self.doc_output if command == "doc" else json.dumps(self.report)
        return subprocess.CompletedProcess(args, 0, stdout, "")

    def check(self):
        with patch.object(subprocess, "run", self.axiom), redirect_stdout(io.StringIO()):
            check_guides.check_guides("axiom")

    def test_isolated_examples_and_local_links(self):
        CHAPTER.write_text(
            self.chapter
            + "[Reference](../reference/#quick-start) [Here](#first-step)\n"
            + "`[inline](missing.md)` [external](https://example.org)\n"
            + "````md\n[ignored](missing.md)\n```axiom\nignored\n```\n````\n"
            + f"```axiom\n{WITH_TESTS}```\n",
            encoding="utf-8",
        )
        self.check()
        self.assertEqual(list(self.sources.values()), [PROGRAM, WITH_TESTS])
        self.assertEqual(
            self.commands, ["check", "build", "run"] * 2 + ["test", "doc"]
        )

    def test_spaced_doc_fence_runs_doc_tests(self):
        code = WITH_TESTS.replace("/// ```axiom", "/// ``` axiom")
        CHAPTER.write_text(self.chapter.replace(PROGRAM, code), encoding="utf-8")
        self.check()
        self.assertIn("doc", self.commands)

    def test_doc_success_with_zero_tests_is_rejected(self):
        CHAPTER.write_text(self.chapter.replace(PROGRAM, WITH_TESTS), encoding="utf-8")
        self.doc_output = "doc tests: 0 passed, 0 ignored\n"
        with self.assertRaisesRegex(ValueError, "expected 1 doc test"):
            self.check()

    def test_link_with_code_label_is_checked_but_inline_example_is_ignored(self):
        CHAPTER.write_text(
            self.chapter + "`[label](missing.md)`\n[`a[i]`](missing.md)\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            ValueError, r"start\.md:9: missing link target missing\.md"
        ):
            self.check()

    def test_invalid_proof_stops_before_build(self):
        for change in (
            {"proven": 0},
            {"obligations_checked": 0, "obligations_proven": 0},
            {"obligations_proven": 1},
            {"proof_failed": 1},
            {"fallback_sim": 1},
            {"proven": True},
        ):
            with self.subTest(change=change):
                self.report["proof_coverage"] = {**self.coverage, **change}
                self.commands.clear()
                with self.assertRaisesRegex(ValueError, r"start\.md:3: expected a proof"):
                    self.check()
                self.assertEqual(self.commands, ["check"])

    def test_missing_proof_or_failed_status(self):
        for report in ({"status": "OK"}, {**self.report, "status": "FAILED"}):
            with self.subTest(report=report):
                self.report = dict(report)
                with self.assertRaisesRegex(ValueError, r"start\.md:3: expected OK"):
                    self.check()

    def test_build_failure_stops_before_run(self):
        self.fail_command = "build"
        with self.assertRaisesRegex(
            ValueError, r"docs/book/start\.md:3: axiom build exited 1\nfailed fixture"
        ):
            self.check()
        self.assertEqual(self.commands, ["check", "build"])

    def test_malformed_fences_cannot_silently_skip_an_example(self):
        for block, error in (
            ("```Axiom\nx\n```", "3: expected exact ```axiom"),
            ("~~~axiom\nx\n~~~", "3: expected exact ```axiom"),
            ("```axiom\nx\n````", "5: expected exact ``` closing"),
            ("```axiom\nx", "3: unclosed"),
            ("```axiom\n \n```", "3: empty axiom"),
            ("```sh\nx\n```", "1: missing ```axiom"),
        ):
            with self.subTest(block=block):
                CHAPTER.write_text("# First step\n\n" + block, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, r"start\.md:" + error):
                    self.check()
        self.assertEqual(self.commands, [])

    def test_broken_links_after_fences_keep_original_line_numbers(self):
        for url, error in (
            ("missing.md", "missing link target"),
            ("../reference/README.md#missing", "missing anchor"),
            ("#hidden", "missing anchor"),
        ):
            with self.subTest(url=url):
                prefix = self.chapter + "```sh\n# Hidden\n```\n"
                CHAPTER.write_text(prefix + f"[bad]({url})\n", encoding="utf-8")
                with self.assertRaisesRegex(ValueError, r"start\.md:11: " + error):
                    self.check()
        self.assertEqual(self.commands, [])


if __name__ == "__main__":
    unittest.main()
