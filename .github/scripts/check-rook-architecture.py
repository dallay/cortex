#!/usr/bin/env python3
"""Cargo-enforced inward boundaries for Rook.

Convention: ``.agents/contexts/rook.md`` — "Dependencies point inward: the domain
must not depend on axum, reqwest or SQLite; use cases must not depend on transport
details."

The rule reads dependency edges from ``cargo metadata``, so renamed, optional,
target-specific and dev dependencies count: a boundary that a test-only edge
crosses is still crossed.

  rook-core       no transport crate, no HTTP client, no SQLite persistence
  rook-usecases   no transport crate

The SQLite persistence crates are the workspace members whose name ends in
``-sqlite``, so a new adapter joins the rule without editing it.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONVENTION = ".agents/contexts/rook.md"
TRANSPORT = {"axum", "transport-axum"}
HTTP_CLIENT = {"reqwest"}
SQLITE = {"rusqlite", "refinery"}
SQLITE_SUFFIX = "-sqlite"
RULE = "rook-architecture"

BOUNDARIES = {
    "rook-core": "the domain",
    "rook-usecases": "the use cases",
}


def forbidden(packages: dict) -> dict[str, set[str]]:
    sqlite = {name for name in packages if name.endswith(SQLITE_SUFFIX)} | SQLITE
    return {
        "rook-core": TRANSPORT | HTTP_CLIENT | sqlite,
        # The upstream HTTP client stays available to the use cases: the contract
        # names reqwest only for the domain, so the rule does not widen it.
        "rook-usecases": TRANSPORT,
    }


def check(metadata: dict) -> list[str]:
    packages = {package["name"]: package for package in metadata.get("packages", [])}
    rules = forbidden(packages)
    errors: list[str] = []
    for name, denied in rules.items():
        package = packages.get(name)
        if package is None:
            errors.append(
                f"cargo metadata: {name} is not in the workspace\n"
                f"    Use: keep the {BOUNDARIES[name]} package listed in [workspace] members\n"
                f"    Convention: {CONVENTION} · rule: {RULE}"
            )
            continue
        for dependency in package.get("dependencies", []):
            if dependency["name"] not in denied:
                continue
            errors.append(
                f"{name}: {BOUNDARIES[name]} must not depend on {dependency['name']}\n"
                f"    Use: keep the port in {name} and implement the adapter in an "
                f"infrastructure crate; the composition root wires them\n"
                f"    Convention: {CONVENTION} · rule: {RULE}"
            )
    return errors


def load_metadata(path: Path | None) -> dict:
    if path is not None:
        return json.loads(path.read_text())
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT, check=True, capture_output=True, text=True)
    return json.loads(result.stdout)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata", type=Path,
                        help="read a captured cargo metadata document instead of running cargo")
    args = parser.parse_args()
    metadata = load_metadata(args.metadata)
    errors = check(metadata)
    if errors:
        print("\n\n".join(errors), file=sys.stderr)
        print(f"\n{len(errors)} Rook architecture violation(s).", file=sys.stderr)
        return 1
    # Negative control: a boundary that stops matching fails loudly instead of
    # reporting success forever.
    injected = json.loads(json.dumps(metadata))
    for package in injected.get("packages", []):
        if package["name"] == "rook-core":
            package.setdefault("dependencies", []).append({"name": "reqwest"})
    if not check(injected):
        raise AssertionError("Rook architecture guard failed its negative control")
    print("Rook architecture boundaries passed (including negative control)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
