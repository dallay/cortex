#!/usr/bin/env python3
"""Capture Rook gateway behavior twice with isolated stores and a loopback mock."""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener

from parity import capture, compare_snapshots

SETUP_TOKEN = "rook-parity-setup-token"
ADMIN_PASSWORD = "Rook-Parity-Admin-2026!"
PROVIDER_API_KEY = "rook-parity-provider-key"
CLIENT_API_KEY_ENV = "ROOK_PARITY_CLIENT_API_KEY"
JSON_CASE = "R01-C03-JSON"
SSE_CASE = "R01-C04-SSE"
FAILURE_CASE = "R01-C05-PROVIDER-FAILURE"
RESPONSES_JSON_CASE = "R01-C07-RESPONSES-JSON"
RESPONSES_SSE_CASE = "R01-C07-RESPONSES-SSE"
MESSAGES_JSON_CASE = "R01-C08-MESSAGES-JSON"
MESSAGES_SSE_CASE = "R01-C08-MESSAGES-SSE"
PROCESS_ENVIRONMENT_KEYS = (
    "HOME",
    "PATH",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
)


class ScriptedUpstream:
    def __init__(self) -> None:
        self.requests: list[dict] = []
        self.lock = threading.Lock()
        owner = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                if length > 1_048_576:
                    self.send_error(413)
                    return
                try:
                    body = json.loads(self.rfile.read(length))
                except (json.JSONDecodeError, UnicodeDecodeError):
                    self.send_error(400)
                    return
                if not isinstance(body, dict):
                    self.send_error(400)
                    return

                messages = body.get("messages", [])
                if not isinstance(messages, list) or not messages or not isinstance(messages[-1], dict):
                    self.send_error(400)
                    return
                content = messages[-1].get("content", "")
                case_id = {
                    "parity-json": JSON_CASE,
                    "parity-sse": SSE_CASE,
                    "parity-failure": FAILURE_CASE,
                    "parity-responses-json": RESPONSES_JSON_CASE,
                    "parity-responses-sse": RESPONSES_SSE_CASE,
                    "parity-messages-json": MESSAGES_JSON_CASE,
                    "parity-messages-sse": MESSAGES_SSE_CASE,
                }.get(content) if isinstance(content, str) else None

                with owner.lock:
                    owner.requests.append(
                        {
                            "caseId": case_id or "unmatched",
                            "method": "POST",
                            "path": self.path,
                            "authorizationPresent": bool(self.headers.get("Authorization")),
                            "body": body if case_id else {},
                        }
                    )

                if case_id is None or self.path != "/v1/chat/completions":
                    self._respond(404, "application/json", b'{"error":"not_found"}')
                    return

                if case_id == FAILURE_CASE:
                    self._respond(
                        500,
                        "application/json",
                        json.dumps(
                            {
                                "error": {
                                    "message": "synthetic upstream failure",
                                    "type": "server_error",
                                }
                            }
                        ).encode(),
                    )
                elif case_id in {SSE_CASE, RESPONSES_SSE_CASE, MESSAGES_SSE_CASE}:
                    completion_tokens = {
                        SSE_CASE: 1,
                        RESPONSES_SSE_CASE: 4,
                        MESSAGES_SSE_CASE: 6,
                    }[case_id]
                    self._respond(
                        200,
                        "text/event-stream",
                        (
                            'data: {"id":"chatcmpl-parity-sse","object":"chat.completion.chunk",'
                            '"created":1700000000,"model":"gpt-4o","choices":[{"index":0,'
                            '"delta":{"content":"synthetic stream"},"finish_reason":null}]}\n\n'
                            'data: {"id":"chatcmpl-parity-sse","object":"chat.completion.chunk",'
                            '"created":1700000000,"model":"gpt-4o","choices":[{"index":0,'
                            '"delta":{},"finish_reason":"stop"}]}\n\n'
                            + "data: "
                            + json.dumps(
                                {
                                    "id": "chatcmpl-parity-sse",
                                    "object": "chat.completion.chunk",
                                    "created": 1700000000,
                                    "model": "gpt-4o",
                                    "choices": [
                                        {
                                            "index": 0,
                                            "delta": {},
                                            "finish_reason": None,
                                        }
                                    ],
                                    "usage": {
                                        "prompt_tokens": 4,
                                        "completion_tokens": completion_tokens,
                                        "total_tokens": 4 + completion_tokens,
                                    },
                                },
                                separators=(",", ":"),
                            )
                            + "\n\n"
                            + "data: [DONE]\n\n"
                        ).encode(),
                    )
                else:
                    prompt_tokens = {
                        JSON_CASE: 5,
                        RESPONSES_JSON_CASE: 6,
                        MESSAGES_JSON_CASE: 7,
                    }[case_id]
                    completion_tokens = {
                        JSON_CASE: 2,
                        RESPONSES_JSON_CASE: 3,
                        MESSAGES_JSON_CASE: 5,
                    }[case_id]
                    self._respond(
                        200,
                        "application/json",
                        json.dumps(
                            {
                                "id": "chatcmpl-parity-json",
                                "object": "chat.completion",
                                "created": 1700000000,
                                "model": "gpt-4o",
                                "choices": [
                                    {
                                        "index": 0,
                                        "message": {"role": "assistant", "content": "synthetic reply"},
                                        "finish_reason": "stop",
                                    }
                                ],
                                "usage": {
                                    "prompt_tokens": prompt_tokens,
                                    "completion_tokens": completion_tokens,
                                    "total_tokens": prompt_tokens + completion_tokens,
                                },
                            }
                        ).encode(),
                    )

            def _respond(self, status: int, content_type: str, body: bytes) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, _format: str, *_args) -> None:
                return

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base_url(self) -> str:
        host, port = self.server.server_address[:2]
        return f"http://{host}:{port}/v1"

    def captured_requests(self) -> list[dict]:
        with self.lock:
            return list(self.requests)

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


