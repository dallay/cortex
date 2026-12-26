#!/usr/bin/env python3
"""Sembrado único de la capa de estado de paridad a partir de evidencia existente.

No forma parte de CI: se ejecuta una vez, su salida se revisa a mano y la capa
resultante (`parity-status.json`) es la que valida `ci-muninn-parity`.

Fuentes:

1. Filas SPEC del TCK: los nodos declarados en `inventory-test-traceability.json`
   que pasaron en el recibo nativo fijado. Todos pasan → `implementado`; solo
   algunos → `parcial`, con los que faltan en el motivo.
2. Filas de API: las asociaciones `mapped_reference_test` de
   `api-test-traceability.json`. El TCK ejerce la API solo a través de su
   `ReferenceAdapter` y no cubre toda la firma, así que como mucho son `parcial`.
3. Reglas `no_aplica` curadas (`CURATED_RULES`), con el conteo fijado desde el inventario.

Una fila nunca queda `implementado` ni `parcial` sin una prueba que resuelva.
"""

import argparse
import csv
from dataclasses import dataclass, field
from fnmatch import fnmatchcase
import json
from pathlib import Path
import sys

import parity_status
from reference import checkout_path


ROOT = Path(__file__).resolve().parents[2]
RECEIPT = ".agents/sdd/changes/muninn-integrity-ci-and-evidence-foundation/evidence/tck-2026-12-19.json"
TCK_PREFIX = "tck/tests/"

# Código Muninn que ejerce cada módulo del TCK a través del puente.
TCK_LOCATIONS = {
    "v1/test_schema.py": ["crates/muninn/neo4j/src/schema.rs", "crates/muninn/neo4j/src/migrations.rs"],
    "v1/test_short_term.py": ["crates/muninn/application/src/short_term.rs",
                              "crates/muninn/neo4j/src/short_term.rs"],
    "v1/test_long_term.py": ["crates/muninn/application/src/long_term.rs",
                             "crates/muninn/neo4j/src/long_term.rs"],
    "v1/test_reasoning.py": ["crates/muninn/application/src/reasoning.rs",
                             "crates/muninn/neo4j/src/reasoning.rs"],
    "v1/test_cross_memory.py": ["crates/muninn/application/src/client.rs"],
}
# Equivalente Muninn de cada módulo de la API de referencia.
API_LOCATIONS = {
    "src/neo4j_agent_memory/__init__.py": ["crates/muninn/application/src/client.rs"],
    "src/neo4j_agent_memory/memory/short_term.py": ["crates/muninn/application/src/short_term.rs"],
    "src/neo4j_agent_memory/memory/long_term.py": ["crates/muninn/application/src/long_term.rs"],
    "src/neo4j_agent_memory/memory/reasoning.py": ["crates/muninn/application/src/reasoning.rs"],
}
API_REASON = ("Ejercida solo de forma indirecta: los casos TCK citados pasaron contra Muninn a través "
              "del puente y del ReferenceAdapter, pero no cubren todas las opciones de la firma 0.9.0.")
# Sin reglas `no_aplica` en el sembrado inicial: cada candidato revisado (p. ej. los
# context managers de Python) tiene superficie prevista en el plan (SDK Rust, cliente
# Python REST) o semántica propia, y una regla en bloque escondería huecos reales.
CURATED_RULES = []


@dataclass
class Seed:
    entries: dict = field(default_factory=dict)
    rules: list = field(default_factory=list)
    skipped: list = field(default_factory=list)


def _tck_test(receipt, node):
    return f"tck:{receipt}#{node.removeprefix(TCK_PREFIX)}"


def _locations(tests):
    locations = []
    for test in tests:
        module = test.partition("#")[2].split("::")[0]
        for location in TCK_LOCATIONS.get(module, ()):
            if location not in locations:
                locations.append(location)
    return locations


