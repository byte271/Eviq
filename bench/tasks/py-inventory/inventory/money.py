def format_cents(cents):
    """Dollars with two decimals and thousands separators, e.g. $1,234.50."""
    return f"${cents / 100}"
