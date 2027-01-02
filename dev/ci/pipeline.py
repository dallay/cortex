#!/usr/bin/env python3
"""Single source of truth for the Cortex local CI gates.

``just ci-*`` and ``make ci-*`` both delegate here, so the two interfaces cannot
diverge. The manifest exposed by ``--manifest`` is the executable contract that
``.github/scripts/ci-*.test.cjs`` compares with the GitHub workflow.
"""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Iterable

ROOT = Path(__file__).resolve().parents[2]

sys.path.insert(0, str(ROOT / "dev" / "cli"))
from console import paint, safe_char  # noqa: E402

RUST_LINE_COVERAGE = 82
HUGINN_LINE_COVERAGE = 93
FRONTEND_COVERAGE = {
    "statements": 83,
    "branches": 72,
    "functions": 79,
    "lines": 84,
}


@dataclass(frozen=True)
class Command:
    argv: tuple[str, ...]
    cwd: str | None = None
    env: dict[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class Step:
    id: str
    label: str
    commands: tuple[Command, ...]
    requires: tuple[str, ...] = ()
    metadata: dict[str, object] = field(default_factory=dict)


def command(*argv: str, cwd: str | None = None, env: dict[str, str] | None = None) -> Command:
    return Command(argv=tuple(argv), cwd=cwd, env=dict(env or {}))


def contract_tests() -> tuple[str, ...]:
    tests = sorted(
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / ".github" / "scripts").glob("ci-*.test.cjs")
    )
    return tuple(tests)


MUNINN_ENV = {"PYTHONPATH": "dev/muninn"}
DASHBOARD = "apps/rook"


