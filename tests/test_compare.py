import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent.parent / "scripts"))
import compare as c


class Metrics(unittest.TestCase):
    def test_uzbek_scripts_are_equal(self):
        want = c.words("Oʻzbekiston choy, shahar va yer togʻ", "uz")
        self.assertEqual(c.words("Ўзбекистон чой шаҳар ва ер тоғ", "uz"), want)
        self.assertEqual(c.words("Özbekiston çoy şahar va yer toğ.", "uz"), want)
        self.assertEqual(c.words("O'zbekiston choy shahar va yer tog'", "uz"), want)

    def test_russian(self):
        self.assertEqual(c.words("Ещё раз: «да»!", "ru"), ["еще", "раз", "да"])

    def test_wer(self):
        self.assertEqual(c.distance("a b c d".split(), "a x c".split()), 2)
        self.assertEqual(c.wer([(1, 4), (0, 6)]), 10)
        self.assertIsNone(c.wer([]))

    def test_lost_start(self):
        ref = "это выглядело так что же я".split()
        self.assertTrue(c.lost_start(ref, "так что же я".split()))
        self.assertFalse(c.lost_start(ref, ref))
        self.assertFalse(c.lost_start(ref, "эта выглядело так что".split()))

    def test_bootstrap(self):
        lo, hi = c.bootstrap([(5, 10)] * 10, [(1, 10)] * 10)
        self.assertAlmostEqual(lo, -40)
        self.assertAlmostEqual(hi, -40)

    def test_endpoint(self):
        for u in ("http://h:1", "http://h:1/", "http://h:1/v1", "http://h:1/v1/audio/transcriptions"):
            self.assertEqual(c.endpoint(u), "http://h:1/v1/audio/transcriptions")


if __name__ == "__main__":
    unittest.main()
