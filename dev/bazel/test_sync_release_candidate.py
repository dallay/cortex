"""Release-candidate inventory updates cannot change target coverage."""

from copy import deepcopy
import unittest

from dev.bazel.sync_release_candidate import ROOT, refresh_inventory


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


if __name__ == "__main__":
    unittest.main()
