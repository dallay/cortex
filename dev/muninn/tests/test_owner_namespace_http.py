import argparse
import unittest

from owner_namespace_http import loopback_origin


class LoopbackOriginTest(unittest.TestCase):
    def test_accepts_fixture_origin_with_optional_trailing_slash(self):
        for suffix in ("", "/"):
            with self.subTest(suffix=suffix):
                self.assertEqual(
                    loopback_origin(f"http://127.0.0.1:8765{suffix}"),
                    "http://127.0.0.1:8765",
                )

    def test_requires_an_explicit_valid_port_and_bare_origin(self):
        for url in (
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:8765/api",
        ):
            with self.subTest(url=url):
                with self.assertRaises(argparse.ArgumentTypeError):
                    loopback_origin(url)


if __name__ == "__main__":
    unittest.main()
