import unittest

from ini import parse


class TestIni(unittest.TestCase):
    def test_sections_and_keys(self):
        doc = parse("[server]\nhost = example.com\nport = 8080\n")
        self.assertEqual(doc["server"], {"host": "example.com", "port": "8080"})

    def test_default_section(self):
        doc = parse("name = app\n")
        self.assertEqual(doc[""], {"name": "app"})

    def test_inline_comments_are_stripped(self):
        doc = parse("[a]\nk = v  # the real comment\n")
        self.assertEqual(doc["a"]["k"], "v")

    def test_semicolon_comments_too(self):
        doc = parse("[a]\nk = v ; note\n")
        self.assertEqual(doc["a"]["k"], "v")

    def test_hash_inside_quotes_is_kept(self):
        doc = parse('[a]\ncolor = "#fff" # fallback\n')
        self.assertEqual(doc["a"]["color"], "#fff")

    def test_values_keep_inner_equals(self):
        doc = parse("[a]\nexpr = x=y\n")
        self.assertEqual(doc["a"]["expr"], "x=y")

    def test_quoted_values_keep_spaces(self):
        doc = parse('[a]\ngreeting = " hi there "\n')
        self.assertEqual(doc["a"]["greeting"], " hi there ")

    def test_blank_and_comment_only_file(self):
        self.assertEqual(parse("# nothing\n\n"), {"": {}})


if __name__ == "__main__":
    unittest.main()
