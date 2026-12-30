import unittest

if __package__:
    from .evidence import grade
else:
    from evidence import grade


PROVEN = {"status": "PROVEN", "obligations_checked": 2, "obligations_proven": 2}


def strength(*outcomes):
    return {
        "vacuous": False,
        "warning": None,
        "truncated": False,
        "mutants": [{"outcome": outcome} for outcome in outcomes],
    }


class EvidenceTests(unittest.TestCase):
    def test_strength_cannot_upgrade_an_incomplete_proof(self):
        for changes in (
            {"status": "FALLBACK_SIM"},
            {"status": "UNCHECKED"},
            {"obligations_checked": 0, "obligations_proven": 0},
            {"obligations_proven": 1},
            {"obligations_proven": 3},
        ):
            with self.subTest(changes=changes):
                verification = {**PROVEN, **changes}
                self.assertEqual(grade(verification, None), "L2")
                self.assertEqual(grade(verification, strength("rejected_by_ensures")), "L2")

    def test_complete_proof_without_strength_is_l3(self):
        for count in (1, 2):
            with self.subTest(count=count):
                proof = dict(PROVEN, obligations_checked=count, obligations_proven=count)
                self.assertEqual(grade(proof, None), "L3")

    def test_vacuity_warnings_and_truncation_prevent_l4(self):
        for changes in (
            {"vacuous": True},
            {"vacuous": None},
            {"warning": "WEAK_OR_VACUOUS_ENSURES"},
            {"truncated": True},
        ):
            with self.subTest(changes=changes):
                report = {**strength("rejected_by_ensures"), **changes}
                self.assertEqual(grade(PROVEN, report), "L3")

    def test_l4_requires_an_ensures_rejection_and_no_unresolved_mutants(self):
        for outcomes in (
            (),
            ("equivalent", "rejected_by_safety"),
            ("rejected_by_ensures", "survived"),
            ("rejected_by_ensures", "inconclusive"),
            ("rejected_by_ensures", "unknown"),
        ):
            with self.subTest(outcomes=outcomes):
                self.assertEqual(grade(PROVEN, strength(*outcomes)), "L3")

    def test_complete_mutation_evidence_stops_at_l4_without_an_external_checker(self):
        for outcomes in (
            ("rejected_by_ensures",),
            ("equivalent", "rejected_by_safety", "rejected_by_ensures"),
        ):
            with self.subTest(outcomes=outcomes):
                self.assertEqual(grade(PROVEN, strength(*outcomes)), "L4")


if __name__ == "__main__":
    unittest.main()
