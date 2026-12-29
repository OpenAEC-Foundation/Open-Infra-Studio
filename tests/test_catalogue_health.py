import sys
import unittest
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import check_map_services as health


class CatalogueHealthTest(unittest.TestCase):
    def test_only_consecutive_weeks_can_put_a_source_on_the_issue(self):
        def run(day, status, previous=None):
            rows = [dict(id="map/a", name="One | map", status=status, reason="HTTP 500")]
            return health.compare(rows, day, previous)

        first = run(date(2026, 12, 30), "failed")
        for day in (date(2026, 12, 31), date(2027, 1, 13)):
            self.assertFalse(health.report(run(day, "failed", first))[1])
        for status in ("refused", "works", "empty", "skipped"):
            interruption = run(date(2027, 1, 6), status, first)
            self.assertFalse(health.report(interruption)[1])
            self.assertFalse(health.report(run(date(2027, 1, 13), "failed", interruption))[1])
        second = run(date(2027, 1, 6), "different", first)
        third = run(date(2027, 1, 13), "different", second)
        self.assertEqual(health.report(third)[1][0]["since"], "2026-12-30")
        self.assertIn(r"One \| map", health.report(second)[0])
        for gap in (None, "skipped", "empty", "refused"):
            prior = second
            if gap:
                prior = run(date(2027, 1, 13), gap, second)
                self.assertEqual(health.report(prior)[1][0]["since"], "2026-12-30")
            later = run(date(2027, 1, 20), "failed", prior)
            self.assertEqual(health.report(later)[1][0]["since"], "2026-12-30")
            self.assertFalse(health.report(run(date(2027, 1, 27), "works", later))[1])
