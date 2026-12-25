"""Capa de estado de paridad de Muninn sobre el inventario fijado.

El inventario (`reference.py`) describe la referencia; esta capa aporta solo los
hechos de Muninn: estado, ubicación y prueba de cada fila. No ejecuta código
de la referencia ni pruebas; la evidencia de ejecución vive en los recibos.
"""

import ast
from dataclasses import dataclass
from fnmatch import fnmatchcase
import json
from pathlib import Path, PurePosixPath
import re


STATUSES = ("implementado", "parcial", "no_aplica", "no_implementado")
PARITY_LEVEL = {
    "implementado": "verificado_estatico",
    "parcial": "parcial",
    "no_aplica": "no_aplica",
    "no_implementado": "por_verificar",
}
SCHEMA_VERSION = 1
DEFAULT_GAP = "Inventario estático; faltan contrato ejecutado e implementación Muninn"


class OverlayError(ValueError):
    """La capa de estado no es coherente con el inventario o el repositorio."""

    def __init__(self, errors):
        self.errors = list(errors)
        super().__init__("\n".join(self.errors))


@dataclass(frozen=True)
class Context:
    """Raíces y pins contra los que se valida la capa."""

    repo_root: Path
    tck_root: Path | None
    oracle_commit: str
    tck_commit: str


# Perfil del recibo TCK por marcador; Silver se divide por módulo como en
# `rust_tck_spike.SILVER_MODULES`.
TCK_PROFILES = {
    "bronze": "bronze",
    "gold": "gold-cross-memory",
    "platinum": "platinum",
}
SILVER_PROFILES = {
    "v1/test_long_term.py": "silver-long-term",
    "v1/test_reasoning.py": "silver-reasoning",
}
RUST_TEST_ATTRIBUTE = re.compile(r"#\[(?:tokio::)?test(?:\(.*\))?\]")
FILE_LIMIT = 4 * 1024 * 1024


def _safe_path(root, relative):
    """Ruta dentro de la raíz o None; rechaza absolutas, `..` y enlaces fuera."""
    pure = PurePosixPath(relative)
    if not relative or pure.is_absolute() or ".." in pure.parts:
        return None
    root = Path(root).resolve()
    candidate = (root / pure).resolve()
    if not candidate.is_relative_to(root):
        return None
    return candidate


def _read(root, relative):
    path = _safe_path(root, relative)
    if path is None:
        raise LookupError(f"ruta fuera del repositorio: {relative}")
    if not path.is_file():
        raise LookupError(f"archivo inexistente: {relative}")
    if path.stat().st_size > FILE_LIMIT:
        raise LookupError(f"archivo excede el límite: {relative}")
    return path.read_text(encoding="utf-8")


def _resolve_cargo(reference, ctx):
    path, _, function = reference.rpartition("::")
    lines = _read(ctx.repo_root, path).splitlines()
    signature = re.compile(rf"^\s*(?:pub\s+)?(?:async\s+)?fn\s+{re.escape(function)}\s*\(")
    for index, line in enumerate(lines):
        if signature.match(line) and _has_test_attribute(lines[max(0, index - 5):index]):
            return None
    return f"cargo: no hay test `{function}` en {path}"


def _has_test_attribute(window):
    """Atributos contiguos sobre la función, incluidos los de varias líneas.

    Un atributo multilínea termina en `]` y empieza en una línea `#[` dentro de
    la ventana; cualquier otra línea corta el bloque, así que los atributos de
    una función anterior no se heredan.
    """
    pending = []
    for previous in reversed(window):
        text = previous.partition("//")[0].strip()
        if not text and not pending:
            continue
        if not pending and not text.endswith("]"):
            return False
        pending.insert(0, text)
        if not text.startswith("#["):
            continue
        attribute = " ".join(pending)
        pending = []
        if RUST_TEST_ATTRIBUTE.fullmatch(attribute):
            return True
    return False


