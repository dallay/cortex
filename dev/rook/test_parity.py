import unittest
from email.message import Message
from unittest.mock import patch

from parity import (
    capture,
    compare_snapshots,
    normalize_json,
    parse_sse_events,
    redact_json,
    require_loopback_base_url,
    validate_inventory,
)


class ParityComparisonTests(unittest.TestCase):
    def setUp(self):
        self.cases = [
            {
                "id": "status",
                "bodyKind": "json",
                "compareHeaders": ["content-type"],
            }
        ]
        self.expected = {
            "results": [
                {
                    "id": "status",
                    "status": 200,
                    "headers": {"content-type": ["application/json"]},
                    "body": {"kind": "json", "value": {"ready": True}},
                }
            ]
        }

    def test_detects_status_change(self):
        actual = {
            "results": [
                {
                    **self.expected["results"][0],
                    "status": 503,
                }
            ]
        }

        differences = compare_snapshots(self.expected, actual, self.cases)

        self.assertIn("status: status esperado 200, obtenido 503", differences)

    def test_detects_header_change(self):
        actual = {
            "results": [
                {
                    **self.expected["results"][0],
                    "headers": {"content-type": ["text/html"]},
                }
            ]
        }

        differences = compare_snapshots(self.expected, actual, self.cases)

        self.assertIn("status: cambió el header content-type", differences)

    def test_ignores_only_declared_json_pointer(self):
        actual = {
            "results": [
                {
                    **self.expected["results"][0],
                    "body": {
                        "kind": "json",
                        "value": {"ready": True, "generatedAt": "later"},
                    },
                }
            ]
        }
        expected = {
            "results": [
                {
                    **self.expected["results"][0],
                    "body": {
                        "kind": "json",
                        "value": {"ready": True, "generatedAt": "earlier"},
                    },
                }
            ]
        }
        self.cases[0]["ignoreJsonPaths"] = ["/generatedAt"]

        self.assertEqual(compare_snapshots(expected, actual, self.cases), [])
        actual["results"][0]["body"]["value"]["ready"] = False
        self.assertIn(
            "status: cambió el cuerpo JSON",
            compare_snapshots(expected, actual, self.cases),
        )

    def test_detects_sse_event_reordering(self):
        cases = [{"id": "stream", "compareBody": True}]
        expected = {
            "results": [
                {
                    "id": "stream",
                    "status": 200,
                    "body": {
                        "kind": "sse",
                        "events": parse_sse_events(
                            'event: delta\ndata: {"index":1}\n\n'
                            'event: done\ndata: [DONE]\n\n'
                        ),
                    },
                }
            ]
        }
        actual = {
            "results": [
                {
                    "id": "stream",
                    "status": 200,
                    "body": {
                        "kind": "sse",
                        "events": parse_sse_events(
                            'event: done\ndata: [DONE]\n\n'
                            'event: delta\ndata: {"index":1}\n\n'
                        ),
                    },
                }
            ]
        }

        differences = compare_snapshots(expected, actual, cases)

        self.assertIn("stream: cambió el contenido u orden de eventos SSE", differences)

    def test_ignores_only_declared_dynamic_fields_in_sse_json_data(self):
        cases = [{"id": "stream", "compareBody": True, "ignoreSseJsonPaths": ["/created"]}]
        expected = {
            "results": [
                {
                    "id": "stream",
                    "status": 200,
                    "body": {
                        "kind": "sse",
                        "events": parse_sse_events(
                            'data: {"id":"stable","created":100}\n\n'
                            'data: [DONE]\n\n'
                        ),
                    },
                }
            ]
        }
        actual = {
            "results": [
                {
                    "id": "stream",
                    "status": 200,
                    "body": {
                        "kind": "sse",
                        "events": parse_sse_events(
                            'data: {"id":"stable","created":200}\n\n'
                            'data: [DONE]\n\n'
                        ),
                    },
                }
            ]
        }

        self.assertEqual(compare_snapshots(expected, actual, cases), [])
        actual["results"][0]["body"]["events"][0]["data"]["id"] = "changed"
        self.assertIn(
            "stream: cambió el contenido u orden de eventos SSE",
            compare_snapshots(expected, actual, cases),
        )

    def test_detects_upstream_request_and_persisted_outcome_changes(self):
        expected = {
            "results": [],
            "evidence": {
                "upstreamRequests": [
                    {"caseId": "json", "method": "POST", "path": "/v1/chat/completions"}
                ],
                "usageHistory": [{"caseId": "json", "status": "success"}],
            },
        }
        actual = {
            "results": [],
            "evidence": {
                "upstreamRequests": [
                    {"caseId": "json", "method": "POST", "path": "/v1/chat/completions"}
                ],
                "usageHistory": [{"caseId": "json", "status": "failure"}],
            },
        }

        differences = compare_snapshots(expected, actual, [])

        self.assertIn("evidence: cambió la captura upstream o el resultado persistido", differences)

    def test_accepts_only_exact_inventory_differences(self):
        cases = [{"id": "unknown-api", "compareHeaders": ["content-type"], "compareBody": False}]
        expected = {
            "results": [
                {
                    "id": "unknown-api",
                    "status": 200,
                    "headers": {"content-type": ["text/html"]},
                    "body": {"kind": "omitted"},
                }
            ]
        }
        actual = {
            "results": [
                {
                    "id": "unknown-api",
                    "status": 404,
                    "headers": {"content-type": ["text/html; charset=utf-8"]},
                    "body": {"kind": "omitted"},
                }
            ]
        }
        accepted = [
            {
                "caseId": "unknown-api",
                "field": "status",
                "baseline": 200,
                "candidate": 404,
                "reason": "R02 requires an API 404 instead of SPA fallback.",
            },
            {
                "caseId": "unknown-api",
                "field": "headers.content-type",
                "baseline": ["text/html"],
                "candidate": ["text/html; charset=utf-8"],
                "reason": "The accepted 404 response is generated by Laravel.",
            },
        ]

        self.assertEqual(compare_snapshots(expected, actual, cases, accepted), [])
        actual["results"][0]["status"] = 418
        self.assertIn(
            "unknown-api: status esperado 200, obtenido 418",
            compare_snapshots(expected, actual, cases, accepted),
        )

    def test_inventory_requires_a_reason_and_known_case_for_accepted_difference(self):
        inventory = {
            "routes": [],
            "dashboardRoutes": [],
            "initialCases": [{"id": "known", "status": "baseline-captured"}],
            "acceptedDifferences": [
                {
                    "caseId": "unknown",
                    "field": "status",
                    "baseline": 200,
                    "candidate": 404,
                    "reason": "",
                }
            ],
        }

        errors = validate_inventory(inventory, [{"id": "known"}])

        self.assertTrue(any("unknown case" in error for error in errors))
        self.assertTrue(any("reason" in error for error in errors))

    def test_sse_parser_preserves_event_order_and_json_data(self):
        events = parse_sse_events(
            'event: delta\ndata: {"text":"hola"}\r\n\r\n'
            'data: [DONE]\r\n\r\n'
        )

        self.assertEqual(events[0], {"event": "delta", "data": {"text": "hola"}})
        self.assertEqual(events[1], {"data": "[DONE]"})

    def test_redacts_sensitive_json_pointer(self):
        captured = redact_json({"key": {"token": "synthetic-key"}}, ["/key/token"])

        self.assertEqual(captured, {"key": {"token": "<redacted>"}})

    def test_normalizes_declared_dynamic_fields_without_mutation(self):
        source = {"items": [{"id": "random", "name": "fixture"}]}

        normalized = normalize_json(source, ["/items/0/id"])

        self.assertEqual(normalized, {"items": [{"id": "<dynamic>", "name": "fixture"}]})
        self.assertEqual(source["items"][0]["id"], "random")

    def test_rejects_non_loopback_base_url(self):
        with self.assertRaises(ValueError):
            require_loopback_base_url("http://example.invalid:3773")

    def test_requires_explicit_loopback_port_and_no_userinfo(self):
        with self.assertRaises(ValueError):
            require_loopback_base_url("http://127.0.0.1")
        with self.assertRaises(ValueError):
            require_loopback_base_url("http://user:pass@127.0.0.1:3773")

    def test_capture_redacts_json_without_persisting_raw_body_hash_or_size(self):
        class FakeResponse:
            status = 200

            def __init__(self):
                self.headers = Message()
                self.headers["Content-Type"] = "application/json"

            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def read(self, _limit):
                return b'{"apiKey":"synthetic-secret"}'

        class FakeOpener:
            def open(self, request, timeout):
                self.request = request
                self.timeout = timeout
                return FakeResponse()

        opener = FakeOpener()
        case = {
            "id": "redacted-response",
            "path": "/api/keys",
            "captureBody": True,
            "bodyKind": "json",
            "redactJsonPaths": ["/apiKey"],
        }
        with patch("parity.build_opener", return_value=opener):
            snapshot = capture("http://127.0.0.1:3773", [case])

        serialized = str(snapshot)
        result = snapshot["results"][0]
        self.assertEqual(opener.request.get_header("Host"), "localhost")
        self.assertNotIn("synthetic-secret", serialized)
        self.assertNotIn("bodySha256", result)
        self.assertNotIn("bodyBytes", result)
        self.assertEqual(result["body"]["value"], {"apiKey": "<redacted>"})

    def test_omitted_body_comparison_requires_explicit_hash(self):
        cases = [{"id": "omitted", "compareBody": True}]
        snapshot = {
            "results": [{"id": "omitted", "status": 200, "body": {"kind": "omitted"}}]
        }

        differences = compare_snapshots(snapshot, snapshot, cases)

        self.assertIn("omitted: falta un hash de cuerpo autorizado explícitamente", differences)

    def test_inventory_gate_rejects_missing_cases_unexpected_ids_and_exclusions(self):
        inventory = {
            "routes": [{"id": "health", "operations": [{"method": "GET", "path": "/health"}]}],
            "dashboardRoutes": [{"path": "/"}],
            "initialCases": [
                {"id": "health", "status": "baseline-captured"},
                {"id": "not-captured", "status": "baseline-captured"},
            ],
            "unreviewedExclusions": ["legacy-route"],
        }

        errors = validate_inventory(inventory, [{"id": "health"}, {"id": "unexpected"}])

        self.assertIn("probes.json: id no registrado en parity.json: unexpected", errors)
        self.assertIn("probes.json: falta el caso baseline-captured not-captured", errors)
        self.assertIn("parity.json: exclusión sin revisar legacy-route", errors)


if __name__ == "__main__":
    unittest.main()