import unittest

from gpu_crossover import crossovers


def measurements(size, warm, device="metal"):
    return [dict(kernel="light", rows=size, requested="cpu", device="cpu", first_us=10, warm_us=10),
            dict(kernel="light", rows=size, requested="metal", device=device, first_us=20, warm_us=warm)]


class CrossoverTests(unittest.TestCase):
    def test_startup_cost_changes_batch_decision(self):
        rows = measurements(8, 9) + measurements(32, 3) + measurements(16, 4)
        self.assertEqual(crossovers(rows, 3)["light"], dict(first=None, warm=8, batch=16))

    def test_fallback_tie_and_duplicates_cannot_establish_a_threshold(self):
        for middle in [measurements(16, 1, "cpu"), measurements(16, 10), measurements(16, 12)]:
            rows = measurements(8, 1) + middle + measurements(32, 1) * 2
            self.assertIsNone(crossovers(rows, 3)["light"]["warm"])
