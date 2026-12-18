import json
import unittest
from email.message import Message
from pathlib import Path
from urllib.request import ProxyHandler, Request, build_opener

from capture_gateway import (
    AdminSession,
    ScriptedUpstream,
    SETUP_TOKEN,
    _clean_process_environment,
    _load_cases,
)


class CaptureGatewayEnvironmentTests(unittest.TestCase):
    def test_scripted_sse_usage_chunk_matches_captured_chat_contract(self):
        upstream = ScriptedUpstream()
        opener = build_opener(ProxyHandler({}))
        request = Request(
            f"{upstream.base_url}/chat/completions",
            data=json.dumps(
                {"messages": [{"role": "user", "content": "parity-sse"}]}
            ).encode(),
            headers={"Content-Type": "application/json"},
        )

        try:
            body = opener.open(request).read().decode()
        finally:
            upstream.close()

        events = [
            line.removeprefix("data: ")
            for line in body.splitlines()
            if line.startswith("data: ")
        ]
        data = [json.loads(event) for event in events if event != "[DONE]"]

        self.assertEqual(
            data[-1]["choices"],
            [{"index": 0, "delta": {}, "finish_reason": None}],
        )
        self.assertEqual(
            data[-1]["usage"],
            {"prompt_tokens": 4, "completion_tokens": 1, "total_tokens": 5},
        )

    def test_gateway_probe_catalog_includes_responses_contract_cases(self):
        probe_path = (
            Path(__file__).resolve().parents[2]
            / "docs/rook/migration/probes.json"
        )

        case_ids = {case["id"] for case in _load_cases(probe_path)}

        self.assertTrue(
            {
                "R01-C02-MISSING-API-KEY-RESPONSES",
                "R01-C07-RESPONSES-JSON",
                "R01-C07-RESPONSES-SSE",
            }.issubset(case_ids)
        )

    def test_gateway_probe_catalog_includes_anthropic_messages_contract_cases(self):
        probe_path = (
            Path(__file__).resolve().parents[2]
            / "docs/rook/migration/probes.json"
        )

        case_ids = {case["id"] for case in _load_cases(probe_path)}

        self.assertTrue(
            {
                "R01-C02-MISSING-API-KEY-MESSAGES",
                "R01-C08-MESSAGES-JSON",
                "R01-C08-MESSAGES-SSE",
            }.issubset(case_ids)
        )

    def test_child_environment_drops_credentials_proxies_and_external_config(self):
        source = {
            "HOME": "/protected/home",
            "PATH": "/usr/bin",
            "OPENAI_API_KEY": "synthetic-parent-secret",
            "OPENAI_BASE_URL": "https://provider.invalid/v1",
            "AWS_SECRET_ACCESS_KEY": "synthetic-parent-secret",
            "API_KEY_HASH_SECRET": "synthetic-parent-secret",
            "HTTPS_PROXY": "http://proxy.invalid:8080",
            "ROOK_CONFIG": "/protected/rook.toml",
            "ROOK_DB_PATH": "/protected/rook.db",
            "ROOK_ENCRYPTION_KEY": "synthetic-parent-secret",
            "ROOK_SETUP_TOKEN": "parent-setup-token",
        }

        child = _clean_process_environment(source)

        self.assertEqual(child["HOME"], source["HOME"])
        self.assertEqual(child["PATH"], source["PATH"])
        self.assertEqual(child["ROOK_SETUP_TOKEN"], SETUP_TOKEN)
        self.assertEqual(child["NO_PROXY"], "127.0.0.1,localhost,::1")
        self.assertNotIn("OPENAI_API_KEY", child)
        self.assertNotIn("OPENAI_BASE_URL", child)
        self.assertNotIn("AWS_SECRET_ACCESS_KEY", child)
        self.assertNotIn("API_KEY_HASH_SECRET", child)
        self.assertNotIn("HTTPS_PROXY", child)
        self.assertNotIn("ROOK_CONFIG", child)
        self.assertNotIn("ROOK_DB_PATH", child)
        self.assertNotIn("ROOK_ENCRYPTION_KEY", child)

    def test_admin_session_uses_localhost_host_header(self):
        class FakeResponse:
            status = 200

            def __init__(self):
                self.headers = Message()

            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def read(self, _limit):
                return b"{}"

        class FakeOpener:
            def open(self, request, timeout):
                self.request = request
                return FakeResponse()

        session = AdminSession("http://127.0.0.1:3773")
        opener = FakeOpener()
        session.opener = opener

        session.request("GET", "/health")

        self.assertEqual(opener.request.get_header("Host"), "localhost")


if __name__ == "__main__":
    unittest.main()