class AdminSession:
    def __init__(self, base_url: str) -> None:
        self.base_url = base_url
        self.opener = build_opener(ProxyHandler({}))
        self.cookies: dict[str, str] = {}
        self.csrf_token: str | None = None

    def request(self, method: str, path: str, payload: dict | None = None) -> tuple[int, dict, bytes]:
        headers = {"Accept": "application/json", "Host": "localhost"}
        if self.cookies:
            headers["Cookie"] = "; ".join(
                f"{name}={value}" for name, value in self.cookies.items()
            )
        if self.csrf_token:
            headers["X-CSRF-Token"] = self.csrf_token
        body = None
        if payload is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(payload).encode()

        request = Request(f"{self.base_url}{path}", data=body, headers=headers, method=method)
        try:
            response = self.opener.open(request, timeout=10)
        except HTTPError as error:
            response = error
        except (URLError, TimeoutError, OSError) as error:
            raise RuntimeError(f"HTTP {method} {path} failed: {type(error).__name__}") from error

        with response:
            response_body = response.read(1_048_577)
            if len(response_body) > 1_048_576:
                raise RuntimeError(f"HTTP {method} {path} exceeded the capture size limit")
            response_headers = dict(response.headers.items())
            for value in response.headers.get_all("Set-Cookie", []):
                cookie = value.split(";", 1)[0]
                name, separator, content = cookie.partition("=")
                if separator:
                    if content:
                        self.cookies[name] = content
                    else:
                        self.cookies.pop(name, None)
            rotated = response.headers.get("X-CSRF-Token")
            if rotated:
                self.csrf_token = rotated
            return response.status, response_headers, response_body

    def login_page(self) -> None:
        status, _headers, body = self.request("GET", "/login")
        if status != 200:
            raise RuntimeError(f"GET /login returned {status}")
        self.csrf_token = json.loads(body)["csrf_token"]

    def login(self) -> None:
        self.login_page()
        status, _headers, body = self.request(
            "POST", "/login", {"username": "admin", "password": ADMIN_PASSWORD}
        )
        if status != 200:
            raise RuntimeError(f"POST /login returned {status}")
        self.csrf_token = json.loads(body)["csrf_token"]
        if "auth_token" not in self.cookies:
            raise RuntimeError("POST /login did not set the session cookie")


