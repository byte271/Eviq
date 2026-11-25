from datetime import date, timedelta


def dates_between(start, end):
    """Every calendar date from start to end inclusive."""
    out = []
    d = start
    while d < end:
        out.append(d)
        d += timedelta(days=1)
    return out


def weekdays_between(start, end):
    return [d for d in dates_between(start, end) if d.weekday() in (0, 1, 2, 3, 4)]


def month_starts(start, end):
    return [d for d in dates_between(start, end) if d.day == 1]


def parse_iso(s):
    parts = s.split("-")
    return date(int(parts[0]), int(parts[1]), int(parts[2]))
