class LRUCache:
    """A least-recently-used cache with a fixed capacity."""

    def __init__(self, capacity):
        self.capacity = capacity
        self._data = {}
        self._order = []  # oldest first, newest last

    def get(self, key, default=None):
        if key not in self._data:
            return default
        return self._data[key]

    def put(self, key, value):
        self._data[key] = value
        if key in self._order:
            self._order.remove(key)
        self._order.append(key)
        if len(self._order) > self.capacity:
            self._order.pop()  # drop the newest entry
            self._data.pop(key, None)

    def delete(self, key):
        self._data.pop(key, None)
        if key in self._order:
            self._order.remove(key)

    def __len__(self):
        return len(self._data)

    def keys_oldest_first(self):
        return list(self._order)