def _free_loopback_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _render_config(config_dir: Path, port: int, grant: tuple[str, str] | None = None) -> str:
    lines = [
        "[[model_catalog]]",
        'provider_id = "openai"',
        'model_id = "gpt-4o"',
        "",
        "[model_catalog.capabilities]",
        'streaming = "supported"',
        "",
        "[[model_catalog]]",
        'provider_id = "openai"',
        'model_id = "gpt-4o-2024-05-13"',
        "",
        "[model_catalog.capabilities]",
        'streaming = "supported"',
        "",
        "[server]",
        'host = "127.0.0.1"',
        f"port = {port}",
        "",
        "[routing]",
        'strategy = "priority"',
        "",
        "[cache]",
        "enabled = false",
        "ttl_secs = 300",
        "",
        "[database]",
        f"db_path = {json.dumps(str(config_dir / 'rook.db'))}",
        "",
        "[provider_crud]",
        "enabled = true",
        "",
        "[model_aliases]",
        "enabled = true",
        "auto_seed = true",
        "",
        "[server.codex_accounts]",
        "enabled = false",
    ]
    if grant is not None:
        connection_id, origin = grant
        lines.extend(
            [
                "",
                "[[provider_endpoint_policy.grants]]",
                f"connection_id = {json.dumps(connection_id)}",
                f"allowed_origins = [{json.dumps(origin)}]",
            ]
        )
    return "\n".join(lines) + "\n"


def _clean_process_environment(source: dict[str, str] | None = None) -> dict[str, str]:
    parent = os.environ if source is None else source
    environment = {name: parent[name] for name in PROCESS_ENVIRONMENT_KEYS if name in parent}
    environment["NO_PROXY"] = "127.0.0.1,localhost,::1"
    environment["no_proxy"] = environment["NO_PROXY"]
    environment["ROOK_SETUP_TOKEN"] = SETUP_TOKEN
    return environment


def _start_rook(
    binary: Path, config_path: Path, port: int, log_path: Path
) -> subprocess.Popen:
    environment = _clean_process_environment()
    environment["ROOK_CONFIG"] = str(config_path)
    environment["RUST_LOG"] = "warn"
    with log_path.open("ab") as server_log:
        process = subprocess.Popen(
            [str(binary)],
            cwd=config_path.parent,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=server_log,
        )
    base_url = f"http://127.0.0.1:{port}"
    opener = build_opener(ProxyHandler({}))
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"Rook exited during startup with status {process.returncode}")
        try:
            request = Request(f"{base_url}/health", headers={"Host": "localhost"})
            response = opener.open(request, timeout=0.5)
            with response:
                if response.status == 200:
                    return process
        except (HTTPError, URLError, TimeoutError, OSError):
            time.sleep(0.1)
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)
    raise RuntimeError("Rook did not become healthy on its loopback port")


def _stop_rook(process: subprocess.Popen) -> None:
    if process.poll() is not None:
        return
    process.send_signal(signal.SIGTERM)
    try:
        process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)


def _load_cases(path: Path) -> list[dict]:
    document = json.loads(path.read_text(encoding="utf-8"))
    cases = document["cases"]
    ids = {case["id"] for case in cases}
    required = {
        "R01-C01-HEALTH",
        "R01-C01-BOOTSTRAP-STATUS",
        "R01-C01-BOOTSTRAP-MANAGEMENT",
        "R01-C01-BOOTSTRAP-TELEMETRY",
        "R01-C01-SETUP-CSRF",
        "R01-C01-BOOTSTRAP-CHAT",
        "R01-C02-UNAUTHORIZED-MANAGEMENT",
        "R01-C02-MISSING-API-KEY",
        "R01-C03-JSON",
        "R01-C04-SSE",
        "R01-C05-PROVIDER-FAILURE",
        "R01-C02-MISSING-API-KEY-RESPONSES",
        RESPONSES_JSON_CASE,
        RESPONSES_SSE_CASE,
        "R01-C02-MISSING-API-KEY-MESSAGES",
        MESSAGES_JSON_CASE,
        MESSAGES_SSE_CASE,
        "R01-C06-UNKNOWN-API",
        "R01-C06-DASHBOARD-DEEP-LINK",
        "R01-C06-DASHBOARD-REDIRECT",
    }
    if not required.issubset(ids):
        raise ValueError(f"probes file is missing required ids: {sorted(required - ids)}")
    return cases


