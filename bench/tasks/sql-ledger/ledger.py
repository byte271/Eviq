import sqlite3

SCHEMA = """
CREATE TABLE accounts(id INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE entries(id INTEGER PRIMARY KEY, account INTEGER, amount INTEGER, memo TEXT);
"""


def open_db(path=":memory:"):
    db = sqlite3.connect(path)
    db.executescript(SCHEMA)
    return db


def totals_by_account(db):
    """Total amount per account name."""
    rows = db.execute(
        "SELECT a.name, SUM(e.amount) FROM accounts a "
        "JOIN entries e ON e.account = a.id GROUP BY a.name"
    ).fetchall()
    return dict(rows)


def balance(db, account_id):
    rows = db.execute("SELECT amount FROM entries WHERE account = ?", (account_id,)).fetchall()
    return sum(r[0] for r in rows)


def account_names_with_entries(db):
    rows = db.execute("SELECT a.name FROM accounts a JOIN entries e ON e.account = a.id").fetchall()
    return sorted({r[0] for r in rows})
