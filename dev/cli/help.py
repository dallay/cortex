#!/usr/bin/env python3
"""Print the shared Cortex command reference.

``just help`` and ``make help`` call this module, so the catalog and its
descriptions cannot drift. The only difference is the command prefix: ``just``
or ``make``. Run ``--interface auto`` (the default) to read ``CORTEX_INTERFACE``
or fall back to ``just``.
"""

from __future__ import annotations

import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from console import paint  # noqa: E402

SECTIONS: list[tuple[str, list[tuple[str, str]]]] = [
    (
        "Workspace & Quality",
        [
            ("fmt", "Format code"),
            ("fmt-check", "Check formatting"),
            ("clippy", "Run clippy (deny warnings)"),
            ("clippy-exploratory", "Run clippy without blocking on findings"),
            ("check", "cargo check across the workspace"),
            ("test", "Run all tests (unit + integration + doc)"),
            ("test-unit", "Run unit tests only (lib)"),
            ("test-integration", "Run integration tests"),
            ("coverage", "Generate HTML coverage report"),
            ("audit", "Check for vulnerabilities"),
            ("ci", "Run local PR gates, fail-fast"),
            ("ci-local", "Backward-compatible alias for ci"),
            ("ci-ci", "Full CI without E2E (no Docker needed)"),
            ("ci-lint-only", "Lint + fmt only"),
            ("ci-check-only", "Clippy + cargo check only"),
            ("ci-test-only", "Rust + Vitest tests only"),
        ],
    ),
    (
        "Rook (AI Provider Proxy & Router)",
        [
            ("run", "Interactive module selector or direct app launch"),
            ("rook-run", "Start only the backend"),
            ("rook", "Start backend + dashboard together (HMR)"),
            ("rook-dev", "Watch mode for Rook (check + test + clippy)"),
            ("run-dashboard", "Run Vue dashboard dev server (localhost:4747)"),
            ("build-app", "Build rook binary in release mode"),
            ("build-rook", "Explicit alias for build-app"),
            ("build-targets", "Cross-compile rook for all platforms"),
            ("init-config", "Create ~/.cortex/rook/config.toml (never overwrites)"),
            ("db-reset", "Delete rook.db + WAL files (clean slate)"),
            ("kill-backend", "Kill stale process on port 3773"),
            ("test-e2e-build", "Build Docker image for Rook E2E"),
            ("test-e2e", "Run Playwright E2E tests"),
            ("test-e2e-dev", "Start E2E env for manual testing"),
            ("test-e2e-cleanup", "Stop/remove E2E containers"),
        ],
    ),
    (
        "Huginn (Local Coding Agent)",
        [
            ("huginn-run", "Run coding agent TUI / CLI"),
            ("huginn-test", "Run Huginn tests and architecture validation"),
            ("huginn-dev", "Watch mode for Huginn (check + test + clippy)"),
            ("check-huginn", "Fast cargo check across all Huginn crates"),
            ("huginn-architecture", "Validate layered architecture boundaries"),
            ("build-huginn", "Build huginn binary in release mode"),
            ("huginn-wasm-build", "Build Rust outline WASM component"),
            ("huginn-wasm-test", "Run WASM integration tests"),
        ],
    ),
    (
        "Muninn",
        [
            ("test-gm01", "Run GM-01 harness tests"),
            ("muninn-bolt-parity", "Run live Neo4j parity scenarios"),
            ("muninn-bolt-parity-target", "Run one ignored Neo4j target"),
            ("run-gm01", "Run the isolated GM-01 capture"),
            ("diff-gm01", "Compare two GM-01 captures offline"),
            ("ci-muninn-evidence", "Validate traceability and parity evidence"),
            ("ci-muninn-c1", "Run the opt-in C1 gate"),
            ("ci-muninn-opencode", "Test the OpenCode + Muninn harness"),
        ],
    ),
    (
        "Bazel",
        [
            ("bazel-sync", "Refresh tracked Bazel dependencies"),
            ("bazel-check", "Verify Bazel lockfiles are current"),
            ("bazel-build", "Build every modeled Bazel target"),
            ("bazel-test", "Run the full Bazel suite"),
            ("bazel-build-core", "Build the huginn-core Bazel target"),
            ("bazel-test-core", "Test the huginn-core Bazel target"),
        ],
    ),
    (
        "Build, Clean & Diagnostics",
        [
            ("build", "Build release binaries across the workspace"),
            ("clean", "Clean Cargo build artifacts and coverage data"),
            ("clean-git", "Clean stale worktrees, branches and refs"),
            ("target-size", "Show Cargo artifact sizes before cleaning"),
            ("disk-usage", "Report build, Git and tool cache usage"),
            ("push", "Push and clean Cargo artifacts on success"),
            ("setup", "First-time setup for the monorepo"),
            ("doctor", "Diagnose required and optional tools"),
            ("doctor-test", "Test the doctor checks"),
        ],
    ),
    (
        "Dev Container (Docker — no host pollution)",
        [
            ("dev-build", "Build the rook:dev image"),
            ("dev-run", "Build image + start container (waits for /health)"),
            ("dev-up", "Start the container"),
            ("dev-down", "Stop and remove the container"),
            ("dev-logs", "Tail container logs"),
            ("dev-shell", "Shell into the running container"),
            ("dev-restart", "Restart the container"),
            ("dev-status", "Container + /health status"),
            ("dev-clean", "Remove image and container"),
        ],
    ),
    (
        "Docs",
        [
            ("doc", "Generate Rust documentation"),
            ("doc-open", "Generate and open Rust documentation"),
        ],
    ),
]


def resolve_interface(value: str) -> str:
    if value != "auto":
        return value
    override = os.environ.get("CORTEX_INTERFACE", "").strip()
    return "make" if override == "make" else "just"


def render(interface: str) -> str:
    prefix = interface
    lines = [
        paint("cortex — monorepo command reference", "bold", "cyan"),
        "",
        paint(
            "just and make are independent interfaces over the same public tasks.",
            "dim",
        ),
        paint("Choosing either one produces the same result.", "dim"),
        "",
    ]
    for title, entries in SECTIONS:
        lines.append(paint(f"{title}:", "bold", "yellow"))
        for command, description in entries:
            label = f"{prefix} {command}" if command != "push" else f"{prefix} push [args...]"
            lines.append(f"  {paint(label, 'green')} {paint('- ' + description, 'dim')}")
        lines.append("")
    if interface == "just":
        lines.append(paint("Run `just --list` for the full list of recipes.", "dim"))
    else:
        lines.append(paint("Inspect Makefile for the full list of targets.", "dim"))
    if interface == "make":
        lines.append(
            paint(
                'Argument-bearing targets read ARGS, for example '
                'make huginn-run ARGS="--provider mock run \'list files\'".',
                "dim",
            )
        )
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--interface",
        choices=("auto", "just", "make"),
        default="auto",
        help="command prefix to print (default: auto)",
    )
    args = parser.parse_args(argv)
    print(render(resolve_interface(args.interface)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
