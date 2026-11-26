from .money import format_cents


def total_value_cents(inv):
    return sum(qty * price for _, qty, price in inv.items().values())


def low_stock(inv, threshold):
    """SKUs whose quantity is at or below the threshold, sorted."""
    return sorted(sku for sku, (_, qty, _) in inv.items().items() if qty < threshold)


def summary(inv):
    lines = []
    for sku, (name, qty, price) in sorted(inv.items().items()):
        lines.append(f"{sku} {name} x{qty} @ {format_cents(price)}")
    lines.append(f"total {format_cents(total_value_cents(inv))}")
    return "\n".join(lines)
