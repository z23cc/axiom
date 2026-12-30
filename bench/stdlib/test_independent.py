import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import call, patch

if __package__:
    from . import evidence
else:
    import evidence


class IndependentTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.bundle = self.folder / "min"
        self.bundle.mkdir()
        source = (evidence.ROOT / "src/stdlib/std_math.ax").read_bytes()
        self.write_manifest(source)

    def write_manifest(self, source):
        manifest = {"sources": {"std_math": hashlib.sha256(source).hexdigest()}}
        path = self.bundle / "manifest.json"
        path.write_bytes((json.dumps(manifest) + "\n").encode())
        self.digest = hashlib.sha256(path.read_bytes()).hexdigest()
        fields = {
            "function": "min",
            "property": "tier1",
            "obligations": 1,
            "manifest_sha256": self.digest,
        }
        self.export = dict(fields, status="PROVEN", alethe="VALID")
        self.replay = dict(fields, status="VALID")

    def test_replays_the_exported_manifest_and_returns_the_replay_report(self):
        responses = [json.dumps(self.export), json.dumps(self.replay)]
        with patch.object(evidence, "check", side_effect=responses) as check:
            result = evidence.independent("axiom", self.folder, "min", 1)
        self.assertEqual(result, self.replay)
        self.assertEqual(
            check.call_args_list,
            [
                call(
                    "axiom", "prove", "src/stdlib/std_math.ax", "--fn", "min",
                    "--alethe", self.bundle, "--json",
                ),
                call("axiom", "replay-proof", self.bundle, "--digest", self.digest, "--json"),
            ],
        )

    def assert_rejected(self, export, replay, calls):
        responses = [json.dumps(export), json.dumps(replay)]
        with patch.object(evidence, "check", side_effect=responses) as check:
            with self.assertRaises(ValueError):
                evidence.independent("axiom", self.folder, "min", 1)
        self.assertEqual(check.call_count, calls)

    def test_rejects_mismatched_export_or_replay(self):
        for field, value in (
            ("status", "FAILED"),
            ("function", "max"),
            ("property", "tier2"),
            ("obligations", 2),
            ("obligations", True),
            ("manifest_sha256", "0" * 64),
        ):
            with self.subTest(stage="export", field=field, value=value):
                self.assert_rejected({**self.export, field: value}, self.replay, 1)
            with self.subTest(stage="replay", field=field, value=value):
                self.assert_rejected(self.export, {**self.replay, field: value}, 2)

    def test_rejects_unvalidated_alethe_before_replay(self):
        self.assert_rejected(dict(self.export, alethe="INVALID"), self.replay, 1)

    def test_matching_reports_for_another_source_are_rejected_before_replay(self):
        self.write_manifest(b"another version of std_math")
        self.assert_rejected(self.export, self.replay, 1)


if __name__ == "__main__":
    unittest.main()