def _seed_spec(ids, inventory_trace, receipt, resolve, result):
    for item in inventory_trace.get("entries", []):
        identifier = item["id"]
        nodes = [test["nodeid"] for test in item.get("tests", [])]
        if not nodes:
            continue
        if identifier not in ids:
            result.skipped.append(f"{identifier}: sin fila en el inventario 0.9.0")
            continue
        tests = [_tck_test(receipt, node) for node in nodes]
        passing = [test for test in tests if resolve(test) is None]
        failing = [test for test in tests if test not in passing]
        locations = _locations(passing)
        if not passing or not locations:
            result.skipped.append(f"{identifier}: ningún nodo TCK resuelve")
            continue
        entry = {"status": "implementado", "muninn_location": locations, "test_id": passing}
        if failing:
            missing = ", ".join(test.partition("#")[2] for test in failing)
            entry.update(status="parcial", reason=f"Nodos TCK sin pasar en el recibo nativo: {missing}")
        result.entries[identifier] = entry


def _seed_api(ids, api_trace, receipt, resolve, result):
    grouped = {}
    for item in api_trace.get("entries", []):
        if item.get("kind") != "mapped_reference_test":
            continue
        grouped.setdefault(item["inventory_id"], []).append(item)
    for identifier, items in sorted(grouped.items()):
        if identifier not in ids:
            result.skipped.append(f"{identifier}: sin fila en el inventario 0.9.0")
            continue
        locations = API_LOCATIONS.get(identifier.split(":")[1])
        if not locations:
            result.skipped.append(f"{identifier}: sin módulo Muninn equivalente conocido")
            continue
        tests = sorted({_tck_test(receipt, item["test"]["nodeid"]) for item in items})
        passing = [test for test in tests if resolve(test) is None]
        if not passing:
            result.skipped.append(f"{identifier}: ninguna prueba TCK asociada resuelve")
            continue
        result.entries[identifier] = {"status": "parcial", "muninn_location": list(locations),
                                      "test_id": passing, "reason": API_REASON}


def _seed_rules(rows, rules, result):
    for rule in rules:
        # Mismo criterio que `parity_status._check_rules`: cuenta todas las filas.
        count = sum(1 for row in rows if fnmatchcase(row["id"], rule["match"]))
        if count == 0:
            result.skipped.append(f"regla {rule['id']}: no coincide con ninguna fila")
            continue
        result.rules.append({**rule, "expected_count": count})


def seed(rows, inventory_trace, api_trace, receipt, resolve, rules=CURATED_RULES):
    """Entradas y reglas sembradas, más lo descartado para la revisión manual."""
    result = Seed()
    ids = {row["id"] for row in rows}
    _seed_spec(ids, inventory_trace, receipt, resolve, result)
    _seed_api(ids, api_trace, receipt, resolve, result)
    _seed_rules(rows, rules, result)
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--sources", type=Path, required=True,
                        help="Raíz con los checkouts fijados (como $MUNINN_REFERENCE_ROOT)")
    parser.add_argument("--references", type=Path, default=ROOT / "dev/muninn/parity-references.json")
    parser.add_argument("--matrix", type=Path, default=ROOT / "docs/muninn/specs/parity-matrix.csv")
    parser.add_argument("--output", type=Path, default=ROOT / "docs/muninn/specs/parity-status.json")
    args = parser.parse_args(argv)

    references = json.loads(args.references.read_text(encoding="utf-8"))
    oracle, tck = references["agent-memory"], references["agent-memory-tck"]
    ctx = parity_status.Context(
        repo_root=ROOT, tck_root=checkout_path(args.sources, "agent-memory-tck", tck),
        oracle_commit=oracle["commit"], tck_commit=tck["commit"])
    with args.matrix.open(encoding="utf-8", newline="") as handle:
        rows = list(csv.DictReader(handle))
    specs = ROOT / "docs/muninn/specs"
    result = seed(rows,
                  json.loads((specs / "inventory-test-traceability.json").read_text(encoding="utf-8")),
                  json.loads((specs / "api-test-traceability.json").read_text(encoding="utf-8")),
                  RECEIPT, lambda test: parity_status.resolve_test_id(test, ctx))
    overlay = {"schema_version": parity_status.SCHEMA_VERSION, "oracle_commit": ctx.oracle_commit,
               "tck_commit": ctx.tck_commit, "entries": result.entries, "rules": result.rules}
    errors = parity_status.validate(rows, overlay, ctx)
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    args.output.write_text(parity_status.serialize(overlay), encoding="utf-8")
    for line in result.skipped:
        print(f"descartado: {line}")
    print(f"entradas: {len(result.entries)}; reglas: {len(result.rules)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