STEPS: tuple[Step, ...] = (
    Step(
        "ci-install",
        "Install workspace dependencies",
        (command("pnpm", "install", "--frozen-lockfile"),),
        requires=("pnpm",),
    ),
    Step(
        "ci-contract",
        "CI contract tests",
        (command("node", "--test", *contract_tests()),),
        requires=("node",),
    ),
    Step(
        "ci-doctor-test",
        "Doctor tests",
        (command("bash", "dev/doctor.test.sh"),),
        requires=("bash",),
    ),
    Step(
        "ci-labeler-test",
        "Issue labeler tests",
        (command("node", "--test", ".github/scripts/issue-labeler.test.cjs"),),
        requires=("node",),
    ),
    Step(
        "ci-tooling-test",
        "Tooling and pipeline tests",
        (command("python3", "-m", "unittest", "discover", "-s", "dev", "-p", "test_*.py"),),
        requires=("python3",),
    ),
    Step(
        "ci-dashboard-build",
        "Dashboard build",
        (
            command(
                "bash",
                "-c",
                "test ! -f apps/rook/pnpm-workspace.yaml "
                "&& test ! -f apps/rook/pnpm-lock.yaml",
            ),
            command("pnpm", "--filter", "@dallay/rook-dashboard", "run", "build"),
        ),
        requires=("bash", "pnpm"),
    ),
    Step(
        "ci-lint",
        "Markdown lint and skills validation",
        (
            command(
                "pnpm",
                "exec",
                "markdownlint-cli2",
                "*.md",
                "docs/**/*.md",
                ".agents/AGENTS.md",
                ".agents/contexts/*.md",
            ),
            command("node", "scripts/validate-skills.mjs"),
            command("node", "--test", "scripts/validate-skills.test.mjs"),
            command(
                "bash",
                ".agents/skills/pinned-tag/scripts/resolve-action-sha.test.sh",
            ),
            command("bash", "scripts/pre-push-secret-scan.test.sh"),
        ),
        requires=("pnpm", "node", "bash"),
    ),
    Step(
        "ci-fmt",
        "Rust format",
        (command("cargo", "fmt", "--all", "--", "--check"),),
        requires=("cargo",),
    ),
    Step(
        "ci-clippy",
        "Clippy",
        (
            command(
                "cargo",
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ),
            # Cloud adapters (E4) are opt-in; local-bert runs with minilm-cpu.
            command(
                "cargo",
                "clippy",
                "--locked",
                "-p",
                "muninn-providers",
                "--features",
                "bedrock,vertex",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ),
        ),
        requires=("cargo",),
    ),
    Step(
        "ci-check",
        "Architecture and cargo check",
        (
            command("python3", ".github/scripts/check-huginn-architecture.py"),
            command("python3", ".github/scripts/check-workspace-deps.py"),
            command("python3", ".github/scripts/check-repo-invariants.py"),
            command("python3", ".github/scripts/check-rook-architecture.py"),
            command("cargo", "check", "--workspace"),
        ),
        requires=("python3", "cargo"),
    ),
    Step(
        "ci-test-rust",
        "Rust tests",
        (
            command(
                "cargo",
                "test",
                "--workspace",
                "--all-features",
                "--exclude",
                "muninn-c1-exporter",
                "--exclude",
                "muninn-providers",
                "--exclude",
                "muninn",
            ),
            command("cargo", "test", "--locked", "-p", "muninn-providers", "-p", "muninn"),
            command(
                "cargo",
                "test",
                "--locked",
                "-p",
                "muninn-providers",
                "--features",
                "bedrock,vertex",
            ),
        ),
        requires=("cargo",),
    ),
    Step(
        "ci-muninn-c1",
        "Muninn C1 opt-in tests",
        tuple(
            command(*argv, env=MUNINN_ENV)
            for argv in (
                ("cargo", "test", "--locked", "-p", "muninn-c1-exporter", "--features", "cpu-f32"),
                (
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "muninn-providers",
                    "-p",
                    "muninn",
                    "--features",
                    "minilm-cpu",
                ),
                ("cargo", "test", "--locked", "-p", "muninn-providers", "--features", "local-bert"),
                (
                    "cargo",
                    "clippy",
                    "--locked",
                    "-p",
                    "muninn-c1-exporter",
                    "--features",
                    "cpu-f32",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ),
                (
                    "cargo",
                    "clippy",
                    "--locked",
                    "-p",
                    "muninn-providers",
                    "-p",
                    "muninn",
                    "--features",
                    "minilm-cpu",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ),
                (
                    "cargo",
                    "clippy",
                    "--locked",
                    "-p",
                    "muninn-providers",
                    "--features",
                    "local-bert",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_c1*.py",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_minilm_security_v2_requirements.py",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_product_tck.py",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_product_chain_fixture_lifecycle.py",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_normative_tck.py",
                ),
                (
                    "python3",
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "dev/muninn/tests",
                    "-p",
                    "test_api_baseline_profiles.py",
                ),
            )
        ),
        requires=("cargo", "python3", "git"),
    ),
    Step(
        "ci-test-vitest",
        "Frontend typecheck, Biome and tests",
        (
            command("node", ".github/scripts/check-dashboard-conventions.cjs"),
            command("pnpm", "run", "typecheck", cwd=DASHBOARD),
            command("pnpm", "exec", "biome", "ci", ".", cwd=DASHBOARD),
            command("pnpm", "exec", "vitest", "run", cwd=DASHBOARD),
        ),
        requires=("node", "pnpm"),
    ),
    Step(
        "ci-doc",
        "Rust documentation",
        (
            command(
                "cargo",
                "doc",
                "--workspace",
                "--no-deps",
                env={"RUSTDOCFLAGS": "--document-private-items -D warnings"},
            ),
        ),
        requires=("cargo",),
    ),
    Step(
        "ci-audit",
        "Cargo audit",
        (command("cargo", "audit", "--no-fetch"),),
        requires=("cargo",),
    ),
    Step(
        "ci-trivy",
        "Trivy filesystem and dependency scan",
        (command("bash", "dev/ci/steps/trivy.sh"),),
        requires=("bash", "trivy"),
    ),
    Step(
        "ci-gitleaks",
        "Gitleaks PR commit-range scan",
        (command("bash", "dev/ci/steps/gitleaks.sh"),),
        requires=("bash", "gitleaks"),
    ),
    Step(
        "ci-semgrep",
        "Semgrep security scan",
        (command("bash", "dev/ci/steps/semgrep.sh"),),
        requires=("bash", "uv", "jq"),
    ),
    Step(
        "ci-coverage-rust",
        "Rust coverage",
        (
            command(
                "bash",
                "dev/ci/steps/coverage-rust.sh",
                env={
                    "CORTEX_RUST_COVERAGE_MIN": str(RUST_LINE_COVERAGE),
                    "CORTEX_HUGINN_COVERAGE_MIN": str(HUGINN_LINE_COVERAGE),
                },
            ),
        ),
        requires=("bash", "cargo", "cargo-llvm-cov"),
        metadata={
            "rust_line_coverage": RUST_LINE_COVERAGE,
            "huginn_line_coverage": HUGINN_LINE_COVERAGE,
        },
    ),
    Step(
        "ci-coverage-frontend",
        "Frontend coverage",
        (
            command(
                "bash",
                "dev/ci/steps/coverage-frontend.sh",
                env={
                    f"CORTEX_FRONTEND_{name.upper()}": str(value)
                    for name, value in FRONTEND_COVERAGE.items()
                },
            ),
        ),
        requires=("bash", "pnpm"),
        metadata={"frontend_coverage": FRONTEND_COVERAGE},
    ),
    Step(
        "ci-e2e",
        "End-to-end tests",
        (command("bash", "dev/e2e/run-api-keys-e2e.sh", "--test"),),
        requires=("bash", "docker"),
    ),
    Step(
        "ci-muninn-evidence",
        "Muninn traceability and parity evidence",
        (
            command(
                "python3",
                "dev/muninn/api_test_traceability.py",
                "--check-md",
                env=MUNINN_ENV,
            ),
            command(
                "python3",
                "dev/muninn/parity_evidence_validator.py",
                "--check",
                env=MUNINN_ENV,
            ),
            command(
                "python3",
                "-m",
                "unittest",
                "dev/muninn/tests/test_parity_evidence_validator.py",
                env=MUNINN_ENV,
            ),
        ),
        requires=("python3",),
    ),
    Step(
        "ci-muninn-parity",
        "Muninn parity matrix and status overlay",
        (
            # The mode is fixed here on purpose: E16 switches it to enforce in review,
            # never through an environment variable.
            command(
                "python3",
                "dev/muninn/reference.py",
                "--references",
                "dev/muninn/parity-references.json",
                "--output",
                "docs/muninn/specs/parity-matrix.csv",
                "--overlay",
                "docs/muninn/specs/parity-status.json",
                "--check",
                "--mode",
                "report",
                env=MUNINN_ENV,
            ),
        ),
        requires=("python3", "git"),
    ),
    Step(
        "ci-muninn-opencode",
        "OpenCode and Muninn harness tests",
        (
            command(
                "python3",
                "-m",
                "unittest",
                "discover",
                "-s",
                "dev/muninn/opencode/tests",
                "-p",
                "test_*.py",
                env={"PYTHONPATH": "dev/muninn/opencode"},
            ),
        ),
        requires=("python3",),
    ),
)

