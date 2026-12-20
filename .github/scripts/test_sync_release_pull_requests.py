"""Contract tests for the post-Release Please adapter."""

import base64
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "sync_release_pull_requests", Path(__file__).with_name("sync_release_pull_requests.py")
)
sync = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sync)


class ReleasePullRequestTests(unittest.TestCase):
    def test_selects_separate_candidates_but_rejects_unknown_branch(self):
        rook = sync.PREFIX + "rook"
        self.assertEqual(sync.candidates([{"number": 751, "headBranchName": rook}]), {751: rook})
        with self.assertRaises(ValueError):
            sync.candidates([{"number": 751, "headBranchName": "main"}])

    def test_rejects_different_origin_or_moved_base(self):
        branch = sync.PREFIX + "rook"
        base = "1" * 40
        pr = {"state": "OPEN", "headRefName": branch, "baseRefName": "main",
              "baseRefOid": base, "headRefOid": "2" * 40, "isCrossRepository": False,
              "author": {"login": "app/dallay-bot", "is_bot": True}}
        self.assertEqual(sync.verified_head(pr, branch, base), "2" * 40)
        for override in ({"author": {"login": "alice", "is_bot": False}},
                         {"isCrossRepository": True}, {"baseRefOid": "3" * 40}):
            with self.subTest(override=override), self.assertRaises(ValueError):
                sync.verified_head(pr | override, branch, base)

    def test_only_cargo_package_and_existing_local_dependency_versions_may_move(self):
        old = '[package]\nname="rook"\nversion="0.0.1"\n[dependencies]\nshared={path="../shared",version="0.0.1"}\nserde="1"\n'
        new = old.replace("0.0.1", "0.1.0")
        sync.validate_manifest(old, new)
        for bad in (new.replace('path="../shared"', 'path="../other"'),
                    new.replace('serde="1"', 'serde="2"'),
                    new + '\n[build-dependencies]\nunreviewed="1"\n'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                sync.validate_manifest(old, bad)

    def test_commit_is_bound_to_exact_candidate_and_noops_if_no_changes(self):
        branch = sync.PREFIX + "rook"
        oid = "2" * 40
        self.assertIsNone(sync.commit_input("dallay/cortex", branch, oid, []))
        payload = sync.commit_input("dallay/cortex", branch, oid, [("Cargo.lock", b"updated")])
        self.assertEqual(payload["expectedHeadOid"], oid)
        self.assertEqual(payload["branch"]["branchName"], branch)
        self.assertEqual(base64.b64decode(payload["fileChanges"]["additions"][0]["contents"]), b"updated")
        with self.assertRaises(ValueError):
            sync.commit_input("dallay/cortex", branch, oid, [(".github/workflows/release.yml", b"wrong")])
