"""Pruebas de la capa de estado de paridad; sin red, Docker ni Neo4j."""

import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "parity_status.py"
ORACLE = "4" * 40
TCK = "b" * 40


def load():
    spec = importlib.util.spec_from_file_location("parity_status", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    sys.modules["parity_status"] = module
    spec.loader.exec_module(module)
    return module


def row(identifier, mode="declaracion_estatica"):
    return {
        "id": identifier, "capability": "cap", "source_ref": "ref",
        "reference_mode": mode, "parity_level": "por_verificar",
        "muninn_location": "", "test_id": "", "status": "no_implementado",
        "gap_reason": "Inventario estático; faltan contrato ejecutado e implementación Muninn",
    }


def overlay(entries=None, rules=None):
    return {"schema_version": 1, "oracle_commit": ORACLE, "tck_commit": TCK,
            "entries": entries or {}, "rules": rules or []}


class Workspace:
    """Repositorio temporal con un test Rust resoluble."""

    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        test = self.root / "crates/muninn/neo4j/tests/bolt.rs"
        test.parent.mkdir(parents=True)
        test.write_text("#[tokio::test]\nasync fn connects() {}\n", encoding="utf-8")
        src = self.root / "crates/muninn/application/src/client.rs"
        src.parent.mkdir(parents=True)
        src.write_text("pub struct MemoryClient;\n", encoding="utf-8")

    def context(self, module, tck_root=None):
        return module.Context(repo_root=self.root, tck_root=tck_root,
                              oracle_commit=ORACLE, tck_commit=TCK)

    def close(self):
        self.tmp.cleanup()


IMPLEMENTED = {
    "status": "implementado",
    "muninn_location": ["crates/muninn/application/src/client.rs"],
    "test_id": ["cargo:crates/muninn/neo4j/tests/bolt.rs::connects"],
}


class JoinTests(unittest.TestCase):
    def setUp(self):
        self.module = load()
        self.workspace = Workspace()
        self.ctx = self.workspace.context(self.module)

    def tearDown(self):
        self.workspace.close()

    def test_unlisted_row_is_not_implemented_with_empty_links(self):
        result = self.module.apply([row("api:a.py:f")], overlay(), self.ctx)
        self.assertEqual(result[0]["status"], "no_implementado")
        self.assertEqual(result[0]["muninn_location"], "")
        self.assertEqual(result[0]["test_id"], "")
        self.assertEqual(result[0]["parity_level"], "por_verificar")

    def test_exact_entry_overrides_matching_rule(self):
        rows = [row("api:a.py:C.__aenter__"), row("api:a.py:C.__aexit__")]
        rules = [{"id": "dunders", "match": "api:*:*.__a*__", "status": "no_aplica",
                  "reason": "Protocolo Python", "expected_count": 2}]
        result = self.module.apply(
            rows, overlay({"api:a.py:C.__aenter__": IMPLEMENTED}, rules), self.ctx)
        by_id = {r["id"]: r for r in result}
        self.assertEqual(by_id["api:a.py:C.__aenter__"]["status"], "implementado")
        self.assertEqual(by_id["api:a.py:C.__aenter__"]["test_id"],
                         "cargo:crates/muninn/neo4j/tests/bolt.rs::connects")
        self.assertEqual(by_id["api:a.py:C.__aenter__"]["parity_level"], "verificado_estatico")
        self.assertEqual(by_id["api:a.py:C.__aexit__"]["status"], "no_aplica")
        self.assertEqual(by_id["api:a.py:C.__aexit__"]["gap_reason"], "Protocolo Python")

    def test_overlapping_rules_fail_naming_row_and_rules(self):
        rules = [
            {"id": "one", "match": "api:*", "status": "no_aplica", "reason": "r", "expected_count": 1},
            {"id": "two", "match": "api:a.py:*", "status": "no_aplica", "reason": "r",
             "expected_count": 1},
        ]
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply([row("api:a.py:f")], overlay(rules=rules), self.ctx)
        message = str(raised.exception)
        self.assertIn("api:a.py:f", message)
        self.assertIn("one", message)
        self.assertIn("two", message)

    def test_rule_reference_mode_filter_limits_matches(self):
        rows = [row("api:a.py:f"), row("type:a.py:f", mode="tipo_estatico")]
        rules = [{"id": "types", "match": "*", "reference_mode": "tipo_estatico",
                  "status": "no_aplica", "reason": "r", "expected_count": 1}]
        result = self.module.apply(rows, overlay(rules=rules), self.ctx)
        self.assertEqual([r["status"] for r in result], ["no_implementado", "no_aplica"])

    def test_upstream_columns_are_not_changed(self):
        original = row("api:a.py:f")
        result = self.module.apply([dict(original)], overlay({"api:a.py:f": IMPLEMENTED}), self.ctx)
        for column in ("id", "capability", "source_ref", "reference_mode"):
            self.assertEqual(result[0][column], original[column])


class IntegrityTests(unittest.TestCase):
    def setUp(self):
        self.module = load()
        self.workspace = Workspace()
        self.ctx = self.workspace.context(self.module)

    def tearDown(self):
        self.workspace.close()

    def assert_rejected(self, document, fragment, rows=None):
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply(rows or [row("api:a.py:f")], document, self.ctx)
        self.assertIn(fragment, str(raised.exception))

    def test_entry_for_unknown_row_is_orphaned(self):
        self.assert_rejected(overlay({"api:gone.py:f": {"status": "no_aplica", "reason": "r"}}),
                             "api:gone.py:f")

    def test_rule_count_drift_reports_expected_and_actual(self):
        rows = [row(f"api:a.py:f{n}") for n in range(3)]
        rules = [{"id": "all", "match": "api:*", "status": "no_aplica", "reason": "r",
                  "expected_count": 2}]
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply(rows, overlay(rules=rules), self.ctx)
        self.assertIn("all", str(raised.exception))
        self.assertIn("2", str(raised.exception))
        self.assertIn("3", str(raised.exception))

    def test_rule_without_expected_count_is_rejected(self):
        rules = [{"id": "r", "match": "api:*", "status": "no_aplica", "reason": "r"}]
        self.assert_rejected(overlay(rules=rules), "expected_count")

    def test_implemented_entry_without_test_is_rejected(self):
        entry = {"status": "implementado",
                 "muninn_location": ["crates/muninn/application/src/client.rs"]}
        self.assert_rejected(overlay({"api:a.py:f": entry}), "test_id")

    def test_partial_entry_without_location_is_rejected(self):
        entry = {"status": "parcial", "reason": "r",
                 "test_id": ["cargo:crates/muninn/neo4j/tests/bolt.rs::connects"]}
        self.assert_rejected(overlay({"api:a.py:f": entry}), "muninn_location")

    def test_not_applicable_entry_without_reason_is_rejected(self):
        self.assert_rejected(overlay({"api:a.py:f": {"status": "no_aplica"}}), "reason")

    def test_rule_without_reason_is_rejected(self):
        rules = [{"id": "r", "match": "api:*", "status": "no_aplica", "reason": "  ",
                  "expected_count": 1}]
        self.assert_rejected(overlay(rules=rules), "reason")

    def test_implemented_rule_requires_nonblank_reason(self):
        rule = dict(IMPLEMENTED, id="all", match="api:*", expected_count=1)
        self.assert_rejected(overlay(rules=[rule]), "reason")
        self.assert_rejected(overlay(rules=[dict(rule, reason="  ")]), "reason")

    def test_invalid_members_are_reported_with_pin_errors(self):
        document = overlay({"api:a.py:f": None}, [None])
        document["oracle_commit"] = "9" * 40
        errors = self.module.validate([row("api:a.py:f")], document, self.ctx)
        self.assertEqual(len(errors), 3)
        self.assert_rejected(document, "api:a.py:f")
        self.assert_rejected(document, "rules[0]")

    def test_malformed_members_do_not_hide_sibling_errors(self):
        document = overlay({"api:gone.py:f": {"status": "no_aplica", "reason": "r"},
                            "api:a.py:f": {"status": "no_aplica"},
                            "api:b.py:f": None},
                           [None, {"id": "x", "match": "api:c*", "status": "no_aplica",
                                   "reason": "r", "expected_count": 1}])
        rows = [row("api:a.py:f"), row("api:b.py:f")]
        errors = "\n".join(self.module.validate(rows, document, self.ctx))
        for fragment in ("entries[api:b.py:f]", "rules[0]", "api:gone.py:f",
                         "api:a.py:f: no_aplica requiere reason", "regla x: expected_count"):
            self.assertIn(fragment, errors)

    def test_malformed_container_does_not_hide_other_container(self):
        document = dict(overlay({"api:gone.py:f": {"status": "no_aplica", "reason": "r"}}),
                        rules={})
        errors = "\n".join(self.module.validate([row("api:a.py:f")], document, self.ctx))
        self.assertIn("rules debe ser una lista", errors)
        self.assertIn("api:gone.py:f", errors)

    def test_unknown_status_is_rejected(self):
        self.assert_rejected(overlay({"api:a.py:f": {"status": "hecho", "reason": "r"}}), "hecho")

    def test_commits_must_match_pins(self):
        document = overlay()
        document["oracle_commit"] = "9" * 40
        self.assert_rejected(document, "oracle_commit")

    def test_links_must_be_lists_of_strings(self):
        entry = dict(IMPLEMENTED, muninn_location="crates/muninn/application/src/client.rs")
        self.assert_rejected(overlay({"api:a.py:f": entry}), "lista")

    def test_overlap_is_reported_with_other_errors(self):
        rules = [
            {"id": "one", "match": "api:*", "status": "no_aplica", "reason": "r", "expected_count": 1},
            {"id": "two", "match": "api:a*", "status": "no_aplica", "reason": "r", "expected_count": 1},
        ]
        document = overlay({"api:gone.py:f": {"status": "no_aplica", "reason": "r"}}, rules)
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply([row("api:a.py:f")], document, self.ctx)
        self.assertEqual(len(raised.exception.errors), 2)

    def test_all_errors_are_reported_together(self):
        document = overlay({"api:gone.py:f": {"status": "no_aplica", "reason": "r"},
                            "api:a.py:f": {"status": "no_aplica"}})
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply([row("api:a.py:f")], document, self.ctx)
        self.assertEqual(len(raised.exception.errors), 2)


RECEIPT = ".agents/evidence/tck.json"
SCHEMA_NODE = "v1/test_schema.py::TestSchema::test_first_message_creates_conversation"
LONG_TERM_NODE = "v1/test_long_term.py::TestEntities::test_add_entity"


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class ResolverTests(unittest.TestCase):
    def setUp(self):
        self.module = load()
        self.workspace = Workspace()
        root = self.workspace.root
        self.tck = root / "tck-checkout"
        write(self.tck / "tck/tests/v1/test_schema.py",
              "import pytest\n\n@pytest.mark.bronze\nclass TestSchema:\n"
              "    def test_first_message_creates_conversation(self):\n        pass\n")
        write(self.tck / "tck/tests/v1/test_long_term.py",
              "import pytest\n\n@pytest.mark.silver\nclass TestEntities:\n"
              "    def test_add_entity(self):\n        pass\n")
        write(root / "dev/muninn/tests/test_tool.py",
              "class ToolTests:\n    def test_runs(self):\n        pass\n\ndef test_free():\n    pass\n")
        write(root / "packages/muninn-ts/test/client.test.ts",
              'describe("client", () => {\n  it("adds a message", async () => {});\n});\n')
        self.receipt = {
            "tck_commit": TCK,
            "native": {"profiles": {
                "bronze": {"valid": True, "failed": 0, "nonpassing_cases": []},
                "silver-long-term": {"valid": True, "failed": 1,
                                     "nonpassing_cases": [
                                         {"nodeid": LONG_TERM_NODE, "outcome": "failed"}
                                     ]},
            }},
            "diagnostic": {"profiles": {"silver-long-term": {"valid": True, "failed": 0,
                                                             "nonpassing_cases": []}}},
        }
        self.write_receipt()
        self.ctx = self.workspace.context(self.module, tck_root=self.tck)

    def write_receipt(self):
        import json
        write(self.workspace.root / RECEIPT, json.dumps(self.receipt))

    def tearDown(self):
        self.workspace.close()

    def resolve(self, test_id):
        return self.module.resolve_test_id(test_id, self.ctx)

    def test_cargo_test_function_resolves(self):
        self.assertIsNone(self.resolve("cargo:crates/muninn/neo4j/tests/bolt.rs::connects"))

    def test_missing_cargo_function_is_reported(self):
        error = self.resolve("cargo:crates/muninn/neo4j/tests/bolt.rs::does_not_exist")
        self.assertIn("does_not_exist", error)

    def test_cargo_function_without_test_attribute_does_not_resolve(self):
        write(self.workspace.root / "crates/muninn/neo4j/tests/helper.rs", "fn helper() {}\n")
        self.assertIsNotNone(self.resolve("cargo:crates/muninn/neo4j/tests/helper.rs::helper"))

    def test_cargo_nested_method_does_not_inherit_test_attribute(self):
        write(self.workspace.root / "manifest.rs",
              "#[test]\n#[allow(dead_code)]\nfn rejects_unlisted_files() {\n"
              "    struct Reader;\n    impl Read for Reader {\n"
              "        fn read(&mut self, buf: &mut [u8]) -> Result<usize> { Ok(0) }\n"
              "    }\n}\n")
        self.assertIsNone(self.resolve("cargo:manifest.rs::rejects_unlisted_files"))
        self.assertIsNotNone(self.resolve("cargo:manifest.rs::read"))

    def test_cargo_multiline_test_attribute_resolves(self):
        write(self.workspace.root / "multi.rs",
              "#[tokio::test(\n    flavor = \"multi_thread\",\n)]\nasync fn concurrent() {}\n")
        self.assertIsNone(self.resolve("cargo:multi.rs::concurrent"))

    def test_cargo_multiline_attribute_of_earlier_function_is_not_inherited(self):
        write(self.workspace.root / "multi.rs",
              "#[tokio::test(\n    flavor = \"multi_thread\",\n)]\nasync fn first() {}\n"
              "fn second() {}\n")
        self.assertIsNotNone(self.resolve("cargo:multi.rs::second"))

    def test_pytest_method_and_function_resolve(self):
        self.assertIsNone(self.resolve("pytest:dev/muninn/tests/test_tool.py::ToolTests::test_runs"))
        self.assertIsNone(self.resolve("pytest:dev/muninn/tests/test_tool.py::test_free"))
        self.assertIsNotNone(self.resolve("pytest:dev/muninn/tests/test_tool.py::ToolTests::nope"))

    def test_vitest_named_test_resolves(self):
        path = "packages/muninn-ts/test/client.test.ts"
        self.assertIsNone(self.resolve(f"vitest:{path}#adds a message"))
        self.assertIsNotNone(self.resolve(f"vitest:{path}#removes a message"))

    def test_tck_node_passing_in_native_receipt_resolves(self):
        self.assertIsNone(self.resolve(f"tck:{RECEIPT}#{SCHEMA_NODE}"))

    def test_tck_node_failed_in_receipt_is_rejected_even_if_diagnostic_passed(self):
        error = self.resolve(f"tck:{RECEIPT}#{LONG_TERM_NODE}")
        self.assertIn(LONG_TERM_NODE, error)

    def test_tck_nonpassing_node_is_rejected_even_with_zero_failures(self):
        self.receipt["native"]["profiles"]["silver-long-term"]["failed"] = 0
        self.write_receipt()
        self.assertIsNotNone(self.resolve(f"tck:{RECEIPT}#{LONG_TERM_NODE}"))

    def test_tck_other_failure_invalidates_entire_profile(self):
        profile = self.receipt["native"]["profiles"]["silver-long-term"]
        profile["nonpassing_cases"][0]["nodeid"] = "v1/test_long_term.py::test_other"
        self.write_receipt()
        self.assertIsNotNone(self.resolve(f"tck:{RECEIPT}#{LONG_TERM_NODE}"))

    def test_tck_receipt_for_other_commit_is_rejected(self):
        self.receipt["tck_commit"] = "c" * 40
        self.write_receipt()
        self.assertIn("tck_commit", self.resolve(f"tck:{RECEIPT}#{SCHEMA_NODE}"))

    def test_tck_node_without_tier_profile_in_receipt_is_rejected(self):
        del self.receipt["native"]["profiles"]["bronze"]
        self.write_receipt()
        self.assertIsNotNone(self.resolve(f"tck:{RECEIPT}#{SCHEMA_NODE}"))

    def test_unknown_test_id_form_is_rejected(self):
        self.assertIn("junit", self.resolve("junit:Foo"))

    def test_paths_outside_repository_are_rejected(self):
        for test_id in ("cargo:../outside.rs::f", "cargo:/etc/passwd::f",
                        "pytest:dev/../../x.py::t"):
            self.assertIsNotNone(self.resolve(test_id), test_id)

    def test_missing_location_fails_overlay(self):
        entry = dict(IMPLEMENTED, muninn_location=["crates/muninn/application/src/removed.rs"])
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply([row("api:a.py:f")], overlay({"api:a.py:f": entry}), self.ctx)
        self.assertIn("removed.rs", str(raised.exception))

    def test_unresolved_test_fails_overlay(self):
        entry = dict(IMPLEMENTED, test_id=["cargo:crates/muninn/neo4j/tests/bolt.rs::nope"])
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.apply([row("api:a.py:f")], overlay({"api:a.py:f": entry}), self.ctx)
        self.assertIn("nope", str(raised.exception))


class LoadOverlayTests(unittest.TestCase):
    def setUp(self):
        self.module = load()
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name) / "parity-status.json"

    def tearDown(self):
        self.tmp.cleanup()

    def test_canonical_document_loads(self):
        self.path.write_text(self.module.serialize(overlay()), encoding="utf-8")
        self.assertEqual(self.module.load_overlay(self.path), overlay())

    def test_invalid_overlay_shapes_are_reported_together(self):
        for entries, rules in (([], None), ({"api:a.py:f": None}, [None])):
            with self.subTest(entries=entries, rules=rules):
                document = dict(overlay(), entries=entries, rules=rules)
                self.path.write_text(self.module.serialize(document), encoding="utf-8")
                with self.assertRaises(self.module.OverlayError) as raised:
                    self.module.load_overlay(self.path)
                self.assertIn("entries", str(raised.exception))
                self.assertIn("rules", str(raised.exception))

    def test_non_canonical_formatting_is_rejected(self):
        self.path.write_text('{"schema_version": 1}', encoding="utf-8")
        with self.assertRaises(self.module.OverlayError) as raised:
            self.module.load_overlay(self.path)
        self.assertIn("canónic", str(raised.exception))

    def test_unsupported_schema_version_is_rejected(self):
        document = overlay()
        document["schema_version"] = 2
        self.path.write_text(self.module.serialize(document), encoding="utf-8")
        with self.assertRaises(self.module.OverlayError):
            self.module.load_overlay(self.path)