def _capture_ids(base_url: str, cases: list[dict], ids: set[str]) -> list[dict]:
    selected = [case for case in cases if case["id"] in ids]
    snapshot = capture(base_url, selected)
    return snapshot["results"]


def _call_provider_setup(base_url: str, upstream_url: str) -> tuple[str, dict]:
    anonymous = AdminSession(base_url)
    anonymous.login_page()
    status, _headers, body = anonymous.request(
        "POST",
        "/api/bootstrap/setup",
        {"setup_token": SETUP_TOKEN, "password": ADMIN_PASSWORD},
    )
    if status != 200:
        raise RuntimeError(f"POST /api/bootstrap/setup returned {status}")
    response = json.loads(body)
    api_key_value = response.get("api_key")
    if not isinstance(api_key_value, str) or not api_key_value:
        raise RuntimeError("bootstrap did not return a client API key")

    admin = AdminSession(base_url)
    admin.login()
    provider_request = {
        "providerKind": "openai",
        "providerRuntimeId": "openai-parity",
        "authType": "apiKey",
        "name": "Rook parity synthetic provider",
        "priority": 1,
        "isActive": True,
        "credentials": {"apiKey": PROVIDER_API_KEY},
        "config": {
            "maxConcurrent": 2,
            "quotaWindowThresholds": {"warning": 0.7, "error": 0.9},
            "defaultModel": "gpt-4o",
            "baseUrl": upstream_url,
        },
    }
    status, _headers, body = admin.request("POST", "/api/providers", provider_request)
    if status not in {200, 201}:
        raise RuntimeError(f"POST /api/providers returned {status}")
    created = json.loads(body)
    connection_id = created.get("id")
    if not isinstance(connection_id, str):
        raise RuntimeError("provider creation returned an incomplete connection")
    uuid.UUID(connection_id)
    return api_key_value, {"connectionId": connection_id}


def _assert_provider_configuration(base_url: str, connection_info: dict, upstream_url: str) -> None:
    admin = AdminSession(base_url)
    admin.login()
    status, _headers, body = admin.request("GET", "/api/providers")
    if status != 200:
        raise RuntimeError(f"GET /api/providers returned {status}")
    providers = json.loads(body)
    provider = next(
        (item for item in providers if item.get("id") == connection_info["connectionId"]),
        None,
    )
    if provider is None or not provider.get("isActive"):
        raise RuntimeError("synthetic provider is absent or inactive")
    if provider.get("config", {}).get("baseUrl") != upstream_url:
        raise RuntimeError("synthetic provider is not configured for the loopback upstream")
    status, _headers, body = admin.request("GET", "/api/models")
    if status != 200:
        raise RuntimeError(f"GET /api/models returned {status}")
    catalog = json.loads(body).get("models", [])
    if not any(
        group.get("providerKind") == "openai" and "gpt-4o" in group.get("models", [])
        for group in catalog
    ):
        raise RuntimeError("synthetic provider model is absent from GET /api/models")


