#!/usr/bin/env python3
"""Tests for the shared CI pipeline and the shared help renderer."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PIPELINE_PATH = ROOT / "dev" / "ci" / "pipeline.py"


def load_pipeline():
    spec = importlib.util.spec_from_file_location("cortex_ci_pipeline", PIPELINE_PATH)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules["cortex_ci_pipeline"] = module
    spec.loader.exec_module(module)
    return module


pipeline = load_pipeline()


class ManifestTests(unittest.TestCase):
    def test_every_group_references_a_known_step(self) -> None:
        for group, ids in pipeline.GROUPS.items():
            for step_id in ids:
                self.assertIn(step_id, pipeline.STEPS_BY_ID, f"{group}: {step_id}")

    def test_every_step_has_commands(self) -> None:
        for step in pipeline.STEPS:
            self.assertTrue(step.commands, step.id)
            for command in step.commands:
                self.assertTrue(command.argv, step.id)
                self.assertIsInstance(command.argv, tuple, step.id)

    def test_local_group_runs_e2e_and_ci_group_does_not(self) -> None:
        self.assertIn("ci-e2e", pipeline.GROUPS["local"])
        self.assertNotIn("ci-e2e", pipeline.GROUPS["ci"])

    def test_ci_group_covers_every_pr_gate_shared_with_make(self) -> None:
        for step_id in (
            "ci-lint",
            "ci-fmt",
            "ci-clippy",
            "ci-check",
            "ci-test-rust",
            "ci-muninn-c1",
            "ci-test-vitest",
            "ci-doc",
            "ci-audit",
        ):
            self.assertIn(step_id, pipeline.GROUPS["ci"])

    def test_rust_threshold_matches_the_shared_constant(self) -> None:
        self.assertEqual(pipeline.RUST_LINE_COVERAGE, 82)
        self.assertEqual(
            pipeline.STEPS_BY_ID["ci-coverage-rust"].metadata["rust_line_coverage"],
            82,
        )

    def test_huginn_threshold_matches_the_shared_constant(self) -> None:
        self.assertEqual(pipeline.HUGINN_LINE_COVERAGE, 93)
        step = pipeline.STEPS_BY_ID["ci-coverage-rust"]
        self.assertEqual(step.metadata["huginn_line_coverage"], 93)
        self.assertEqual(
            step.commands[0].env["CORTEX_HUGINN_COVERAGE_MIN"],
            "93",
        )

    def test_ci_check_runs_every_architecture_gate(self) -> None:
        argv = [
            " ".join(c.argv)
            for c in pipeline.STEPS_BY_ID["ci-check"].commands
        ]
        for script in (
            "check-huginn-architecture.py",
            "check-workspace-deps.py",
            "check-repo-invariants.py",
            "check-rook-architecture.py",
        ):
            self.assertTrue(any(script in entry for entry in argv), script)

    def test_ci_lint_runs_skills_and_security_script_tests(self) -> None:
        argv = [
            " ".join(c.argv)
            for c in pipeline.STEPS_BY_ID["ci-lint"].commands
        ]
        for token in (
            "validate-skills.mjs",
            "validate-skills.test.mjs",
            "resolve-action-sha.test.sh",
            "pre-push-secret-scan.test.sh",
        ):
            self.assertTrue(any(token in entry for entry in argv), token)

    def test_ci_test_rust_uses_the_muninn_profiles(self) -> None:
        argv = [
            " ".join(c.argv)
            for c in pipeline.STEPS_BY_ID["ci-test-rust"].commands
        ]
        self.assertTrue(any("--exclude muninn" in entry for entry in argv))
        self.assertTrue(
            any("cargo test --locked -p muninn-providers -p muninn" in entry for entry in argv)
        )

    def test_manifest_serializes(self) -> None:
        payload = pipeline.manifest()
        encoded = json.dumps(payload, sort_keys=True)
        decoded = json.loads(encoded)
        self.assertEqual(decoded["thresholds"]["rust_line_coverage"], 82)
        self.assertEqual(decoded["thresholds"]["huginn_line_coverage"], 93)
        self.assertEqual(set(decoded["groups"]), {"local", "ci", "lint", "check", "test", "parity"})


class RunnerTests(unittest.TestCase):
    def test_run_step_stops_at_the_first_failure(self) -> None:
        calls: list[tuple[str, ...]] = []

        def fake(command, _log):
            calls.append(command.argv)
            return 7 if len(calls) == 2 else 0

        original = pipeline.run_command
        pipeline.run_command = fake
        try:
            step = pipeline.Step(
                "demo",
                "Demo",
                (
                    pipeline.command("one"),
                    pipeline.command("two"),
                    pipeline.command("three"),
                ),
            )
            with contextlib.redirect_stdout(io.StringIO()):
                status = pipeline.run_step(step, io.StringIO())
        finally:
            pipeline.run_command = original

        self.assertEqual(status, 7)
        self.assertEqual(calls, [("one",), ("two",)])

    def test_run_step_reports_missing_tools(self) -> None:
        step = pipeline.Step(
            "demo",
            "Demo",
            (pipeline.command("true"),),
            requires=("definitely-not-a-real-tool-xyz",),
        )
        with contextlib.redirect_stderr(io.StringIO()):
            status = pipeline.run_step(step, io.StringIO())
        self.assertEqual(status, 127)

    def test_run_group_stops_at_the_first_failing_step(self) -> None:
        executed: list[str] = []

        def fake_run_step(step, _log):
            executed.append(step.id)
            return 1 if step.id == "second" else 0

        original_group = pipeline.GROUPS
        original_steps = pipeline.STEPS_BY_ID
        original_log_path = pipeline.log_path
        original_run_step = pipeline.run_step
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "demo.log"
            pipeline.GROUPS = {"demo": ("first", "second", "third")}
            pipeline.STEPS_BY_ID = {
                name: pipeline.Step(name, name, (pipeline.command("true"),))
                for name in ("first", "second", "third")
            }
            pipeline.log_path = lambda: log
            pipeline.run_step = fake_run_step
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    status = pipeline.run_group("demo")
            finally:
                pipeline.GROUPS = original_group
                pipeline.STEPS_BY_ID = original_steps
                pipeline.log_path = original_log_path
                pipeline.run_step = original_run_step

        self.assertEqual(status, 1)
        self.assertEqual(executed, ["first", "second"])

    def test_dry_run_lists_commands_without_running_them(self) -> None:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = pipeline.dry_run_group("ci")
        self.assertEqual(status, 0)
        rendered = output.getvalue()
        self.assertIn("cargo fmt --all -- --check", rendered)
        self.assertIn("cargo clippy --workspace --all-targets", rendered)


class ConsoleTests(unittest.TestCase):
    def test_no_color_disables_ansi(self) -> None:
        previous = os.environ.get("NO_COLOR")
        os.environ["NO_COLOR"] = "1"
        try:
            self.assertEqual(pipeline.paint("hello", "green"), "hello")
        finally:
            if previous is None:
                os.environ.pop("NO_COLOR", None)
            else:
                os.environ["NO_COLOR"] = previous

    def test_help_renders_without_ansi_when_no_color_is_set(self) -> None:
        environment = os.environ.copy()
        environment["NO_COLOR"] = "1"
        result = subprocess.run(
            [sys.executable, "dev/cli/help.py"],
            cwd=ROOT,
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Workspace & Quality", result.stdout)
        self.assertIn("just clippy-exploratory", result.stdout)
        self.assertNotIn("\033[", result.stdout)


class StepScriptTests(unittest.TestCase):
    def test_every_ci_step_script_parses(self) -> None:
        bash = shutil.which("bash")
        if bash is None:
            self.skipTest("bash is not available")
        scripts = sorted((ROOT / "dev" / "ci" / "steps").glob("*.sh"))
        self.assertTrue(scripts, "expected shared CI step scripts")
        for script in scripts:
            result = subprocess.run(
                [bash, "-n", str(script)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, f"{script}: {result.stderr}")


if __name__ == "__main__":
    unittest.main()