def _python_node(source, parts):
    """Busca Clase::función o función en el AST sin ejecutar el módulo."""
    body = ast.parse(source).body
    for name in parts[:-1]:
        classes = [n for n in body if isinstance(n, ast.ClassDef) and n.name == name]
        if not classes:
            return None
        body = classes[0].body
    for node in body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == parts[-1]:
            return node
    return None


def _resolve_pytest(reference, ctx):
    path, *parts = reference.split("::")
    if not parts or _python_node(_read(ctx.repo_root, path), parts) is None:
        return f"pytest: nodo inexistente {reference}"
    return None


def _resolve_vitest(reference, ctx):
    path, _, name = reference.partition("#")
    source = _read(ctx.repo_root, path)
    pattern = re.compile(r"\b(?:it|test)\s*\(\s*([\"'`])" + re.escape(name) + r"\1")
    if not name or not pattern.search(source):
        return f"vitest: no hay test `{name}` en {path}"
    return None


def _markers(decorators):
    names = set()
    for decorator in decorators:
        text = ast.unparse(decorator)
        if text.startswith("pytest.mark."):
            names.add(text.removeprefix("pytest.mark.").split("(")[0])
    return names


def _tck_profile(nodeid, ctx):
    if ctx.tck_root is None:
        raise LookupError("tck: falta el checkout TCK fijado")
    module, *parts = nodeid.split("::")
    source = _read(Path(ctx.tck_root) / "tck/tests", module)
    tree = ast.parse(source)
    markers = set()
    body = tree.body
    for name in parts[:-1]:
        classes = [n for n in body if isinstance(n, ast.ClassDef) and n.name == name]
        if not classes:
            raise LookupError(f"tck: nodo inexistente {nodeid}")
        markers |= _markers(classes[0].decorator_list)
        body = classes[0].body
    node = _python_node(source, parts) if parts else None
    if node is None:
        raise LookupError(f"tck: nodo inexistente {nodeid}")
    markers |= _markers(node.decorator_list)
    if "silver" in markers:
        return SILVER_PROFILES.get(module)
    for marker, profile in TCK_PROFILES.items():
        if marker in markers:
            return profile
    return None


def _resolve_tck(reference, ctx):
    receipt_path, _, nodeid = reference.partition("#")
    receipt = json.loads(_read(ctx.repo_root, receipt_path))
    if receipt.get("tck_commit") != ctx.tck_commit:
        return f"tck: el recibo {receipt_path} no corresponde al tck_commit fijado"
    profile = _tck_profile(nodeid, ctx)
    result = receipt.get("native", {}).get("profiles", {}).get(profile)
    if profile is None or result is None:
        return f"tck: {nodeid} sin perfil nativo en {receipt_path}"
    cases = result.get("nonpassing_cases")
    if not isinstance(cases, list) or any(
        not isinstance(case, dict) or _blank(case.get("nodeid")) for case in cases
    ):
        return f"tck: nonpassing_cases inválido en el perfil {profile} de {receipt_path}"
    if (result.get("valid") is not True or result.get("failed") != 0
            or any(case["nodeid"] == nodeid for case in cases)):
        return f"tck: {nodeid} no pasó en el perfil {profile} de {receipt_path}"
    return None


RESOLVERS = {
    "cargo": _resolve_cargo,
    "pytest": _resolve_pytest,
    "vitest": _resolve_vitest,
    "tck": _resolve_tck,
}


def resolve_test_id(test_id, ctx):
    """None si la prueba existe (o pasó, para TCK); si no, el motivo."""
    form, separator, reference = test_id.partition(":")
    resolver = RESOLVERS.get(form)
    if not separator or resolver is None:
        return f"{test_id}: forma de test_id no soportada"
    try:
        return resolver(reference, ctx)
    except (LookupError, OSError, SyntaxError, ValueError) as error:
        return f"{test_id}: {error}"


def check_location(location, ctx):
    """None si la ubicación existe dentro del repositorio."""
    path = _safe_path(ctx.repo_root, location)
    if path is None or not path.exists():
        return f"muninn_location inexistente o fuera del repositorio: {location}"
    return None


