import unittest

from ledger import open_db, totals_by_account, balance, account_names_with_entries


class TestLedger(unittest.TestCase):
    def setUp(self):
        self.db = open_db()
        self.db.execute("INSERT INTO accounts(name) VALUES('cash'), ('savings'), ('empty')")
        self.db.executemany(
            "INSERT INTO entries(account, amount, memo) VALUES(?,?,?)",
            [(1, 100, "pay"), (1, -40, "fee"), (2, 500, "dep"), (2, 500, "dep2")],
        )

    def test_totals(self):
        self.assertEqual(totals_by_account(self.db), {"cash": 60, "savings": 1000})

    def test_accounts_without_entries_report_zero(self):
        totals = totals_by_account(self.db)
        self.assertEqual(totals.get("empty"), 0)

    def test_balance(self):
        self.assertEqual(balance(self.db, 1), 60)
        self.assertEqual(balance(self.db, 3), 0)

    def test_names_with_entries_no_duplicates(self):
        self.assertEqual(account_names_with_entries(self.db), ["cash", "savings"])


if __name__ == "__main__":
    unittest.main()
