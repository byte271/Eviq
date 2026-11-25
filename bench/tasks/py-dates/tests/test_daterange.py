import unittest
from datetime import date

from daterange import dates_between, weekdays_between, month_starts, parse_iso


class TestDates(unittest.TestCase):
    def test_inclusive_end(self):
        ds = dates_between(date(2024, 1, 1), date(2024, 1, 3))
        self.assertEqual(ds, [date(2024, 1, 1), date(2024, 1, 2), date(2024, 1, 3)])

    def test_single_day(self):
        self.assertEqual(dates_between(date(2024, 5, 5), date(2024, 5, 5)), [date(2024, 5, 5)])

    def test_weekdays(self):
        ws = weekdays_between(date(2024, 1, 5), date(2024, 1, 8))  # Fri..Mon
        self.assertEqual(ws, [date(2024, 1, 5), date(2024, 1, 8)])

    def test_month_starts(self):
        ms = month_starts(date(2024, 1, 15), date(2024, 4, 1))
        self.assertEqual(ms, [date(2024, 2, 1), date(2024, 3, 1), date(2024, 4, 1)])

    def test_cross_year(self):
        ds = dates_between(date(2023, 12, 31), date(2024, 1, 1))
        self.assertEqual(ds, [date(2023, 12, 31), date(2024, 1, 1)])

    def test_parse_iso(self):
        self.assertEqual(parse_iso("2024-02-29"), date(2024, 2, 29))


if __name__ == "__main__":
    unittest.main()
