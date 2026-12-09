import argparse
import unittest
from unittest.mock import patch

from owner_namespace_http import call_fixture, loopback_port


class LoopbackOriginTest(unittest.TestCase):
    def test_accepts_fixture_origin_with_optional_trailing_slash(self):
        for suffix in ("", "/"):
            with self.subTest(suffix=suffix):
                self.assertEqual(
                    loopback_port(f"http://127.0.0.1:8765{suffix}"),
                    8765,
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
                    loopback_port(url)


    @patch("owner_namespace_http.http.client.HTTPConnection")
    def test_posts_json_directly_to_local_fixture(self, connect):
        connection = connect.return_value
        response = connection.getresponse.return_value.__enter__.return_value
        response.status = 200
        response.read.return_value = b'{"ok": true}'
        self.assertEqual(call_fixture(8765, "get_conversation", {"id": 1}), {"ok": True})
        connect.assert_called_once_with("127.0.0.1", 8765, timeout=20)
        connection.request.assert_called_once_with(
            "POST", "/get_conversation", b'{"id": 1}',
            {"Content-Type": "application/json"},
        )
        connection.close.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
