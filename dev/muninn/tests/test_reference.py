"""Pruebas de las herramientas de referencia sin servicios externos."""

import contextlib
import csv
import importlib.util
import io
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "reference.py"


def load_reference():
    spec = importlib.util.spec_from_file_location("reference", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class InventoryTests(unittest.TestCase):
    def test_overloads_have_one_stable_inventory_id_with_all_signatures(self):
        module = load_reference()
        rows = module.source_rows("agent-memory", "a" * 40, "api.py",
            "def connect(settings: str): ...\ndef connect(settings: int): ...\n")
        self.assertEqual(len(rows), 1)
        self.assertIn("settings: str", rows[0]["capability"])
        self.assertIn("settings: int", rows[0]["capability"])
        self.assertIn("#L1", rows[0]["source_ref"])
        self.assertIn("#L2", rows[0]["source_ref"])

    def test_inventory_keeps_defaults_properties_and_lifecycle(self):
        self.assertTrue(SCRIPT.is_file(), "Falta la herramienta de inventario")
        spec = importlib.util.spec_from_file_location("reference", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        source = '''
class MemoryClient:
    @property
    def short_term(self) -> str:
        return "memory"
    async def get_context(self, query: str, *, limit: int = 10) -> str:
        return query
    async def __aenter__(self):
        return self
    def _private(self):
        pass
'''
        symbols = module.public_symbols(source)
        self.assertEqual([s[0] for s in symbols], [
            "MemoryClient.short_term", "MemoryClient.get_context", "MemoryClient.__aenter__"
        ])
        self.assertIn("limit: int=10", symbols[1][2])
        self.assertIn("property", symbols[0][2])

    def test_rows_include_nested_mcp_and_normative_clauses_without_execution(self):
        module = load_reference()
        source = '''
raise RuntimeError("no ejecutar")
def _register_core_tools(mcp):
    @mcp.tool(annotations=READ_ANNOTATIONS)
    async def memory_search(query: str, limit: int = 10):
        return []
'''
        rows = module.source_rows("agent-memory", "a" * 40, "mcp/_tools.py", source)
        self.assertEqual(len(rows), 1)
        self.assertIn("memory_search", rows[0]["capability"])
        self.assertIn("#L5", rows[0]["source_ref"])
        self.assertEqual(rows[0]["status"], "no_implementado")
        clauses = module.source_rows("agent-memory-tck", "b" * 40, "SPEC.md",
            "- **SPEC-1.1.1**: A message MUST create a node.\n")
        self.assertEqual(clauses[0]["id"], "SPEC-1.1.1")
        self.assertIn("MUST", clauses[0]["capability"])


class RepositoryTests(unittest.TestCase):
    def test_integrity_manifest_rejects_traversal_before_read_or_materialization(self):
        module = load_reference()
        import hashlib

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sources = root / "sources"
            sources.mkdir()
            outside = sources / "outside.py"
            outside.write_bytes(b"outside trusted root\n")
            manifest = {"fixture": {"package_root": "../", "files": {
                "../outside.py": hashlib.sha256(outside.read_bytes()).hexdigest()
            }}}
            destination = root / "materialized"
            from unittest.mock import patch
            original_read_bytes = Path.read_bytes
            reads_outside = []

            def track_reads(path):
                if path == outside:
                    reads_outside.append(path)
                return original_read_bytes(path)

            with patch.object(Path, "read_bytes", track_reads):
                with self.assertRaises(ValueError):
                    module.verify_source_tree(sources, manifest)
                with self.assertRaises(ValueError):
                    module.materialize_sources(sources, manifest, destination)
            self.assertEqual(reads_outside, [])
            self.assertFalse(destination.exists())
            self.assertEqual(outside.read_bytes(), b"outside trusted root\n")

    def test_integrity_manifest_rejects_symlink_escape_before_read_or_materialization(self):
        module = load_reference()
        import hashlib
        from unittest.mock import patch

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sources = root / "sources"
            repository = sources / "fixture"
            outside = root / "outside"
            outside.mkdir()
            repository.mkdir(parents=True)
            outside_file = outside / "api.py"
            outside_file.write_bytes(b"outside trusted root\n")
            (repository / "src").symlink_to(outside, target_is_directory=True)
            manifest = {"fixture": {"package_root": "src", "files": {
                "src/api.py": hashlib.sha256(outside_file.read_bytes()).hexdigest()
            }}}
            destination = root / "materialized"
            original_read_bytes = Path.read_bytes
            reads_outside = []

            def track_reads(path):
                if path == outside_file:
                    reads_outside.append(path)
                return original_read_bytes(path)

            with patch.object(Path, "read_bytes", track_reads):
                with self.assertRaises(ValueError):
                    module.verify_source_tree(sources, manifest)
                with self.assertRaises(ValueError):
                    module.materialize_sources(sources, manifest, destination)
            self.assertEqual(reads_outside, [])
            self.assertFalse(destination.exists())
            self.assertEqual(outside_file.read_bytes(), b"outside trusted root\n")

    def test_normal_and_shared_integrity_manifests_keep_existing_behavior(self):
        module = load_reference()
        import hashlib
        import json

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "sources/fixture/src"
            package.mkdir(parents=True)
            (package / "api.py").write_bytes(b"trusted\n")
            manifest = {"fixture": {"package_root": "src", "files": {
                "src/api.py": hashlib.sha256(b"trusted\n").hexdigest()
            }}}
            module.verify_source_tree(root / "sources", manifest)
            destination = root / "execution"
            module.materialize_sources(root / "sources", manifest, destination)
            self.assertEqual((destination / "fixture/src/api.py").read_bytes(), b"trusted\n")

            shared = json.loads((SCRIPT.parent / "source-integrity.json").read_text())
            self.assertIn("agent-memory-tck", shared)

    def test_integrity_rejects_unverified_bytecode(self):
        module = load_reference()
        import hashlib

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "fixture/src"
            package.mkdir(parents=True)
            (package / "api.py").write_bytes(b"trusted\n")
            lock = {"fixture": {"package_root": "src", "files": {
                "src/api.py": hashlib.sha256(b"trusted\n").hexdigest()
            }}}
            cache = package / "__pycache__"
            cache.mkdir()
            (cache / "api.cpython-313.pyc").write_bytes(b"unverified bytecode")
            with self.assertRaisesRegex(ValueError, "adicional"):
                module.verify_source_tree(root, lock)

    def test_execution_copy_excludes_sibling_modules_and_keeps_verified_resources(self):
        module = load_reference()
        import hashlib

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "fixture/src/package"
            package.mkdir(parents=True)
            files = {"src/package/__init__.py": b"VALUE = 'trusted'\n",
                     "src/package/schema.json": b'{"type":"PERSON"}\n'}
            for name, content in files.items():
                (root / "fixture" / name).write_bytes(content)
            (package.parent / "neo4j.py").write_text("raise RuntimeError('shadow')", encoding="utf-8")
            lock = {"fixture": {"package_root": "src/package", "files": {
                name: hashlib.sha256(content).hexdigest() for name, content in files.items()
            }}}
            destination = root / "execution"
            module.materialize_sources(root, lock, destination)
            self.assertFalse((destination / "fixture/src/neo4j.py").exists())
            for name, content in files.items():
                self.assertEqual((destination / "fixture" / name).read_bytes(), content)

    def test_integrity_check_rejects_modified_and_extra_python_before_import(self):
        module = load_reference()
        import hashlib

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "fixture/src"
            package.mkdir(parents=True)
            source = package / "api.py"
            source.write_bytes(b"original\n")
            lock = {"fixture": {"package_root": "src", "files": {
                "src/api.py": hashlib.sha256(source.read_bytes()).hexdigest()
            }}}
            module.verify_source_tree(root, lock)
            source.write_bytes(b"modified\n")
            with self.assertRaisesRegex(ValueError, "integridad"):
                module.verify_source_tree(root, lock)
            source.write_bytes(b"original\n")
            (package / "injected.py").write_text("raise RuntimeError()", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "adicional"):
                module.verify_source_tree(root, lock)

    def test_inventory_requires_every_declared_source_and_is_deterministic(self):
        module = load_reference()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repo = root / "fixture"
            repo.mkdir()

            def git(*args):
                return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()

            git("init", "--quiet")
            (repo / "api.py").write_text("def get_context(query: str):\n    pass\n", encoding="utf-8")
            git("add", "api.py")
            git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "test: fixture")
            refs = {"fixture": {"commit": git("rev-parse", "HEAD"), "sources": ["api.py"]}}
            first = module.build_inventory(root, refs)
            self.assertEqual(first, module.build_inventory(root, refs))
            self.assertEqual(len(first), 1)
            refs["fixture"]["sources"].append("missing.py")
            with self.assertRaisesRegex(ValueError, "missing.py"):
                module.build_inventory(root, refs)

    def test_verification_rejects_wrong_commit_and_modified_sources(self):
        module = load_reference()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)

            def git(*args):
                return subprocess.check_output(["git", "-C", directory, *args], text=True).strip()

            git("init", "--quiet")
            (path / "source.py").write_text("original\n", encoding="utf-8")
            git("add", "source.py")
            git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "test: fixture")
            sha = git("rev-parse", "HEAD")
            module.verify_repository(path, sha)
            with self.assertRaisesRegex(ValueError, "commit"):
                module.verify_repository(path, "0" * 40)
            (path / "source.py").write_text("modified\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "modificad"):
                module.verify_repository(path, sha)


def _git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def _commit_tree(repo, files):
    repo.mkdir(parents=True)
    _git(repo, "init", "--quiet")
    for name, content in files.items():
        path = repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    _git(repo, "add", ".")
    _git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
         "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "test: fixture")
    return _git(repo, "rev-parse", "HEAD")


TS_FILES = {
    "typescript/package.json": '{"name": "@fixture/sdk", "exports": {".": "./dist/index.js"}}\n',
    "typescript/src/index.ts": "export function connect(url: string): void {}\n",
}


class GateFixture:
    """Dos checkouts fijados, un repositorio Muninn y la capa de estado."""

    def __init__(self, directory, typescript=False, checkouts=None):
        root = Path(directory)
        checkouts = checkouts or {}
        self.sources = root / "sources"
        self.repo = root / "repo"
        oracle_files = {"src/pkg/api.py": "def get_context(query: str):\n    pass\n"
                        "def add_message(text: str):\n    pass\n"}
        if typescript:
            oracle_files.update(TS_FILES)
        oracle = _commit_tree(self.sources / checkouts.get("agent-memory", "agent-memory"),
                              oracle_files)
        tck = _commit_tree(self.sources / checkouts.get("agent-memory-tck", "agent-memory-tck"),
                           {"SPEC.md": "- **SPEC-1.1.1**: A message MUST create a node.\n"})
        self.references = root / "references.json"
        refs = {
            "agent-memory": {"commit": oracle, "package_root": "src/pkg",
                             "sources": ["src/pkg"]},
            "agent-memory-tck": {"commit": tck, "package_root": "tck", "sources": ["SPEC.md"]},
        }
        if typescript:
            refs["agent-memory"]["typescript"] = {"packages": ["typescript"]}
        for repository, checkout in checkouts.items():
            refs[repository]["checkout"] = checkout
        self.references.write_text(json.dumps(refs), encoding="utf-8")
        test_file = self.repo / "crates/muninn/tests/api.rs"
        test_file.parent.mkdir(parents=True)
        test_file.write_text("#[test]\nfn get_context_works() {}\n", encoding="utf-8")
        self.overlay = root / "parity-status.json"
        self.overlay_data = {"schema_version": 1, "oracle_commit": oracle,
                             "tck_commit": tck, "rules": [], "entries": {}}
        self.write_overlay()
        self.output = root / "parity-matrix.csv"
        self.report = root / "report.json"

    def write_overlay(self):
        from parity_status import serialize
        self.overlay.write_text(serialize(self.overlay_data), encoding="utf-8")

    def implement(self, row_id):
        self.overlay_data["entries"][row_id] = {
            "status": "implementado",
            "muninn_location": ["crates/muninn/tests/api.rs"],
            "test_id": ["cargo:crates/muninn/tests/api.rs::get_context_works"],
        }
        self.write_overlay()

    def run(self, *extra):
        module = load_reference()
        stdout, stderr = io.StringIO(), io.StringIO()
        argv = ["--sources", str(self.sources), "--references", str(self.references),
                "--repo-root", str(self.repo), "--output", str(self.output),
                "--overlay", str(self.overlay), *extra]
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = module.main(argv)
        return status, stdout.getvalue(), stderr.getvalue()


GET_CONTEXT = "api:src/pkg/api.py:get_context"
ADD_MESSAGE = "api:src/pkg/api.py:add_message"


class GeneratorWiringTests(unittest.TestCase):
    def test_overlay_status_is_joined_into_the_generated_matrix(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            fixture.implement(GET_CONTEXT)
            status, _, stderr = fixture.run()
            self.assertEqual(status, 0, stderr)
            rows = {row["id"]: row for row in csv.DictReader(io.StringIO(
                fixture.output.read_text(encoding="utf-8")))}
            self.assertEqual(rows[GET_CONTEXT]["status"], "implementado")
            self.assertEqual(rows[GET_CONTEXT]["test_id"],
                             "cargo:crates/muninn/tests/api.rs::get_context_works")
            self.assertEqual(rows[ADD_MESSAGE]["status"], "no_implementado")

    def test_generation_is_idempotent(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            self.assertEqual(fixture.run()[0], 0)
            first = fixture.output.read_bytes()
            self.assertEqual(fixture.run()[0], 0)
            self.assertEqual(fixture.output.read_bytes(), first)
            self.assertEqual(fixture.run("--check")[0], 0)

    def test_check_mode_rejects_a_hand_edited_matrix(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            self.assertEqual(fixture.run()[0], 0)
            text = fixture.output.read_text(encoding="utf-8")
            fixture.output.write_text(text.replace("no_implementado", "implementado", 1),
                                      encoding="utf-8")
            status, _, stderr = fixture.run("--check")
            self.assertEqual(status, 1)
            self.assertIn("no coincide", stderr)

    def test_missing_checkout_names_it_and_how_to_fetch_it(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            shutil.rmtree(fixture.sources / "agent-memory")
            status, _, stderr = fixture.run("--check")
            self.assertEqual(status, 1)
            self.assertIn("agent-memory", stderr)
            self.assertIn("dev/muninn/README.md", stderr)

    def test_dirty_checkout_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            (fixture.sources / "agent-memory/src/pkg/api.py").write_text(
                "def changed(): pass\n", encoding="utf-8")
            status, _, stderr = fixture.run()
            self.assertEqual(status, 1)
            self.assertIn("modificad", stderr)

    def test_declared_checkout_directory_keeps_repository_identity(self):
        checkouts = {"agent-memory": "agent-memory-0.9.0",
                     "agent-memory-tck": "agent-memory-tck-next"}
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory, checkouts=checkouts)
            self.assertFalse((fixture.sources / "agent-memory").exists())
            fixture.implement(GET_CONTEXT)
            status, _, stderr = fixture.run()
            self.assertEqual(status, 0, stderr)
            rows = {row["id"]: row for row in csv.DictReader(io.StringIO(
                fixture.output.read_text(encoding="utf-8")))}
            self.assertEqual(rows[GET_CONTEXT]["status"], "implementado")
            self.assertIn("neo4j-labs/agent-memory/blob/", rows[GET_CONTEXT]["source_ref"])
            self.assertIn("SPEC-1.1.1", rows)

    def test_checkout_path_defaults_to_the_repository_name(self):
        module = load_reference()
        root = Path("/refs")
        self.assertEqual(module.checkout_path(root, "agent-memory", {}),
                         root / "agent-memory")
        self.assertEqual(module.checkout_path(root, "agent-memory", {"checkout": "am-0.9.0"}),
                         root / "am-0.9.0")
        for unsafe in ("../escape", "/abs", "a/b", ""):
            with self.assertRaises(ValueError):
                module.checkout_path(root, "agent-memory", {"checkout": unsafe})

    def test_typescript_rows_come_from_the_declared_packages(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory, typescript=True)
            status, _, stderr = fixture.run()
            self.assertEqual(status, 0, stderr)
            ids = {row["id"] for row in csv.DictReader(io.StringIO(
                fixture.output.read_text(encoding="utf-8")))}
            self.assertIn("ts:typescript/src/index.ts:connect", ids)


class GateModeTests(unittest.TestCase):
    def test_report_mode_tolerates_open_rows(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            status, stdout, stderr = fixture.run("--mode", "report")
            self.assertEqual(status, 0, stderr)
            self.assertIn("Paridad medida: 0.0%", stdout)

    def test_enforce_mode_lists_open_rows(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            fixture.implement(GET_CONTEXT)
            status, _, stderr = fixture.run("--mode", "enforce")
            self.assertEqual(status, 1)
            self.assertIn(ADD_MESSAGE, stderr)
            self.assertIn("SPEC-1.1.1", stderr)
            self.assertNotIn(GET_CONTEXT, stderr)

    def test_integrity_error_fails_in_report_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            fixture.overlay_data["entries"]["api:src/pkg/api.py:gone"] = {
                "status": "no_aplica", "reason": "fixture"}
            fixture.write_overlay()
            status, _, stderr = fixture.run("--mode", "report")
            self.assertEqual(status, 1)
            self.assertIn("api:src/pkg/api.py:gone", stderr)

    def test_report_json_is_written(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = GateFixture(directory)
            fixture.implement(GET_CONTEXT)
            status, _, stderr = fixture.run("--report-json", str(fixture.report))
            self.assertEqual(status, 0, stderr)
            report = json.loads(fixture.report.read_text(encoding="utf-8"))
            self.assertEqual(report["total"], 3)
            self.assertEqual(report["by_status"]["implementado"], 1)
            self.assertEqual(report["by_module"]["api.py"]["implementado"], 1)
            self.assertEqual(report["by_module"]["tck-spec"]["no_implementado"], 1)


if __name__ == "__main__":
    unittest.main()
