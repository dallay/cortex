"""Offline provenance and archive tests for the one-off Rook 0.3.0 recovery."""

import copy
import hashlib
import importlib.util
from pathlib import Path
import tempfile
import unittest
import zipfile

SPEC = importlib.util.spec_from_file_location("recovery", Path(__file__).with_name("recover-rook-030.py"))
recovery = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(recovery)


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        self.run_metadata = dict(recovery.RUN_META, repository={"full_name": recovery.REPO},
                                 head_repository={"full_name": recovery.REPO})
        self.jobs = [{"id": job_id, "name": name, "conclusion": "success"}
                     for job_id, name in recovery.REQUIRED_JOBS.items()]
        self.artifacts = [{"id": artifact_id, "name": name, "size_in_bytes": size,
                           "digest": f"sha256:{digest}", "expired": False}
                          for name, (artifact_id, size, digest, _) in recovery.ARTIFACTS.items()]

    def test_exact_run_accepted(self):
        recovery.validate_run(self.run_metadata, self.jobs, self.artifacts)

    def test_wrong_run_identity_rejected(self):
        for key, value in [("head_sha", "other"), ("event", "pull_request"), ("run_attempt", 2),
                           ("id", 1), ("head_repository", {"full_name": "other/cortex"})]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                recovery.validate_run(dict(self.run_metadata, **{key: value}), self.jobs, self.artifacts)

    def test_validation_failure_or_missing_job_rejected(self):
        for change in ("failure", "skipped", "missing"):
            jobs = copy.deepcopy(self.jobs)
            if change == "missing":
                jobs.pop()
            else:
                jobs[-1]["conclusion"] = change
            with self.subTest(change=change), self.assertRaises(ValueError):
                recovery.validate_run(self.run_metadata, jobs, self.artifacts)

    def test_expired_substituted_or_extra_id_rejected(self):
        for key, value in [("expired", True), ("id", 1), ("digest", "sha256:wrong"), ("size_in_bytes", 1)]:
            artifacts = copy.deepcopy(self.artifacts)
            artifacts[0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                recovery.validate_run(self.run_metadata, self.jobs, artifacts)
        with self.assertRaises(ValueError):
            recovery.validate_run(self.run_metadata, self.jobs, self.artifacts + [self.artifacts[0]])

    def test_archive_must_match_size_hash_and_members(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            archive = root / "original.zip"
            with zipfile.ZipFile(archive, "w") as zipped:
                zipped.writestr("file.txt", "verified bytes")
            data = archive.read_bytes()
            digest = hashlib.sha256(data).hexdigest()
            for size, checksum, names in [(len(data) + 1, digest, {"file.txt"}),
                                         (len(data), "0" * 64, {"file.txt"}),
                                         (len(data), digest, {"other.txt"})]:
                with self.assertRaises(ValueError):
                    recovery.extract_verified(archive, root / "out", checksum, size, names)
                self.assertFalse((root / "out").exists())
            recovery.extract_verified(archive, root / "out", digest, len(data), {"file.txt"})
            self.assertEqual((root / "out/file.txt").read_bytes(), b"verified bytes")

    def test_archive_with_extra_path_not_extracted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            archive = root / "original.zip"
            with zipfile.ZipFile(archive, "w") as zipped:
                zipped.writestr("file.txt", "ok")
                zipped.writestr("../escape", "bad")
            data = archive.read_bytes()
            with self.assertRaises(ValueError):
                recovery.extract_verified(archive, root / "out", hashlib.sha256(data).hexdigest(),
                                          len(data), {"file.txt"})
            self.assertFalse((root / "escape").exists())


if __name__ == "__main__":
    unittest.main()
