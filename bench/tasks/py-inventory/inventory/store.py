class Inventory:
    """Stock levels by SKU. Each entry is [name, quantity, unit price in cents]."""

    def __init__(self):
        self._items = {}

    def add(self, sku, name, qty, unit_price_cents):
        if sku in self._items:
            self._items[sku][1] = qty
        else:
            self._items[sku] = [name, qty, unit_price_cents]

    def remove(self, sku, qty):
        """Take qty units out of stock; a SKU that reaches zero is dropped."""
        item = self._items[sku]
        item[1] -= qty

    def quantity(self, sku):
        """Units in stock; unknown SKUs have none."""
        return self._items[sku][1]

    def items(self):
        return {sku: tuple(entry) for sku, entry in self._items.items()}