def _gateway_model_capabilities(base_url: str, api_key: str, log_path: Path) -> dict:
    opener = build_opener(ProxyHandler({}))
    request = Request(
        f"{base_url}/v1/models",
        headers={"Authorization": f"Bearer {api_key}", "Host": "localhost"},
        method="GET",
    )
    try:
        response = opener.open(request, timeout=10)
    except HTTPError as error:
        raise RuntimeError(f"GET /v1/models returned {error.code}") from error
    except (URLError, TimeoutError, OSError) as error:
        raise RuntimeError(f"GET /v1/models failed: {type(error).__name__}") from error
    with response:
        body = response.read(1_048_577)
        if len(body) > 1_048_576:
            raise RuntimeError("GET /v1/models exceeded the capture size limit")
        payload = json.loads(body)

    entry = next(
        (
            item
            for item in payload.get("data", [])
            if item.get("id") == "gpt-4o" or item.get("id", "").endswith("/gpt-4o")
        ),
        None,
    )
    if entry is None:
        published = [
            (item.get("id"), item.get("owned_by"))
            for item in payload.get("data", [])
            if isinstance(item, dict)
        ]
        raise RuntimeError(
            "gpt-4o is absent from authenticated GET /v1/models "
            f"(published={published}, providerLogFlags={_provider_log_flags(log_path)})"
        )
    capabilities = entry.get("rook", {}).get("capabilities", {})
    streaming = capabilities.get("streaming", {})
    return {
        "streamingState": streaming.get("state"),
        "streamingSource": streaming.get("source"),
    }


def _provider_log_flags(log_path: Path) -> list[str]:
    text = log_path.read_text(encoding="utf-8", errors="replace").lower()
    return [
        label
        for marker, label in (
            ("invalid stored provider configuration", "invalid-provider-config"),
            ("failed to decrypt credentials", "provider-credential-decrypt-failed"),
            ("failed to build provider", "provider-build-failed"),
        )
        if marker in text
    ]


def _changed_paths(before, after, path: str = "$") -> list[str]:
    if isinstance(before, dict) and isinstance(after, dict):
        changes = []
        for key in sorted(set(before) | set(after)):
            if key not in before or key not in after:
                changes.append(f"{path}.{key}")
            else:
                changes.extend(_changed_paths(before[key], after[key], f"{path}.{key}"))
        return changes
    if isinstance(before, list) and isinstance(after, list):
        changes = []
        if len(before) != len(after):
            changes.append(f"{path}.length")
        for index, (left, right) in enumerate(zip(before, after)):
            changes.extend(_changed_paths(left, right, f"{path}[{index}]"))
        return changes
    return [] if before == after else [path]


def _usage_evidence(
    database_path: Path, expected_connection_id: str | None = None
) -> list[dict]:
    with sqlite3.connect(database_path) as connection:
        rows = connection.execute(
            """SELECT request_id, provider, model, status, requested_tier, api_key_id,
                      connection_id, tokens_prompt, tokens_completion, tokens_cache_read,
                      tokens_cache_creation, tokens_reasoning
               FROM usage_history ORDER BY id"""
        ).fetchall()

    result = []
    for row in rows:
        request_id, provider_id, model, status, tier, key_id, connection_id, *tokens = row
        prompt_tokens, completion_tokens, cache_read, cache_creation, reasoning = tokens
        connection_matches = (
            connection_id == expected_connection_id if expected_connection_id is not None else None
        )
        if expected_connection_id is not None and not connection_matches:
            raise RuntimeError("usage history references an unexpected provider connection")
        if status == "failure":
            case_id = FAILURE_CASE
        elif completion_tokens == 2:
            case_id = JSON_CASE
        elif completion_tokens == 1:
            case_id = SSE_CASE
        elif completion_tokens == 3:
            case_id = RESPONSES_JSON_CASE
        elif completion_tokens == 4:
            case_id = RESPONSES_SSE_CASE
        elif completion_tokens == 5:
            case_id = MESSAGES_JSON_CASE
        elif completion_tokens == 6:
            case_id = MESSAGES_SSE_CASE
        else:
            case_id = "unmapped"
        result.append(
            {
                "caseId": case_id,
                "requestIdPresent": bool(request_id),
                "providerIdPresent": bool(provider_id),
                "providerConnectionMatched": (
                    provider_id == expected_connection_id
                    if expected_connection_id is not None
                    else None
                ),
                "model": model,
                "status": status,
                "requestedTier": tier,
                "apiKeyIdPresent": bool(key_id),
                "connectionIdPresent": bool(connection_id),
                "connectionIdMatched": connection_matches,
                "tokensPrompt": prompt_tokens,
                "tokensCompletion": completion_tokens,
                "tokensCacheRead": cache_read,
                "tokensCacheCreation": cache_creation,
                "tokensReasoning": reasoning,
            }
        )
    return result


