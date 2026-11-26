import unittest

from inventory import Inventory
from inventory.money import format_cents
from inventory.report import low_stock, summary, total_value_cents


class TestInventory(unittest.TestCase):
    def setUp(self):
        self.inv = Inventory()
        self.inv.add("B2", "bolt", 2, 25)
        self.inv.add("A1", "anchor", 10, 1999)

    def test_adding_twice_accumulates(self):
        self.inv.add("B2", "bolt", 3, 25)
        self.assertEqual(self.inv.quantity("B2"), 5)

    def test_unknown_sku_has_zero(self):
        self.assertEqual(self.inv.quantity("Z9"), 0)

    def test_removing_too_many_raises_and_keeps_stock(self):
        with self.assertRaises(ValueError):
            self.inv.remove("B2", 3)
        self.assertEqual(self.inv.quantity("B2"), 2)

    def test_removing_to_zero_drops_the_sku(self):
        self.inv.remove("B2", 2)
        self.assertNotIn("B2", self.inv.items())

    def test_low_stock_includes_the_threshold(self):
        self.assertEqual(low_stock(self.inv, 2), ["B2"])

    def test_money_format(self):
        self.assertEqual(format_cents(123450), "$1,234.50")
        self.assertEqual(format_cents(5), "$0.05")

    def test_total_and_summary(self):
        self.assertEqual(total_value_cents(self.inv), 20040)
        self.assertEqual(summary(self.inv), "A1 anchor x10 @ $19.99\nB2 bolt x2 @ $0.25\ntotal $200.40")


if __name__ == "__main__":
    unittest.main()