class ReportTests(unittest.TestCase):
    def setUp(self):
        self.module = load()

    def rows(self):
        statuses = (["implementado"] * 300 + ["no_aplica"] * 100
                    + ["parcial"] * 50 + ["no_implementado"] * 1250)
        result = []
        for index, status in enumerate(statuses):
            current = row(f"api:{index}", "tipo_estatico" if index % 2 else "declaracion_estatica")
            current["status"] = status
            result.append(current)
        return result

    def module_of(self, identifier):
        return "memory" if int(identifier.split(":")[1]) < 1000 else "nams"

    def test_measured_parity_counts_implemented_and_not_applicable(self):
        report = self.module.report(self.rows(), self.module_of)
        self.assertEqual(report["total"], 1700)
        self.assertEqual(report["measured_percent"], 23.5)
        self.assertEqual(report["by_status"], {"implementado": 300, "no_aplica": 100,
                                               "no_implementado": 1250, "parcial": 50})
        self.assertEqual(report["by_reference_mode"],
                         {"declaracion_estatica": 850, "tipo_estatico": 850})
        self.assertEqual(report["no_aplica_by_module"], {"memory": 100})
        self.assertEqual(sum(report["by_module"]["nams"].values()), 700)
        self.assertEqual(len(report["open_rows"]), 1300)

    def test_empty_inventory_reports_zero_without_dividing(self):
        report = self.module.report([], self.module_of)
        self.assertEqual(report["measured_percent"], 0.0)
        self.assertEqual(report["open_rows"], [])


if __name__ == "__main__":
    unittest.main()
