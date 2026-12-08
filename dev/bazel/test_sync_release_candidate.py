"""Release-candidate inventory updates cannot change target coverage."""

from copy import deepcopy
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from dev.bazel.sync_release_candidate import ROOT, main, refresh_inventory


class SyncReleaseCandidateTest(unittest.TestCase):
    def setUp(self):
        manifest = "apps/huginn/Cargo.toml"
        package_id = f"path+file://{ROOT.resolve()}/apps/huginn#0.1.0"
        self.metadata = {"workspace_members": [package_id], "packages": [{
            "id": package_id, "manifest_path": str(ROOT / manifest), "name": "huginn",
            "version": "0.1.0", "targets": [
                {"name": "mapped", "kind": ["test"]}, {"name": "excluded", "kind": ["test"]},
            ],
        }]}
        previous = {"package_id": "path+file://<workspace>/apps/huginn#0.0.1",
                    "manifest": manifest, "kinds": "test"}
        self.inventory = {"entries": [
            dict(previous, target="mapped", label="//apps/huginn:mapped"),
            dict(previous, target="excluded", reason="Reviewed exclusion"),
        ]}

    def test_only_versioned_id_changes_and_second_run_is_noop(self):
        expected = deepcopy(self.inventory)
        for row in expected["entries"]:
            row["package_id"] = "path+file://<workspace>/apps/huginn#0.1.0"
        refresh_inventory(self.metadata, self.inventory)
        refresh_inventory(self.metadata, self.inventory)
        self.assertEqual(self.inventory, expected)

    def test_new_target_requires_review_and_does_not_change_map(self):
        self.metadata["packages"][0]["targets"].append({"name": "new", "kind": ["test"]})
        before = deepcopy(self.inventory)
        with self.assertRaisesRegex(ValueError, "Cargo targets changed"):
            refresh_inventory(self.metadata, self.inventory)
        self.assertEqual(self.inventory, before)


    def test_release_sync_keeps_reviewed_inventory_out_of_generator(self):
        self.inventory["entries"][0]["label"] = "//apps/huginn:reviewed_alias"
        self.inventory["entries"][1]["exclusion"] = "Reviewed exclusion"
        del self.inventory["entries"][1]["reason"]
        expected = deepcopy(self.inventory)
        refresh_inventory(self.metadata, expected)
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            inventory = root / "dev/bazel/cargo_inventory.json"
            inventory.parent.mkdir(parents=True)
            inventory.write_text(json.dumps(self.inventory))
            (root / "Cargo.lock").write_text("package = []\n")

            with (
                patch("dev.bazel.sync_release_candidate.ROOT", root),
                patch("dev.bazel.sync_release_candidate.run") as run_mock,
            ):
                run_mock.return_value = json.dumps(self.metadata)
                self.assertEqual(main(), 0)
                commands = [call.args for call in run_mock.call_args_list]
                self.assertIn((sys.executable, "dev/bazel/generate_build_files.py"), commands)
                self.assertEqual(commands[-1], (sys.executable, "dev/bazel/check_inventory.py"))
            self.assertEqual(json.loads(inventory.read_text()), expected)


if __name__ == "__main__":
    unittest.main()
