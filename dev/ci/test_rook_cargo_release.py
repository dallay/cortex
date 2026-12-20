import json
from pathlib import Path
import tempfile
import unittest

import check_rook_cargo_release as check


class ReleaseContractTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.manifest = self.root / "apps/rook/Cargo.toml"

    def package(self, name, rel, *, deps=(), publish=None, **extra):
        return {
            "id": name, "name": name, "version": "0.1.0", "publish": publish,
            "manifest_path": str(self.root / rel / "Cargo.toml"),
            "dependencies": list(deps), "license": "MIT", "description": "Fixture",
            "repository": "https://github.com/dallay/cortex",
            **({"targets": [{"name": "rook", "kind": ["bin"]}]} | extra),
        }

    def edge(self, name, rel, kind=None, requirement="=0.1.0"):
        return {
            "name": name, "kind": kind, "req": requirement,
            "path": str(self.root / rel),
        }

    def metadata(self, *packages):
        return {"workspace_root": str(self.root), "packages": packages}

    def test_orders_runtime_and_build_dependencies_and_ignores_dev(self):
        root = self.package("dallay-rook", "apps/rook", deps=[
            self.edge("support", "crates/support"),
            self.edge("test-support", "crates/test", "dev"),
        ])
        support = self.package("support", "crates/support", deps=[
            self.edge("helper", "crates/helper", "build"),
        ])
        helper = self.package("helper", "crates/helper")
        test = self.package("test-support", "crates/test")
        result = check.analyze(self.metadata(root, helper, test, support), self.manifest)
        self.assertEqual(list(result["package_order"]), ["helper", "support", "dallay-rook"])
        self.assertEqual(result["blockers"], [])

    def test_reports_transitive_publish_policy_and_path_only_dependency(self):
        root = self.package("rook", "apps/rook", deps=[
            self.edge("support", "crates/support", requirement="*"),
        ])
        support = self.package("support", "crates/support", deps=[
            self.edge("private", "crates/private"),
        ])
        private = self.package("private", "crates/private", publish=[])
        result = check.analyze(self.metadata(root, private, support), self.manifest)
        report = "\n".join(result["blockers"])
        self.assertIn("package name", report)
        self.assertIn("private: manifest does not allow crates.io publication", report)
        self.assertIn("rook -> support: version requirement is missing", report)

    def test_does_not_ignore_policy_on_secondary_registry(self):
        root = self.package("dallay-rook", "apps/rook", publish=["internal"])
        result = check.analyze(self.metadata(root), self.manifest)
        self.assertEqual(result["blockers"], ["dallay-rook: manifest does not allow crates.io publication"])

    def test_registry_rename_must_keep_the_rook_binary(self):
        root = self.package(
            "dallay-rook", "apps/rook", targets=[{"name": "dallay-rook", "kind": ["bin"]}]
        )
        result = check.analyze(self.metadata(root), self.manifest)
        self.assertEqual(result["blockers"], ["dallay-rook: expected a binary target named rook"])

    def dashboard(self, data):
        directory = self.root / "public/build"
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        return directory

    def test_requires_the_exact_script_and_all_stylesheets_in_the_archive(self):
        manifest = "public/build/manifest.json"
        files = [manifest, "public/build/assets/unrelated.js", "public/build/assets/one.css"]
        directory = self.dashboard({
            "index.html": {"file": "assets/entry.js", "css": ["assets/one.css", "assets/two.css"]},
        })
        self.assertEqual(check.dashboard_blockers(files, directory), [
            "rook: archive is missing public/build/assets/entry.js",
            "rook: archive is missing public/build/assets/two.css",
        ])
        self.assertEqual(check.dashboard_blockers(files + [
            "public/build/assets/entry.js", "public/build/assets/two.css",
        ], directory), [])
        self.assertTrue(check.dashboard_blockers(files[1:], directory))

    def test_allows_a_script_without_stylesheets(self):
        directory = self.dashboard({"index.html": {"file": "assets/entry.js"}})
        self.assertEqual(check.dashboard_blockers([
            "public/build/manifest.json", "public/build/assets/entry.js",
        ], directory), [])

    def test_rejects_malformed_manifest_and_unsafe_paths(self):
        files = ["public/build/manifest.json", "public/build/assets/../entry.js"]
        directory = self.dashboard({"index.html": {"file": "assets/../entry.js"}})
        self.assertIn("invalid file", check.dashboard_blockers(files, directory)[0])
        directory = self.dashboard({"other.html": {"file": "assets/entry.js"}})
        self.assertIn("invalid file", check.dashboard_blockers(files, directory)[0])
        (directory / "manifest.json").write_text("{", encoding="utf-8")
        self.assertIn("invalid JSON", check.dashboard_blockers(files, directory)[0])

    def test_refuses_a_dependency_outside_the_workspace(self):
        root = self.package("dallay-rook", "apps/rook", deps=[
            self.edge("external", "../external"),
        ])
        with self.assertRaisesRegex(ValueError, "outside the workspace"):
            check.analyze(self.metadata(root), self.manifest)


if __name__ == "__main__":
    unittest.main()