STEPS_BY_ID = {step.id: step for step in STEPS}

GROUPS: dict[str, tuple[str, ...]] = {
    "local": (
        "ci-install",
        "ci-contract",
        "ci-doctor-test",
        "ci-labeler-test",
        "ci-tooling-test",
        "ci-dashboard-build",
        "ci-lint",
        "ci-fmt",
        "ci-clippy",
        "ci-check",
        "ci-test-rust",
        "ci-muninn-c1",
        "ci-test-vitest",
        "ci-doc",
        "ci-audit",
        "ci-muninn-evidence",
        "ci-muninn-opencode",
        "ci-trivy",
        "ci-gitleaks",
        "ci-semgrep",
        "ci-coverage-rust",
        "ci-coverage-frontend",
        "ci-e2e",
    ),
    "ci": (
        "ci-lint",
        "ci-fmt",
        "ci-clippy",
        "ci-check",
        "ci-test-rust",
        "ci-muninn-c1",
        "ci-test-vitest",
        "ci-doc",
        "ci-audit",
        "ci-muninn-evidence",
        "ci-muninn-opencode",
    ),
    # Needs the pinned reference checkouts ($MUNINN_REFERENCE_ROOT), which the
    # local and ci suites do not provision yet.
    "parity": ("ci-muninn-parity",),
    "lint": ("ci-lint", "ci-fmt"),
    "check": ("ci-clippy", "ci-check"),
    "test": ("ci-test-rust", "ci-test-vitest"),
}


def manifest() -> dict[str, object]:
    return {
        "groups": {name: list(ids) for name, ids in GROUPS.items()},
        "steps": [
            {
                "id": step.id,
                "label": step.label,
                "requires": list(step.requires),
                "commands": [
                    {
                        "argv": list(command.argv),
                        "cwd": command.cwd,
                        "env": command.env,
                    }
                    for command in step.commands
                ],
                "metadata": step.metadata,
            }
            for step in STEPS
        ],
        "thresholds": {
            "rust_line_coverage": RUST_LINE_COVERAGE,
            "huginn_line_coverage": HUGINN_LINE_COVERAGE,
            "frontend": FRONTEND_COVERAGE,
        },
    }


def log_path() -> Path:
    directory = ROOT / "tmp" / "ci-logs"
    directory.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    return directory / f"ci-{stamp}-{os.getpid()}.log"


def display_path(path: Path) -> str:
    """Return a repo-relative path when possible, otherwise the absolute one."""
    try:
        return path.relative_to(ROOT).as_posix()
    except ValueError:
        return str(path)


def missing_tools(step: Step) -> list[str]:
    return [tool for tool in step.requires if shutil.which(tool) is None]