def serialize(overlay):
    """Forma canónica: la única aceptada en el repositorio."""
    return json.dumps(overlay, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def _shape_errors(overlay):
    errors = []
    entries = overlay.get("entries", {})
    rules = overlay.get("rules", [])
    if not isinstance(entries, dict):
        errors.append("entries debe ser un objeto")
    else:
        for identifier, entry in entries.items():
            if not isinstance(entry, dict):
                errors.append(f"entries[{identifier}] debe ser un objeto")
    if not isinstance(rules, list):
        errors.append("rules debe ser una lista")
    else:
        for index, rule in enumerate(rules):
            if not isinstance(rule, dict):
                errors.append(f"rules[{index}] debe ser un objeto")
    return errors


def load_overlay(path):
    """Lee la capa y rechaza versiones desconocidas o formato no canónico."""
    text = Path(path).read_text(encoding="utf-8")
    try:
        overlay = json.loads(text)
    except json.JSONDecodeError as error:
        raise OverlayError([f"{path}: JSON inválido ({error})"]) from error
    if not isinstance(overlay, dict) or overlay.get("schema_version") != SCHEMA_VERSION:
        raise OverlayError([f"{path}: schema_version debe ser {SCHEMA_VERSION}"])
    if text != serialize(overlay):
        raise OverlayError([f"{path}: formato no canónico; regenerar con serialize()"])
    errors = _shape_errors(overlay)
    if errors:
        raise OverlayError([f"{path}: {error}" for error in errors])
    return overlay


def _blank(value):
    return not isinstance(value, str) or not value.strip()


def _check_fields(label, item, errors):
    """Campos obligatorios según estado, comunes a entradas y reglas."""
    status = item.get("status")
    if status not in STATUSES:
        errors.append(f"{label}: estado desconocido {status!r}")
        return False
    for key in ("muninn_location", "test_id"):
        value = item.get(key, [])
        if not isinstance(value, list) or not all(isinstance(v, str) for v in value):
            errors.append(f"{label}: {key} debe ser una lista de textos")
            return False
    if status in ("implementado", "parcial"):
        if not item.get("muninn_location"):
            errors.append(f"{label}: {status} requiere muninn_location")
        if not item.get("test_id"):
            errors.append(f"{label}: {status} requiere test_id")
    return True


def _check_links(label, item, ctx, errors):
    """Las ubicaciones y pruebas citadas deben existir en el repositorio."""
    for location in item.get("muninn_location", ()):
        error = check_location(location, ctx)
        if error:
            errors.append(f"{label}: {error}")
    for test_id in item.get("test_id", ()):
        error = resolve_test_id(test_id, ctx)
        if error:
            errors.append(f"{label}: {error}")


def _check_entries(rows, entries, ctx, errors):
    ids = {row["id"] for row in rows}
    for identifier, entry in sorted(entries.items()):
        if entry.get("status") != "implementado" and _blank(entry.get("reason")):
            errors.append(f"{identifier}: {entry.get('status')} requiere reason")
        if identifier not in ids:
            errors.append(f"{identifier}: entrada sin fila en el inventario (id huérfano)")
        if _check_fields(identifier, entry, errors):
            _check_links(identifier, entry, ctx, errors)


def _check_rules(rows, rules, ctx, errors):
    """Cada regla válida debe coincidir exactamente con `expected_count` filas."""
    valid = []
    for rule in rules:
        label = f"regla {rule.get('id', '?')}"
        if _blank(rule.get("reason")):
            errors.append(f"{label}: requiere reason")
        if _blank(rule.get("id")) or _blank(rule.get("match")):
            errors.append(f"{label}: requiere id y match")
            continue
        if not isinstance(rule.get("expected_count"), int):
            errors.append(f"{label}: requiere expected_count entero")
            continue
        if not _check_fields(label, rule, errors):
            continue
        actual = sum(1 for row in rows if _rule_matches(rule, row))
        if actual != rule["expected_count"]:
            errors.append(f"{label}: expected_count {rule['expected_count']}, coinciden {actual}")
        _check_links(label, rule, ctx, errors)
        valid.append(rule)
    return valid


def _check_overlaps(rows, entries, rules, errors):
    """Una fila sin entrada exacta no puede depender del orden de las reglas."""
    for row in rows:
        if row["id"] in entries:
            continue
        matched = [rule["id"] for rule in rules if _rule_matches(rule, row)]
        if len(matched) > 1:
            errors.append(f"{row['id']}: varias reglas coinciden ({', '.join(matched)})")


def validate(rows, overlay, ctx):
    """Todos los errores de coherencia de la capa frente al inventario y los pins."""
    errors = []
    for key, expected in (("oracle_commit", ctx.oracle_commit), ("tck_commit", ctx.tck_commit)):
        if overlay.get(key) != expected:
            errors.append(f"{key}: {overlay.get(key)!r} no coincide con el pin {expected}")
    errors.extend(_shape_errors(overlay))
    # Los miembros o contenedores mal formados ya están reportados; se omiten
    # para seguir validando los hermanos bien formados.
    entries = overlay.get("entries", {})
    if not isinstance(entries, dict):
        entries = {}
    entries = {key: value for key, value in entries.items() if isinstance(value, dict)}
    rules = overlay.get("rules", [])
    if not isinstance(rules, list):
        rules = []
    _check_entries(rows, entries, ctx, errors)
    rules = _check_rules(rows, [rule for rule in rules if isinstance(rule, dict)], ctx, errors)
    _check_overlaps(rows, entries, rules, errors)
    return errors


def _rule_matches(rule, row):
    if "reference_mode" in rule and rule["reference_mode"] != row["reference_mode"]:
        return False
    return fnmatchcase(row["id"], rule["match"])


def _joined(values):
    return ";".join(values)


def _set_status(row, status, reason="", locations=(), tests=()):
    row["status"] = status
    row["parity_level"] = PARITY_LEVEL[status]
    row["muninn_location"] = _joined(locations)
    row["test_id"] = _joined(tests)
    row["gap_reason"] = reason if status != "implementado" else ""


def _status_of(item):
    return (item["status"], item.get("reason", ""),
            item.get("muninn_location", ()), item.get("test_id", ()))


def apply(rows, overlay, ctx):
    """Devuelve filas nuevas con el estado de Muninn unido; no muta la entrada."""
    errors = validate(rows, overlay, ctx)
    if errors:
        raise OverlayError(errors)
    entries = overlay.get("entries", {})
    rules = overlay.get("rules", [])
    result = []
    for original in rows:
        current = dict(original)
        entry = entries.get(current["id"])
        matched = next((rule for rule in rules if _rule_matches(rule, current)), None)
        if entry is not None:
            _set_status(current, *_status_of(entry))
        elif matched is not None:
            _set_status(current, *_status_of(matched))
        else:
            _set_status(current, "no_implementado", DEFAULT_GAP)
        result.append(current)
    return result


OPEN_STATUSES = ("no_implementado", "parcial")


def report(rows, module_of):
    """Totales por estado, modo y módulo; la paridad medida cuenta implementado y no_aplica."""
    by_status, by_mode, by_module, not_applicable = {}, {}, {}, {}
    open_rows = []
    for current in rows:
        status, module = current["status"], module_of(current["id"])
        by_status[status] = by_status.get(status, 0) + 1
        by_mode[current["reference_mode"]] = by_mode.get(current["reference_mode"], 0) + 1
        counts = by_module.setdefault(module, {})
        counts[status] = counts.get(status, 0) + 1
        if status == "no_aplica":
            not_applicable[module] = not_applicable.get(module, 0) + 1
        if status in OPEN_STATUSES:
            open_rows.append(current["id"])
    closed = by_status.get("implementado", 0) + by_status.get("no_aplica", 0)
    total = len(rows)
    return {
        "total": total,
        "measured_percent": round(100 * closed / total, 1) if total else 0.0,
        "by_status": by_status,
        "by_reference_mode": by_mode,
        "by_module": by_module,
        "no_aplica_by_module": not_applicable,
        "open_rows": open_rows,
    }
