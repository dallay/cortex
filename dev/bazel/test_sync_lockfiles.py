"""Regression tests for the read-only check and explicit Bzlmod repin flow."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("sync_lockfiles.sh").resolve()
LOCKS = ("Cargo.Bazel.lock", "MODULE.bazel.lock")


class SyncLockfilesTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.git("init", "--quiet")
        for path in LOCKS:
            (self.root / path).write_text("original\n")
        self.git("add", *LOCKS)
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.com",
                 "commit", "--quiet", "-m", "baseline")
        self.env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}",
                        CARGO_BAZEL_REPIN="all", REPIN="all")
        bazel = self.root / "bazel"
        bazel.write_text("""#!/bin/bash
printf '%s|%s|%s\\n' "${CARGO_BAZEL_REPIN-unset}" "${REPIN-unset}" "$*" >> calls
if [[ "$*" == *--lockfile_mode=error && -f stale ]]; then exit 48; fi
if [[ "${CARGO_BAZEL_REPIN:-}" == workspace ]]; then
    printf 'repinned\\n' > Cargo.Bazel.lock
    rm -f stale
fi
if [[ "$*" == *--lockfile_mode=update ]]; then
    printf 'updated\\n' > MODULE.bazel.lock
fi
""")
        bazel.chmod(0o755)

    def git(self, *args):
        # Never inherit the developer's global signing configuration. A test
        # repository must commit without a passphrase prompt.
        return subprocess.run(["git", "-c", "commit.gpgsign=false", *args],
                              cwd=self.root, check=True,
                              capture_output=True, text=True).stdout

    def run_sync(self, mode):
        return subprocess.run(["bash", str(SCRIPT), mode], cwd=self.root,
                              env=self.env, capture_output=True, text=True)

    def test_strict_check_is_read_only_even_with_inherited_repin(self):
        result = self.run_sync("--check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.git("diff", "--name-only"), "")
        self.assertEqual((self.root / "calls").read_text().splitlines(),
                         ["unset|unset|mod deps --lockfile_mode=error"])

    def test_check_reports_stale_lock_and_leaves_files_untouched(self):
        (self.root / "stale").touch()
        result = self.run_sync("--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("just bazel-sync", result.stderr)
        self.assertEqual(self.git("diff", "--name-only"), "")

    def test_refresh_repins_only_workspace_then_verifies_strictly(self):
        (self.root / "stale").touch()
        result = self.run_sync("--write")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "calls").read_text().splitlines(), [
            "workspace|unset|mod deps --lockfile_mode=update",
            "unset|unset|mod deps --lockfile_mode=update",
            "unset|unset|mod deps --lockfile_mode=error",
        ])
        self.assertEqual(set(self.git("diff", "--name-only").splitlines()), set(LOCKS))

    def test_check_rejects_a_missing_tracked_lock(self):
        (self.root / LOCKS[0]).unlink()
        result = self.run_sync("--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(LOCKS[0], result.stderr)
        self.assertFalse((self.root / "calls").exists())
