import unittest

from cache import LRUCache


class TestLRU(unittest.TestCase):
    def test_evicts_oldest(self):
        c = LRUCache(2)
        c.put("a", 1)
        c.put("b", 2)
        c.put("c", 3)
        self.assertEqual(c.get("a"), None)
        self.assertEqual(c.get("b"), 2)
        self.assertEqual(c.get("c"), 3)
        self.assertEqual(len(c), 2)

    def test_get_refreshes_recency(self):
        c = LRUCache(2)
        c.put("a", 1)
        c.put("b", 2)
        c.get("a")  # a becomes newest
        c.put("c", 3)  # must evict b, not a
        self.assertEqual(c.get("a"), 1)
        self.assertEqual(c.get("b"), None)

    def test_update_does_not_evict(self):
        c = LRUCache(2)
        c.put("a", 1)
        c.put("b", 2)
        c.put("a", 9)
        self.assertEqual(len(c), 2)
        self.assertEqual(c.get("a"), 9)
        self.assertEqual(c.keys_oldest_first(), ["b", "a"])

    def test_insert_over_full_capacity_keeps_latest(self):
        c = LRUCache(1)
        c.put("a", 1)
        c.put("b", 2)
        self.assertEqual(c.get("b"), 2)
        self.assertEqual(len(c), 1)

    def test_delete(self):
        c = LRUCache(3)
        c.put("a", 1)
        c.delete("a")
        self.assertEqual(len(c), 0)
        self.assertEqual(c.keys_oldest_first(), [])


if __name__ == "__main__":
    unittest.main()