def _assert_default_model_alias(database_path: Path) -> dict:
    with sqlite3.connect(database_path) as connection:
        alias = connection.execute(
            "SELECT canonical, provider_id FROM model_aliases WHERE alias = ?",
            ("gpt-4o",),
        ).fetchone()
    if alias != ("gpt-4o-2024-05-13", "openai"):
        raise RuntimeError("Rook did not seed the expected gpt-4o provider alias")
    return {"alias": "gpt-4o", "canonical": alias[0], "provider": alias[1]}


def _safe_error_code(result: dict) -> str | None:
    body = result.get("body", {})
    value = body.get("value") if body.get("kind") == "json" else None
    error = value.get("error") if isinstance(value, dict) else None
    if isinstance(error, str):
        return error
    if isinstance(error, dict):
        code = error.get("code") or error.get("type")
        return code if isinstance(code, str) else None
    return None


def _run_once(binary: Path, cases: list[dict]) -> dict:
    with tempfile.TemporaryDirectory(prefix="rook-r01-") as temporary:
        config_dir = Path(temporary) / "rook"
        config_dir.mkdir(mode=0o700)
        initialized = subprocess.run(
            [str(binary), "init", "--dir", str(config_dir), "--no-codex"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env=_clean_process_environment(),
            check=False,
        )
        if initialized.returncode != 0:
            raise RuntimeError(f"rook init exited with status {initialized.returncode}")

        rook_port = _free_loopback_port()
        config_path = config_dir / "config.toml"
        config_path.write_text(_render_config(config_dir, rook_port), encoding="utf-8")
        log_path = config_dir / "rook.log"
        database_path = config_dir / "rook.db"
        upstream = ScriptedUpstream()
        process = None
        base_url = f"http://127.0.0.1:{rook_port}"
        try:
            process = _start_rook(binary, config_path, rook_port, log_path)
            model_alias = _assert_default_model_alias(database_path)
            results = _capture_ids(
                base_url,
                cases,
                {
                    case["id"]
                    for case in cases
                    if case["id"].startswith("R01-C01-")
                    or case["id"].startswith("R01-C06-")
                },
            )

            client_api_key, connection_info = _call_provider_setup(base_url, upstream.base_url)
            anonymous_results = _capture_ids(
                base_url,
                cases,
                {
                    "R01-C02-UNAUTHORIZED-MANAGEMENT",
                    "R01-C02-MISSING-API-KEY",
                    "R01-C02-MISSING-API-KEY-RESPONSES",
                    "R01-C02-MISSING-API-KEY-MESSAGES",
                },
            )
            results.extend(anonymous_results)
            anonymous_usage_rows = len(_usage_evidence(database_path)) if database_path.exists() else 0
            if anonymous_usage_rows != 0:
                raise RuntimeError("unauthorized requests wrote gateway usage rows")

            _stop_rook(process)
            process = None

            origin = urlsplit(upstream.base_url)
            config_path.write_text(
                _render_config(
                    config_dir,
                    rook_port,
                    (connection_info["connectionId"], f"{origin.scheme}://{origin.netloc}"),
                ),
                encoding="utf-8",
            )
            process = _start_rook(binary, config_path, rook_port, log_path)
            _assert_provider_configuration(base_url, connection_info, upstream.base_url)
            router_model = _gateway_model_capabilities(base_url, client_api_key, log_path)

            previous_api_key = os.environ.get(CLIENT_API_KEY_ENV)
            os.environ[CLIENT_API_KEY_ENV] = client_api_key
            try:
                gateway_results = _capture_ids(
                    base_url,
                    cases,
                    {
                        "R01-C03-JSON",
                        "R01-C04-SSE",
                        "R01-C05-PROVIDER-FAILURE",
                        RESPONSES_JSON_CASE,
                        RESPONSES_SSE_CASE,
                        MESSAGES_JSON_CASE,
                        MESSAGES_SSE_CASE,
                    },
                )
            finally:
                if previous_api_key is None:
                    os.environ.pop(CLIENT_API_KEY_ENV, None)
                else:
                    os.environ[CLIENT_API_KEY_ENV] = previous_api_key
            results.extend(gateway_results)

            result_by_id = {result["id"]: result for result in results}
            for case_id in (
                "R01-C01-HEALTH",
                JSON_CASE,
                SSE_CASE,
                RESPONSES_JSON_CASE,
                RESPONSES_SSE_CASE,
                MESSAGES_JSON_CASE,
                MESSAGES_SSE_CASE,
                "R01-C02-UNAUTHORIZED-MANAGEMENT",
                "R01-C02-MISSING-API-KEY",
                "R01-C02-MISSING-API-KEY-RESPONSES",
                "R01-C02-MISSING-API-KEY-MESSAGES",
            ):
                result = result_by_id.get(case_id, {})
                if not isinstance(result.get("status"), int):
                    raise RuntimeError(f"{case_id} did not receive an HTTP response")
            if result_by_id[JSON_CASE]["status"] != 200:
                result = result_by_id[JSON_CASE]
                raise RuntimeError(
                    "synthetic JSON gateway request did not succeed "
                    f"(status={result.get('status')}, error={_safe_error_code(result)!r}, "
                    f"upstreamPaths={[request['path'] for request in upstream.captured_requests()]}, "
                    f"providerLogFlags={_provider_log_flags(log_path)}, "
                    f"routerModel={router_model})"
                )
            if result_by_id[SSE_CASE]["status"] != 200:
                result = result_by_id[SSE_CASE]
                raise RuntimeError(
                    "synthetic SSE gateway request did not succeed "
                    f"(status={result.get('status')}, error={_safe_error_code(result)!r})"
                )
            if result_by_id[RESPONSES_JSON_CASE]["status"] != 200:
                result = result_by_id[RESPONSES_JSON_CASE]
                raise RuntimeError(
                    "synthetic Responses JSON gateway request did not succeed "
                    f"(status={result.get('status')}, error={_safe_error_code(result)!r})"
                )
            if result_by_id[RESPONSES_SSE_CASE]["status"] != 200:
                result = result_by_id[RESPONSES_SSE_CASE]
                raise RuntimeError(
                    "synthetic Responses SSE gateway request did not succeed "
                    f"(status={result.get('status')}, error={_safe_error_code(result)!r})"
                )
            for case_id in (MESSAGES_JSON_CASE, MESSAGES_SSE_CASE):
                if result_by_id[case_id]["status"] != 200:
                    result = result_by_id[case_id]
                    raise RuntimeError(
                        f"synthetic Anthropic Messages request {case_id} did not succeed "
                        f"(status={result.get('status')}, error={_safe_error_code(result)!r})"
                    )
            if result_by_id["R01-C02-UNAUTHORIZED-MANAGEMENT"]["status"] != 401:
                result = result_by_id["R01-C02-UNAUTHORIZED-MANAGEMENT"]
                raise RuntimeError(
                    "unauthorized management request returned "
                    f"status={result.get('status')}, error={_safe_error_code(result)!r}"
                )
            if result_by_id["R01-C02-MISSING-API-KEY"]["status"] != 401:
                result = result_by_id["R01-C02-MISSING-API-KEY"]
                raise RuntimeError(
                    "missing API key request returned "
                    f"status={result.get('status')}, error={_safe_error_code(result)!r}"
                )
            if result_by_id["R01-C02-MISSING-API-KEY-RESPONSES"]["status"] != 401:
                result = result_by_id["R01-C02-MISSING-API-KEY-RESPONSES"]
                raise RuntimeError(
                    "missing API key Responses request returned "
                    f"status={result.get('status')}, error={_safe_error_code(result)!r}"
                )
            if result_by_id["R01-C02-MISSING-API-KEY-MESSAGES"]["status"] != 401:
                result = result_by_id["R01-C02-MISSING-API-KEY-MESSAGES"]
                raise RuntimeError(
                    "missing API key Anthropic Messages request returned "
                    f"status={result.get('status')}, error={_safe_error_code(result)!r}"
                )
            if result_by_id[FAILURE_CASE]["status"] == 200:
                raise RuntimeError("synthetic upstream failure unexpectedly succeeded")

            upstream_requests = upstream.captured_requests()
            expected_upstream_cases = [
                JSON_CASE,
                SSE_CASE,
                FAILURE_CASE,
                RESPONSES_JSON_CASE,
                RESPONSES_SSE_CASE,
                MESSAGES_JSON_CASE,
                MESSAGES_SSE_CASE,
            ]
            if [request["caseId"] for request in upstream_requests] != expected_upstream_cases:
                raise RuntimeError("upstream did not receive the expected gateway requests")
            if any(not request["authorizationPresent"] for request in upstream_requests):
                raise RuntimeError("synthetic upstream did not receive provider authorization")

            usage_history = _usage_evidence(database_path, connection_info["connectionId"])
            if any(row["caseId"] == "unmapped" for row in usage_history):
                raise RuntimeError("usage history contains an outcome that cannot be mapped to a probe")
            return {
                "schemaVersion": 1,
                "capturedAt": dt.datetime.now(dt.timezone.utc).isoformat(),
                "results": results,
                "evidence": {
                    "independentStoreCount": 1,
                    "unauthorizedUsageRowCount": anonymous_usage_rows,
                    "modelAliasResolution": model_alias,
                    "upstreamRequests": upstream_requests,
                    "usageHistory": usage_history,
                },
            }
        finally:
            if process is not None:
                _stop_rook(process)
            upstream.close()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rook-binary", required=True, type=Path)
    parser.add_argument("--probes", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--repetitions", type=int, default=2)
    arguments = parser.parse_args(argv)

    try:
        binary = arguments.rook_binary.resolve(strict=True)
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise ValueError("rook binary must be an executable file")
        if arguments.repetitions < 2:
            raise ValueError("at least two repetitions are required")
        cases = _load_cases(arguments.probes)
        snapshots = [_run_once(binary, cases) for _ in range(arguments.repetitions)]
        for index, snapshot in enumerate(snapshots[1:], start=2):
            differences = compare_snapshots(snapshots[0], snapshot, cases)
            if differences:
                expected_by_id = {result["id"]: result for result in snapshots[0]["results"]}
                actual_by_id = {result["id"]: result for result in snapshot["results"]}
                changed_paths = _changed_paths(
                    snapshots[0].get("evidence"), snapshot.get("evidence"), "evidence"
                )
                for case_id in sorted(set(expected_by_id) & set(actual_by_id)):
                    changed_paths.extend(
                        _changed_paths(
                            expected_by_id[case_id],
                            actual_by_id[case_id],
                            f"results[{case_id}]",
                        )
                    )
                raise RuntimeError(
                    f"repeat {index} differs from repeat 1: "
                    + "; ".join(differences)
                    + f"; changedPaths={changed_paths[:30]}"
                )

        fixture = snapshots[0]
        fixture["capturedAt"] = dt.datetime.now(dt.timezone.utc).isoformat()
        fixture["evidence"]["independentStoreCount"] = arguments.repetitions
        arguments.output.parent.mkdir(parents=True, exist_ok=True)
        arguments.output.write_text(
            json.dumps(fixture, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        print(f"R01 black-box capture repeated {arguments.repetitions} times: {arguments.output}")
        return 0
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"R01 capture failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())