def run_command(command: Command, log) -> int:
    env = os.environ.copy()
    env.update(command.env)
    cwd = ROOT / command.cwd if command.cwd else ROOT
    process = subprocess.Popen(
        command.argv,
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert process.stdout is not None
    for line in process.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        log.write(line)
        log.flush()
    return process.wait()


def run_step(step: Step, log) -> int:
    icon_fail = safe_char("✗", "X", sys.stderr)
    icon_search = safe_char("🔍", ">", sys.stdout)
    icon_pass = safe_char("✓", "v", sys.stdout)
    banner_char = safe_char("━", "=", sys.stdout)

    missing = missing_tools(step)
    if missing:
        tools = ", ".join(missing)
        sys.stderr.write(
            f"{paint(icon_fail, 'red')} {step.label}: missing required tools: {tools}\n"
        )
        log.write(f"{step.label}: missing required tools: {tools}\n")
        return 127

    print(paint(f"{icon_search}  {step.label}", "yellow"))
    log.write(f"🔍  {step.label}\n")
    started = time.monotonic()
    for command in step.commands:
        status = run_command(command, log)
        if status:
            elapsed = time.monotonic() - started
            banner = banner_char * 46
            print(paint(banner, "red"))
            print(paint(f"  {icon_fail} FAILED at: {step.label} ({elapsed:.0f}s)", "red"))
            print(paint(banner, "red"))
            log.write(f"✗ FAILED at: {step.label} ({elapsed:.0f}s)\n")
            return status or 1
    elapsed = time.monotonic() - started
    print(paint(f"   {icon_pass} {step.label} ({elapsed:.0f}s)", "green"))
    log.write(f"✓ {step.label} ({elapsed:.0f}s)\n")
    return 0


def run_group(name: str) -> int:
    try:
        ids = GROUPS[name]
    except KeyError:
        sys.stderr.write(f"unknown CI group: {name}\n")
        return 2

    path = log_path()
    started = time.monotonic()
    with path.open("w", encoding="utf-8") as log:
        print(paint(f"CI — {name} gates, fail-fast", "bold", "yellow"))
        log.write(f"CI — {name} gates, fail-fast\n")
        for step_id in ids:
            step = STEPS_BY_ID.get(step_id)
            if step is None:
                sys.stderr.write(f"unknown CI step in group {name}: {step_id}\n")
                return 2
            status = run_step(step, log)
            if status:
                print(paint(f"CI log: {display_path(path)}", "dim"))
                return status
    elapsed = time.monotonic() - started
    print(paint(f"CI — {name} passed ({elapsed:.0f}s)", "bold", "green"))
    print(paint(f"CI log: {display_path(path)}", "dim"))
    return 0


def format_command(command: Command) -> str:
    env_str = "".join(f"{key}={shlex.quote(value)} " for key, value in command.env.items())
    argv_str = " ".join(shlex.quote(arg) for arg in command.argv)
    location = f" (cwd {command.cwd})" if command.cwd else ""
    return f"{env_str}{argv_str}{location}"


def dry_run_group(name: str) -> int:
    try:
        ids = GROUPS[name]
    except KeyError:
        sys.stderr.write(f"unknown CI group: {name}\n")
        return 2
    for step_id in ids:
        step = STEPS_BY_ID[step_id]
        print(paint(f"# {step.label}", "yellow"))
        for command in step.commands:
            print(format_command(command))
    return 0


def dry_run_step(step_id: str) -> int:
    step = STEPS_BY_ID.get(step_id)
    if step is None:
        sys.stderr.write(f"unknown CI step: {step_id}\n")
        return 2
    for command in step.commands:
        print(format_command(command))
    return 0


def parse_args(argv: Iterable[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    run = sub.add_parser("run", help="run every step in a group")
    run.add_argument("group", choices=tuple(GROUPS))
    run.add_argument("--dry-run", action="store_true")
    step = sub.add_parser("step", help="run one step")
    step.add_argument("id", choices=tuple(STEPS_BY_ID))
    step.add_argument("--dry-run", action="store_true")
    sub.add_parser("manifest", help="print the executable manifest as JSON")
    return parser.parse_args(argv)


def main(argv: Iterable[str] | None = None) -> int:
    args = parse_args(argv)
    if args.action == "manifest":
        print(json.dumps(manifest(), indent=2, sort_keys=True))
        return 0
    if args.action == "run":
        return dry_run_group(args.group) if args.dry_run else run_group(args.group)
    if args.action == "step":
        if args.dry_run:
            return dry_run_step(args.id)
        step = STEPS_BY_ID[args.id]
        with log_path().open("w", encoding="utf-8") as log:
            return run_step(step, log)
    return 2


if __name__ == "__main__":
    sys.exit(main())
