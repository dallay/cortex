"""Contract tests for the post-Release Please adapter."""

import base64
import importlib.util
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "sync_release_pull_requests", Path(__file__).with_name("sync_release_pull_requests.py")
)
sync = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sync)


class ReleasePullRequestTests(unittest.TestCase):
    @staticmethod
    def candidate_payload(number, branch, base, head):
        return {
            "number": number,
            "branchName": branch,
            "trustedBaseOid": base,
            "expectedHeadOid": head,
            "mutation": sync.commit_input(
                "dallay/cortex", branch, head, [("Cargo.lock", b"updated")]
            ),
        }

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

    def test_workflow_repository_accepts_a_normal_owner_and_repo(self):
        with patch.dict(os.environ, {"GITHUB_REPOSITORY": "dallay/cortex"}):
            self.assertEqual(sync.workflow_repository(), "dallay/cortex")
        with patch.dict(os.environ, {"GITHUB_REPOSITORY": "cortex"}):
            with self.assertRaisesRegex(ValueError, "Invalid GitHub workflow repository"):
                sync.workflow_repository()

    def test_git_bytes_reads_a_manifest_at_the_trusted_commit(self):
        head = sync.subprocess.check_output(
            ("git", "rev-parse", "HEAD"), cwd=sync.ROOT,
        ).decode().strip()
        self.assertIn(b'[workspace]', sync.git_bytes(head, "Cargo.toml"))

    def test_prepare_collects_candidate_failures_and_continues(self):
        base = "1" * 40
        branches = (sync.PREFIX + "rook", sync.PREFIX + "huginn")
        heads = {branches[0]: "2" * 40, branches[1]: "3" * 40}
        current_branch = [None]
        prs = [
            {"number": 751, "headBranchName": branches[0]},
            {"number": 752, "headBranchName": branches[1]},
        ]

        def fake_output(args, **kwargs):
            if args[:3] == ("git", "rev-parse", "HEAD"):
                return base.encode()
            if args[:3] == ("gh", "pr", "view"):
                return b"{}"
            if args[:2] == ("git", "fetch"):
                current_branch[0] = args[-1].removeprefix("refs/heads/")
                return b""
            if args[:3] == ("git", "rev-parse", "FETCH_HEAD"):
                return heads[current_branch[0]].encode()
            raise AssertionError(args)

        def prepare_candidate(trusted_base, head, component, read_env):
            if component == "rook":
                raise ValueError("candidate is no longer eligible")
            return [("Cargo.lock", b"updated")]

        with tempfile.TemporaryDirectory() as directory:
            payload_path = Path(directory) / "payload.json"
            with patch.dict(os.environ, {
                "GITHUB_REPOSITORY": "dallay/cortex",
                "GITHUB_SHA": base,
                "RELEASE_PRS": json.dumps(prs),
            }), patch.object(sync.subprocess, "check_output", side_effect=fake_output), \
                    patch.object(sync, "verified_head", side_effect=lambda pr, branch, trusted_base: heads[branch]), \
                    patch.object(sync, "prepare_candidate", side_effect=prepare_candidate):
                sync.prepare(SimpleNamespace(payload=payload_path))

            result = json.loads(payload_path.read_text())

        self.assertEqual([item["number"] for item in result["candidates"]], [752])
        self.assertEqual([item["number"] for item in result["failures"]], [751])
        self.assertEqual(result["failures"][0]["stage"], "prepare")

    def test_publish_revalidates_each_candidate_and_continues_after_failure(self):
        base = "1" * 40
        closed_branch = sync.PREFIX + "rook"
        open_branch = sync.PREFIX + "huginn"
        candidates = [
            self.candidate_payload(751, closed_branch, base, "2" * 40),
            self.candidate_payload(752, open_branch, base, "3" * 40),
        ]
        current_prs = {
            751: {"state": "CLOSED", "headRefName": closed_branch, "baseRefName": "main",
                  "baseRefOid": base, "headRefOid": "2" * 40, "isCrossRepository": False,
                  "author": {"login": "app/dallay-bot", "is_bot": True}},
            752: {"state": "OPEN", "headRefName": open_branch, "baseRefName": "main",
                  "baseRefOid": base, "headRefOid": "3" * 40, "isCrossRepository": False,
                  "author": {"login": "app/dallay-bot", "is_bot": True}},
        }
        viewed = []
        published = []

        def fake_output(args, **kwargs):
            if args[:3] == ("gh", "pr", "view"):
                number = int(args[3])
                viewed.append(number)
                return json.dumps(current_prs[number]).encode()
            if args[:3] == ("gh", "api", "graphql"):
                mutation = json.loads(kwargs["input"])["variables"]["input"]
                published.append(mutation["branch"]["branchName"])
                return json.dumps({"data": {"createCommitOnBranch": {"commit": {
                    "oid": "4" * 40, "url": "https://github.com/dallay/cortex/commit/" + "4" * 40,
                }}}}).encode()
            raise AssertionError(args)

        with tempfile.TemporaryDirectory() as directory:
            payload_path = Path(directory) / "payload.json"
            payload_path.write_text(json.dumps({"candidates": candidates, "failures": []}))
            with patch.dict(os.environ, {"GITHUB_REPOSITORY": "dallay/cortex"}), \
                    patch.object(sync.subprocess, "check_output", side_effect=fake_output), \
                    self.assertRaises(RuntimeError):
                sync.publish(SimpleNamespace(payload=payload_path))

        self.assertEqual(viewed, [751, 752])
        self.assertEqual(published, [open_branch])

    def test_publish_rejects_a_moved_head_or_main_base(self):
        branch = sync.PREFIX + "rook"
        base = "1" * 40
        candidate = self.candidate_payload(751, branch, base, "2" * 40)
        valid_pr = {"state": "OPEN", "headRefName": branch, "baseRefName": "main",
                    "baseRefOid": base, "headRefOid": "2" * 40, "isCrossRepository": False,
                    "author": {"login": "app/dallay-bot", "is_bot": True}}

        for override in ({"headRefOid": "3" * 40}, {"baseRefOid": "4" * 40}):
            with self.subTest(override=override), tempfile.TemporaryDirectory() as directory:
                payload_path = Path(directory) / "payload.json"
                payload_path.write_text(json.dumps({"candidates": [candidate], "failures": []}))
                pr = valid_pr | override

                def fake_output(args, **kwargs):
                    if args[:3] == ("gh", "pr", "view"):
                        return json.dumps(pr).encode()
                    raise AssertionError("An ineligible candidate must not be published")

                with patch.dict(os.environ, {"GITHUB_REPOSITORY": "dallay/cortex"}), \
                        patch.object(sync.subprocess, "check_output", side_effect=fake_output), \
                        self.assertRaises(RuntimeError):
                    sync.publish(SimpleNamespace(payload=payload_path))

    def test_workflow_publishes_successes_and_reports_prepare_failures(self):
        workflow = (Path(__file__).resolve().parents[1] / "workflows" / "release.yml").read_text()

        self.assertIn("has_changes=$(jq '.candidates | length > 0'", workflow)
        self.assertIn("has_failures=$(jq '.failures | length > 0'", workflow)
        self.assertIn("permission-pull-requests: read", workflow)
        self.assertIn("steps.pending.outputs.has_failures == 'true'", workflow)
