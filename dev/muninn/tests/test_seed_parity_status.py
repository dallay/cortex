"""Pruebas del sembrado de la capa de estado; sin red, Docker ni Neo4j."""

import importlib.util
from pathlib import Path
import sys
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "seed_parity_status.py"
RECEIPT = "evidence/tck.json"
SCHEMA_NODE = "tck/tests/v1/test_schema.py::TestSchema::test_creates_conversation"
SHORT_NODE = "tck/tests/v1/test_short_term.py::TestAddMessage::test_returns_message"
LONG_NODE = "tck/tests/v1/test_long_term.py::TestAddEntity::test_adds_entity"


def load():
    sys.path.insert(0, str(SCRIPT.parent))
    spec = importlib.util.spec_from_file_location("seed_parity_status", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def row(identifier, mode="declaracion_estatica"):
    return {"id": identifier, "reference_mode": mode}


def tck(node):
    return f"tck:{RECEIPT}#{node.removeprefix('tck/tests/')}"


def inventory(*links):
    entries = {}
    for identifier, node in links:
        entries.setdefault(identifier, {"id": identifier, "tests": []})
        entries[identifier]["tests"].append({"nodeid": node})
    return {"entries": list(entries.values())}


def api_entry(identifier, node, kind="mapped_reference_test"):
    return {"inventory_id": identifier, "kind": kind,
            "coverage_limits": ["Solo vía ReferenceAdapter."],
            "test": {"nodeid": node}}


class SeedTests(unittest.TestCase):
    def setUp(self):
        self.module = load()
        self.failing = set()

    def resolve(self, test_id):
        return f"{test_id}: no pasó" if test_id in self.failing else None

    def seed(self, rows, inventory_trace=None, api_trace=None, rules=()):
        return self.module.seed(
            rows, inventory_trace or {"entries": []}, api_trace or {"entries": []},
            RECEIPT, self.resolve, rules)

    def test_spec_row_with_passing_tck_node_is_implemented(self):
        result = self.seed([row("SPEC-1.1.1", "normativo_TCK")],
                           inventory(("SPEC-1.1.1", SCHEMA_NODE)))
        entry = result.entries["SPEC-1.1.1"]
        self.assertEqual(entry["status"], "implementado")
        self.assertEqual(entry["test_id"], [tck(SCHEMA_NODE)])
        self.assertTrue(entry["muninn_location"])

    def test_row_is_never_implemented_without_a_resolvable_test(self):
        self.failing.add(tck(SCHEMA_NODE))
        result = self.seed([row("SPEC-1.1.1", "normativo_TCK")],
                           inventory(("SPEC-1.1.1", SCHEMA_NODE)))
        self.assertNotIn("SPEC-1.1.1", result.entries)
        self.assertTrue(any("SPEC-1.1.1" in line for line in result.skipped))

    def test_spec_row_with_some_failing_nodes_is_partial(self):
        self.failing.add(tck(LONG_NODE))
        result = self.seed([row("SPEC-3.1.1", "normativo_TCK")],
                           inventory(("SPEC-3.1.1", SHORT_NODE), ("SPEC-3.1.1", LONG_NODE)))
        entry = result.entries["SPEC-3.1.1"]
        self.assertEqual(entry["status"], "parcial")
        self.assertEqual(entry["test_id"], [tck(SHORT_NODE)])
        self.assertIn(LONG_NODE.removeprefix("tck/tests/"), entry["reason"])

    def test_link_to_a_row_missing_from_the_inventory_is_reported(self):
        result = self.seed([], inventory(("SPEC-9.9.9", SCHEMA_NODE)))
        self.assertEqual(result.entries, {})
        self.assertTrue(any("SPEC-9.9.9" in line for line in result.skipped))

    def test_api_row_covered_through_the_adapter_is_only_partial(self):
        identifier = "api:src/neo4j_agent_memory/memory/short_term.py:ShortTermMemory.add_message"
        result = self.seed([row(identifier)], api_trace={"entries": [api_entry(identifier, SHORT_NODE)]})
        entry = result.entries[identifier]
        self.assertEqual(entry["status"], "parcial")
        self.assertEqual(entry["test_id"], [tck(SHORT_NODE)])
        self.assertEqual(entry["muninn_location"], ["crates/muninn/application/src/short_term.rs"])
        self.assertIn("ReferenceAdapter", entry["reason"])

    def test_api_entries_that_are_not_mapped_tests_are_ignored(self):
        identifier = "api:src/neo4j_agent_memory/memory/short_term.py:ShortTermMemory.add_message"
        result = self.seed([row(identifier)], api_trace={
            "entries": [api_entry(identifier, SHORT_NODE, kind="planned_test")]})
        self.assertEqual(result.entries, {})

    def test_api_row_without_a_known_muninn_module_is_reported(self):
        identifier = "api:src/neo4j_agent_memory/nams/client.py:NamsClient.add_message"
        result = self.seed([row(identifier)], api_trace={"entries": [api_entry(identifier, SHORT_NODE)]})
        self.assertNotIn(identifier, result.entries)
        self.assertTrue(any(identifier in line for line in result.skipped))

    def test_rule_count_is_pinned_from_the_inventory(self):
        rows = [row("api:src/a.py:Client.__aenter__"), row("api:src/a.py:Client.__aexit__"),
                row("api:src/a.py:Client.connect")]
        rule = {"id": "ctx", "match": "api:*.__aenter__", "status": "no_aplica", "reason": "r"}
        result = self.seed(rows, rules=[rule])
        self.assertEqual(result.rules[0]["expected_count"], 1)

    def test_rule_count_honours_the_reference_mode_filter(self):
        rows = [row("api:src/a.py:Client.__aenter__"),
                row("api:src/b.py:Recorder.__aenter__", mode="tipo_estatico")]
        rule = {"id": "ctx", "match": "api:*.__aenter__", "reference_mode": "tipo_estatico",
                "status": "no_aplica", "reason": "r"}
        result = self.seed(rows, rules=[rule])
        self.assertEqual(result.rules[0]["expected_count"], 1)

    def test_rule_matching_no_row_is_dropped_and_reported(self):
        rule = {"id": "nada", "match": "api:*.__nothing__", "status": "no_aplica", "reason": "r"}
        result = self.seed([row("api:src/a.py:Client.connect")], rules=[rule])
        self.assertEqual(result.rules, [])
        self.assertTrue(any("nada" in line for line in result.skipped))


if __name__ == "__main__":
    unittest.main()
