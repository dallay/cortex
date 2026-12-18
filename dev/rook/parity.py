#!/usr/bin/env python3
"""Captura y compara respuestas HTTP de Rook en instalaciones descartables."""

from __future__ import annotations

import argparse
import copy
import datetime as dt
import hashlib
import json
import os
import re
import sys
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit
from urllib.request import (
    HTTPRedirectHandler,
    ProxyHandler,
    Request,
    build_opener,
)

MAX_RESPONSE_BYTES = 1_048_576
ENV_PATTERN = re.compile(r"\$\{([A-Z][A-Z0-9_]*)\}")
SENSITIVE_HEADERS = {
    "authorization",
    "cookie",
    "proxy-authorization",
    "x-api-key",
    "x-authz-auth-id",
    "x-authz-request-id",
    "x-csrf-token",
}
SENSITIVE_QUERY_KEYS = {
    "access_token",
    "auth_token",
    "code",
    "refresh_token",
    "state",
    "token",
}


class NoRedirect(HTTPRedirectHandler):
    """Captura redirects sin seguir destinos que no forman parte del caso."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def require_loopback_base_url(base_url: str) -> str:
    parsed = urlsplit(base_url)
    if (
        parsed.scheme != "http"
        or parsed.hostname not in {"127.0.0.1", "localhost", "::1"}
        or parsed.username is not None
        or parsed.password is not None
        or parsed.query
        or parsed.fragment
    ):
        raise ValueError("La URL base debe ser HTTP y apuntar a loopback, sin credenciales.")
    if not parsed.port:
        raise ValueError("La URL base debe incluir un puerto explícito.")
    return base_url.rstrip("/")


def _expand_environment(value):
    if isinstance(value, dict):
        return {key: _expand_environment(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_expand_environment(item) for item in value]
    if not isinstance(value, str):
        return value

    def replace(match: re.Match[str]) -> str:
        name = match.group(1)
        if name not in os.environ:
            raise ValueError(f"Falta la variable de entorno requerida: {name}")
        return os.environ[name]

    return ENV_PATTERN.sub(replace, value)


def _pointer_parts(pointer: str) -> list[str]:
    if pointer == "":
        return []
    if not pointer.startswith("/"):
        raise ValueError(f"JSON Pointer inválido: {pointer}")
    return [part.replace("~1", "/").replace("~0", "~") for part in pointer[1:].split("/")]


def replace_json_pointer(value, pointer: str, replacement):
    result = copy.deepcopy(value)
    parts = _pointer_parts(pointer)
    if not parts:
        return copy.deepcopy(replacement)

    current = result
    for part in parts[:-1]:
        if isinstance(current, dict) and part in current:
            current = current[part]
        elif isinstance(current, list) and part.isdecimal() and int(part) < len(current):
            current = current[int(part)]
        else:
            return result

    final = parts[-1]
    if isinstance(current, dict) and final in current:
        current[final] = copy.deepcopy(replacement)
    elif isinstance(current, list) and final.isdecimal() and int(final) < len(current):
        current[int(final)] = copy.deepcopy(replacement)
    return result


def normalize_json(value, ignored_paths: list[str]):
    normalized = copy.deepcopy(value)
    for pointer in ignored_paths:
        normalized = replace_json_pointer(normalized, pointer, "<dynamic>")
    return normalized


def normalize_sse_events(events: list[dict], ignored_paths: list[str]) -> list[dict]:
    normalized = copy.deepcopy(events)
    for event in normalized:
        data = event.get("data")
        if isinstance(data, (dict, list)):
            event["data"] = normalize_json(data, ignored_paths)
    return normalized


def redact_json(value, redacted_paths: list[str]):
    redacted = copy.deepcopy(value)
    for pointer in redacted_paths:
        redacted = replace_json_pointer(redacted, pointer, "<redacted>")
    return redacted


def parse_sse_events(body: str) -> list[dict]:
    normalized = body.replace("\r\n", "\n").replace("\r", "\n")
    events = []
    for block in normalized.split("\n\n"):
        if not block:
            continue
        fields: dict[str, object] = {"dataLines": []}
        for line in block.split("\n"):
            if not line or line.startswith(":"):
                continue
            name, separator, value = line.partition(":")
            if not separator:
                continue
            if value.startswith(" "):
                value = value[1:]
            if name == "data":
                fields["dataLines"].append(value)
            elif name == "event":
                fields["event"] = value
            elif name == "id" and "\0" not in value:
                fields["id"] = value
            elif name == "retry" and value.isdecimal():
                fields["retry"] = int(value)

        data_lines = fields.pop("dataLines")
        if data_lines:
            data = "\n".join(data_lines)
            try:
                fields["data"] = json.loads(data)
            except json.JSONDecodeError:
                fields["data"] = data
        if fields:
            events.append(fields)
    return events


def _sanitize_header(name: str, value: str) -> str:
    normalized_name = name.lower()
    if normalized_name in SENSITIVE_HEADERS:
        return "<redacted>"
    if normalized_name == "set-cookie":
        cookie, *attributes = value.split(";")
        cookie_name = cookie.split("=", 1)[0]
        return ";".join([f"{cookie_name}=<redacted>", *attributes])
    if normalized_name == "location":
        parsed = urlsplit(value)
        query = urlencode(
            [
                (key, "<redacted>" if key.lower() in SENSITIVE_QUERY_KEYS else item)
                for key, item in parse_qsl(parsed.query, keep_blank_values=True)
            ]
        )
        return urlunsplit(("", "", parsed.path, query, ""))
    return value


def _response_headers(headers, names: list[str]) -> dict[str, list[str]]:
    result = {}
    for name in names:
        normalized_name = name.lower()
        values = headers.get_all(name, [])
        if values:
            result[normalized_name] = [
                _sanitize_header(normalized_name, value) for value in values
            ]
    return result


def _read_response(response) -> bytes:
    body = response.read(MAX_RESPONSE_BYTES + 1)
    if len(body) > MAX_RESPONSE_BYTES:
        raise ValueError(f"La respuesta excede {MAX_RESPONSE_BYTES} bytes.")
    return body


def _capture_one(opener, base_url: str, case: dict, timeout: float) -> dict:
    path = case.get("path")
    if not isinstance(path, str) or not path.startswith("/") or path.startswith("//"):
        raise ValueError(f"La ruta del caso {case.get('id')} debe comenzar con una sola barra.")

    method = case.get("method", "GET").upper()
    headers = _expand_environment(case.get("headers", {}))
    if not isinstance(headers, dict):
        raise ValueError(f"Los headers del caso {case.get('id')} deben ser un objeto.")
    headers.setdefault("Host", "localhost")

    request_json = _expand_environment(case.get("requestJson"))
    request_body = None
    if request_json is not None:
        request_body = json.dumps(request_json, ensure_ascii=False).encode("utf-8")
        if not any(name.lower() == "content-type" for name in headers):
            headers["Content-Type"] = "application/json"
    elif "requestText" in case:
        request_body = _expand_environment(case["requestText"]).encode("utf-8")

    request = Request(
        f"{base_url}{path}",
        data=request_body,
        headers=headers,
        method=method,
    )

    try:
        response = opener.open(request, timeout=timeout)
    except HTTPError as error:
        response = error
    except (URLError, TimeoutError, OSError) as error:
        return {
            "id": case["id"],
            "transportError": type(error).__name__,
        }

    with response:
        response_body = _read_response(response)
        content_type = response.headers.get("Content-Type", "")
        body_kind = case.get("bodyKind", "text")
        body_text = response_body.decode("utf-8", errors="replace")
        body = {"kind": "omitted"}
        body_sha256 = None

        if case.get("captureBody", False):
            if body_kind == "json":
                try:
                    value = json.loads(body_text)
                except json.JSONDecodeError:
                    value = body_text
                    body_kind = "text"
                else:
                    value = redact_json(value, case.get("redactJsonPaths", []))
                body = {"kind": body_kind, "value": value}
            elif body_kind == "sse":
                events = parse_sse_events(body_text)
                redacted_events = [
                    {
                        **event,
                        **(
                            {"data": redact_json(event["data"], case.get("redactJsonPaths", []))}
                            if "data" in event and isinstance(event["data"], (dict, list))
                            else {}
                        ),
                    }
                    for event in events
                ]
                body = {"kind": "sse", "events": redacted_events}
            else:
                body = {"kind": "text", "value": body_text}
        elif case.get("hashBody", False):
            body_sha256 = hashlib.sha256(response_body).hexdigest()

        result = {
            "id": case["id"],
            "status": response.status,
            "headers": _response_headers(response.headers, case.get("compareHeaders", [])),
            "body": body,
            "contentType": content_type,
        }
        if body_sha256 is not None:
            result["bodySha256"] = body_sha256
        if case.get("recordBodySize", False):
            result["bodyBytes"] = len(response_body)
        return result


def capture(base_url: str, cases: list[dict], timeout: float = 10.0) -> dict:
    base_url = require_loopback_base_url(base_url)
    opener = build_opener(ProxyHandler({}), NoRedirect())
    results = [_capture_one(opener, base_url, case, timeout) for case in cases]
    return {
        "schemaVersion": 1,
        "capturedAt": dt.datetime.now(dt.timezone.utc).isoformat(),
        "results": results,
    }


def _result_map(snapshot: dict, label: str) -> tuple[dict[str, dict], list[str]]:
    mapped = {}
    errors = []
    for result in snapshot.get("results", []):
        case_id = result.get("id")
        if not case_id:
            errors.append(f"{label}: resultado sin id")
        elif case_id in mapped:
            errors.append(f"{label}: id duplicado {case_id}")
        else:
            mapped[case_id] = result
    return mapped, errors


def _result_field_value(result: dict, field: str):
    if field == "status":
        return result.get("status")
    if field.startswith("headers."):
        header = field.removeprefix("headers.").lower()
        return result.get("headers", {}).get(header, [])
    return None


def compare_snapshots(
    expected: dict,
    actual: dict,
    cases: list[dict],
    accepted_differences: list[dict] | None = None,
) -> list[str]:
    expected_by_id, errors = _result_map(expected, "expected")
    actual_by_id, actual_errors = _result_map(actual, "actual")
    errors.extend(actual_errors)
    case_by_id = {case["id"]: case for case in cases}
    accepted_keys = set()

    for difference in accepted_differences or []:
        case_id = difference.get("caseId")
        field = difference.get("field")
        expected_result = expected_by_id.get(case_id)
        actual_result = actual_by_id.get(case_id)
        if expected_result is None or actual_result is None:
            continue
        before = _result_field_value(expected_result, field)
        after = _result_field_value(actual_result, field)
        if (
            before == difference.get("baseline")
            and after == difference.get("candidate")
            and isinstance(difference.get("reason"), str)
            and difference["reason"].strip()
        ):
            accepted_keys.add((case_id, field))
        else:
            errors.append(
                f"{case_id}: la diferencia aceptada {field} ya no coincide con los valores registrados"
            )

    if ("evidence" in expected or "evidence" in actual) and expected.get("evidence") != actual.get("evidence"):
        errors.append("evidence: cambió la captura upstream o el resultado persistido")

    for case_id in sorted(set(expected_by_id) - set(actual_by_id)):
        errors.append(f"{case_id}: falta en el resultado candidato")
    for case_id in sorted(set(actual_by_id) - set(expected_by_id)):
        errors.append(f"{case_id}: resultado inesperado")

    for case_id in sorted(set(expected_by_id) & set(actual_by_id)):
        case = case_by_id.get(case_id, {})
        expected_result = expected_by_id[case_id]
        actual_result = actual_by_id[case_id]
        if expected_result.get("transportError") != actual_result.get("transportError"):
            errors.append(f"{case_id}: cambió el resultado de transporte")
        if (
            expected_result.get("status") != actual_result.get("status")
            and (case_id, "status") not in accepted_keys
        ):
            errors.append(
                f"{case_id}: status esperado {expected_result.get('status')}, "
                f"obtenido {actual_result.get('status')}"
            )

        for header in case.get("compareHeaders", []):
            name = header.lower()
            before = expected_result.get("headers", {}).get(name, [])
            after = actual_result.get("headers", {}).get(name, [])
            if before != after and (case_id, f"headers.{name}") not in accepted_keys:
                errors.append(f"{case_id}: cambió el header {name}")

        if not case.get("compareBody", True):
            continue
        before_body = expected_result.get("body", {})
        after_body = actual_result.get("body", {})
        if before_body.get("kind") != after_body.get("kind"):
            errors.append(f"{case_id}: cambió el tipo de cuerpo")
            continue
        kind = before_body.get("kind")
        if kind == "json":
            ignored = case.get("ignoreJsonPaths", [])
            before = normalize_json(before_body.get("value"), ignored)
            after = normalize_json(after_body.get("value"), ignored)
            if before != after:
                errors.append(f"{case_id}: cambió el cuerpo JSON")
        elif kind == "sse":
            ignored = case.get("ignoreSseJsonPaths", [])
            before = normalize_sse_events(before_body.get("events", []), ignored)
            after = normalize_sse_events(after_body.get("events", []), ignored)
            if before != after:
                errors.append(f"{case_id}: cambió el contenido u orden de eventos SSE")
        elif kind == "text":
            if before_body.get("value") != after_body.get("value"):
                errors.append(f"{case_id}: cambió el cuerpo de texto")
        elif kind == "omitted":
            before_hash = expected_result.get("bodySha256")
            after_hash = actual_result.get("bodySha256")
            if before_hash is None or after_hash is None:
                errors.append(f"{case_id}: falta un hash de cuerpo autorizado explícitamente")
            elif before_hash != after_hash:
                errors.append(f"{case_id}: cambió el hash del cuerpo omitido")
        else:
            errors.append(f"{case_id}: tipo de cuerpo desconocido {kind}")

    return errors


def validate_inventory(inventory: dict, cases: list[dict]) -> list[str]:
    errors = []
    route_ids = [route.get("id") for route in inventory.get("routes", [])]
    if len(route_ids) != len(set(route_ids)):
        errors.append("parity.json: id de grupo de rutas duplicado")

    operations = set()
    for route in inventory.get("routes", []):
        for operation in route.get("operations", []):
            key = (operation.get("method"), operation.get("path"))
            if None in key:
                errors.append(f"{route.get('id')}: operación sin método o ruta")
            elif key in operations:
                errors.append(f"parity.json: operación duplicada {key[0]} {key[1]}")
            operations.add(key)

    dashboard_paths = [route.get("path") for route in inventory.get("dashboardRoutes", [])]
    if len(dashboard_paths) != len(set(dashboard_paths)):
        errors.append("parity.json: ruta Vue duplicada")

    inventory_cases = inventory.get("initialCases", [])
    case_ids = [case.get("id") for case in inventory_cases]
    if len(case_ids) != len(set(case_ids)):
        errors.append("parity.json: id de caso duplicado")
    probe_ids = {case.get("id") for case in cases}
    known_ids = set(case_ids)

    for case_id in sorted(probe_ids - known_ids):
        errors.append(f"probes.json: id no registrado en parity.json: {case_id}")
    required_ids = {
        case.get("id") for case in inventory_cases if case.get("status") == "baseline-captured"
    }
    for case_id in sorted(required_ids - probe_ids):
        errors.append(f"probes.json: falta el caso baseline-captured {case_id}")

    for exclusion in inventory.get("unreviewedExclusions", []):
        errors.append(f"parity.json: exclusión sin revisar {exclusion}")

    accepted_differences = inventory.get("acceptedDifferences", [])
    if not isinstance(accepted_differences, list):
        errors.append("parity.json: acceptedDifferences debe ser una lista")
        return errors
    accepted_keys = set()
    for difference in accepted_differences:
        if not isinstance(difference, dict):
            errors.append("parity.json: accepted difference debe ser un objeto")
            continue
        case_id = difference.get("caseId")
        field = difference.get("field")
        reason = difference.get("reason")
        if case_id not in known_ids or case_id not in probe_ids:
            errors.append(f"parity.json: accepted difference tiene unknown case {case_id}")
        if not isinstance(reason, str) or not reason.strip():
            errors.append(f"parity.json: accepted difference {case_id} requiere reason")
        key = (case_id, field)
        if key in accepted_keys:
            errors.append(f"parity.json: accepted difference duplicada {case_id} {field}")
        accepted_keys.add(key)

        case = next((candidate for candidate in cases if candidate.get("id") == case_id), None)
        if field == "status":
            valid_values = type(difference.get("baseline")) is int and type(
                difference.get("candidate")
            ) is int
        elif isinstance(field, str) and field.startswith("headers."):
            header = field.removeprefix("headers.").lower()
            compared_headers = [name.lower() for name in (case or {}).get("compareHeaders", [])]
            valid_values = (
                bool(header)
                and header in compared_headers
                and isinstance(difference.get("baseline"), list)
                and isinstance(difference.get("candidate"), list)
            )
        else:
            valid_values = False
        if not valid_values:
            errors.append(f"parity.json: accepted difference {case_id} tiene field o valores inválidos")
        if difference.get("baseline") == difference.get("candidate"):
            errors.append(f"parity.json: accepted difference {case_id} no declara un cambio")
    return errors


def _read_json(path: Path) -> dict:
    with path.open(encoding="utf-8") as source:
        return json.load(source)


def _write_json(path: Path, value: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as output:
        json.dump(value, output, ensure_ascii=False, indent=2)
        output.write("\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Harness diferencial local para Rook")
    commands = parser.add_subparsers(dest="command", required=True)

    capture_parser = commands.add_parser("capture", help="captura casos contra un servidor loopback")
    capture_parser.add_argument("--base-url", required=True)
    capture_parser.add_argument("--cases", required=True, type=Path)
    capture_parser.add_argument("--output", required=True, type=Path)
    capture_parser.add_argument("--timeout", type=float, default=10.0)

    compare_parser = commands.add_parser("compare", help="compara dos capturas semánticas")
    compare_parser.add_argument("--cases", required=True, type=Path)
    compare_parser.add_argument("--inventory", required=True, type=Path)
    compare_parser.add_argument("--expected", required=True, type=Path)
    compare_parser.add_argument("--actual", required=True, type=Path)

    arguments = parser.parse_args(argv)
    try:
        cases_document = _read_json(arguments.cases)
        cases = cases_document["cases"]
        if arguments.command == "capture":
            snapshot = capture(arguments.base_url, cases, arguments.timeout)
            _write_json(arguments.output, snapshot)
            for result in snapshot["results"]:
                status = result.get("status", "TRANSPORT_ERROR")
                print(f"{result['id']}: {status}")
            print(f"Captura saneada: {arguments.output}")
            return 0

        errors = validate_inventory(_read_json(arguments.inventory), cases)
        if errors:
            for error in errors:
                print(error, file=sys.stderr)
            return 1
        accepted_differences = _read_json(arguments.inventory).get("acceptedDifferences", [])
        expected = _read_json(arguments.expected)
        actual = _read_json(arguments.actual)
        errors = compare_snapshots(
            expected,
            actual,
            cases,
            accepted_differences,
        )
    except (OSError, KeyError, TypeError, ValueError, json.JSONDecodeError) as error:
        print(f"Error del harness: {error}", file=sys.stderr)
        return 2

    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    for difference in accepted_differences:
        print(
            f"Diferencia aceptada {difference['caseId']} {difference['field']}: "
            f"{difference['baseline']!r} -> {difference['candidate']!r} "
            f"({difference['reason']})"
        )
    print("Capturas equivalentes según las reglas declaradas.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())