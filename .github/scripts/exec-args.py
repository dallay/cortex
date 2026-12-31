#!/usr/bin/env python3
"""Safely run argument-bearing Make targets without shell-evaluating ARGS."""

import importlib
import os
import shlex
import subprocess
import sys


MODE_HUGINN = "huginn"
MODE_RUN = "run"
MODE_PUSH = "push"
MODE_GM01_RUN = "gm01-run"
MODE_GM01_DIFF = "gm01-diff"
MODE_GM01_TARGET = "gm01-target"
MODE_BOLT_PARITY = "bolt-parity"
MODES = {
    MODE_HUGINN,
    MODE_RUN,
    MODE_PUSH,
    MODE_GM01_RUN,
    MODE_GM01_DIFF,
    MODE_GM01_TARGET,
    MODE_BOLT_PARITY,
}

# The five Neo4j-backed parity suites, run against a live fixture.
BOLT_PARITY_TESTS = (
    "consolidation",
    "durability_reconnect",
    "multi_tenant_isolation",
    "preference_relationships",
    "summary_isolation",
)
# All allowed Neo4j integration test targets mapped to their canonical names.
ALLOWED_BOLT_TARGETS = {
    "ann_fallback": "ann_fallback",
    "bolt": "bolt",
    "consolidation": "consolidation",
    "consolidation_queries": "consolidation_queries",
    "cross_memory_edges": "cross_memory_edges",
    "durability_reconnect": "durability_reconnect",
    "entity_enrichment": "entity_enrichment",
    "entity_resolution": "entity_resolution",
    "exact_bound": "exact_bound",
    "extraction_mentions": "extraction_mentions",
    "local_operator": "local_operator",
    "long_term_isolation_deletion": "long_term_isolation_deletion",
    "long_term_lifecycle": "long_term_lifecycle",
    "multi_tenant_isolation": "multi_tenant_isolation",
    "observations": "observations",
    "owner_namespace": "owner_namespace",
    "preference_atomic": "preference_atomic",
    "preference_filters": "preference_filters",
    "preference_relationships": "preference_relationships",
    "preference_superseded": "preference_superseded",
    "reasoning_execution": "reasoning_execution",
    "reasoning_owner_scope": "reasoning_owner_scope",
    "resolution_graph": "resolution_graph",
    "schema_migrations": "schema_migrations",
    "schema_non_vector": "schema_non_vector",
    "schema_vectors": "schema_vectors",
    "spatial_locations": "spatial_locations",
    "summary_isolation": "summary_isolation",
}
# Fixture URIs that must not leak into a live parity run.
BOLT_PARITY_UNSET = (
    "MUNINN_FIXTURE_URI",
    "MUNINN_ISOLATION_URI",
    "MUNINN_PREFERENCES_URI",
    "MUNINN_SUMMARY_URI",
    "MUNINN_CONSOLIDATION_URI",
    "MUNINN_SHORT_TERM_0_9_URI",
    "MUNINN_ENRICHMENT_0_9_URI",
    "MUNINN_RESOLUTION_0_9_URI",
)


def run_muninn_bolt_parity() -> int:
    environment = os.environ.copy()
    environment["PYTHONPATH"] = "dev/muninn"
    for name in BOLT_PARITY_UNSET:
        environment.pop(name, None)
    environment["MUNINN_REQUIRE_NEO4J"] = "1"
    command = ["cargo", "test", "-p", "muninn-neo4j"]
    for test in BOLT_PARITY_TESTS:
        command.extend(["--test", test])
    return subprocess.run(command, env=environment, check=False).returncode


def run_muninn_target(target: str) -> int:
    if target not in ALLOWED_BOLT_TARGETS:
        print("usage: exec-args.py gm01-target <target>", file=sys.stderr)
        return 2
    selected_target = ALLOWED_BOLT_TARGETS[target]
    environment = os.environ.copy()
    environment["PYTHONPATH"] = "dev/muninn"
    environment.pop("MUNINN_FIXTURE_URI", None)
    environment["MUNINN_REQUIRE_NEO4J"] = "1"
    command = [
        "cargo",
        "test",
        "-p",
        "muninn-neo4j",
        "--test",
        selected_target,
        "--",
        "--ignored",
        "--test-threads=1",
    ]
    return subprocess.run(command, env=environment, check=False).returncode


def run_muninn_runner(reference: str, evidence: str) -> int:
    sys.path.insert(0, "dev/muninn")
    runner = importlib.import_module("gm01_runner")
    try:
        return runner.main(["--reference", reference, "--evidence", evidence]) or 0
    except SystemExit as error:
        return error.code if isinstance(error.code, int) else (0 if error.code is None else 1)


def run_muninn_diff(reference: str, candidate: str) -> int:
    sys.path.insert(0, "dev/muninn")
    differential = importlib.import_module("gm01_differential")
    sys.argv = ["gm01_differential.py", reference, candidate]
    try:
        return differential.main() or 0
    except SystemExit as error:
        return error.code if isinstance(error.code, int) else (0 if error.code is None else 1)


def main() -> int:
    raw_args = sys.argv[1:]
    positional_only = False
    if raw_args and raw_args[0] == "--positional":
        positional_only = True
        raw_args = raw_args[1:]

    if not raw_args or raw_args[0] not in MODES:
        print(
            "usage: exec-args.py [--positional] "
            "{huginn|push|bolt-parity|gm01-run|gm01-diff|gm01-target} [command...]",
            file=sys.stderr,
        )
        return 2

    mode = raw_args[0]
    if len(raw_args) > 1:
        arguments = raw_args[1:]
    elif positional_only:
        arguments = []
    else:
        try:
            arguments = shlex.split(os.environ.get("ARGS", ""))
        except ValueError as error:
            print(f"invalid ARGS: {error}", file=sys.stderr)
            return 2

    if mode == MODE_HUGINN:
        command = ["cargo", "run", "-p", "huginn", "--", *arguments]
        return subprocess.run(command, check=False).returncode
    if mode == MODE_RUN:
        command = [sys.executable, "dev/cli/run.py", *arguments]
        return subprocess.run(command, check=False).returncode
    if mode == MODE_BOLT_PARITY:
        if arguments:
            print("usage: exec-args.py bolt-parity", file=sys.stderr)
            return 2
        return run_muninn_bolt_parity()
    if mode == MODE_GM01_TARGET:
        if len(arguments) != 1:
            print("usage: exec-args.py gm01-target <target>", file=sys.stderr)
            return 2
        return run_muninn_target(arguments[0])
    if mode == MODE_GM01_RUN:
        if len(arguments) != 2:
            print("usage: exec-args.py gm01-run <reference> <evidence>", file=sys.stderr)
            return 2
        return run_muninn_runner(arguments[0], arguments[1])
    if mode == MODE_GM01_DIFF:
        if len(arguments) != 2:
            print("usage: exec-args.py gm01-diff <reference> <candidate>", file=sys.stderr)
            return 2
        return run_muninn_diff(arguments[0], arguments[1])

    push_status = subprocess.run(["git", "push", *arguments], check=False).returncode
    if push_status:
        return push_status

    clean_status = subprocess.run(["cargo", "clean"], check=False).returncode
    if clean_status:
        return clean_status
    return subprocess.run(["cargo", "llvm-cov", "clean", "--workspace"], check=False).returncode


if __name__ == "__main__":
    raise SystemExit(main())
