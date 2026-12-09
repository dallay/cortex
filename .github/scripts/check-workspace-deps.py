#!/usr/bin/env python3
"""Fail when a workspace member repeats a dependency version it could inherit.

The workspace keeps every shared dependency version in
``[workspace.dependencies]``. A member that needs one of those dependencies
inherits it with ``workspace = true`` instead of repeating the version, so a
single table decides the version that reaches ``Cargo.lock``.

Repeating the version already produced two resolved versions of ``sha2``
(``0.10.9`` from the workspace table and ``0.11.1`` from the Rook crates), which
is exactly the drift the convention forbids.

Convention: ``.agents/AGENTS.md`` ("Do not duplicate versions or package
inventories").

Baseline: ``workspace-deps-baseline.json`` lists the declarations that predate
this rule. The baseline only shrinks: when a listed declaration no longer
violates the rule, this check fails until the entry is deleted, so a fixed
manifest cannot silently re-introduce the exemption.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASELINE = Path(__file__).with_name("workspace-deps-baseline.json")
CONVENTION = ".agents/AGENTS.md"
DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")


def dependency_tables(manifest: dict):
    """Yield (section, table) for every dependency table, including target.*."""
    for key in DEPENDENCY_TABLES:
        table = manifest.get(key)
        if isinstance(table, dict):
            yield key, table
    target = manifest.get("target")
    if not isinstance(target, dict):
        return
    for cfg, tables in target.items():
        if not isinstance(tables, dict):
            continue
        for key in DEPENDENCY_TABLES:
            table = tables.get(key)
            if isinstance(table, dict):
                yield f"target.{cfg}.{key}", table


def inherits(spec) -> bool:
    """True when the declaration does not repeat a registry version."""
    if not isinstance(spec, dict):
        return False
    if spec.get("workspace") is True:
        return True
    # A path dependency resolves from the checkout, not from the registry.
    return "path" in spec


def package_name(name: str, spec) -> str:
    if isinstance(spec, dict) and isinstance(spec.get("package"), str):
        return spec["package"]
    return name


def workspace_members(cargo: dict, root: Path) -> list[str]:
    members: list[str] = []
    for entry in cargo.get("workspace", {}).get("members", []):
        if any(char in entry for char in "*?["):
            pattern = os.path.join(str(root), entry)
            for match in sorted(glob.glob(pattern)):
                members.append(os.path.relpath(match, str(root)))
        else:
            members.append(entry)
    return members


def find_violations(root: Path) -> dict[str, set[str]]:
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    workspace_dependencies = cargo.get("workspace", {}).get("dependencies") or {}
    shared = {package_name(name, spec) for name, spec in workspace_dependencies.items()}
    found: dict[str, set[str]] = {}
    for member in workspace_members(cargo, root):
        manifest_path = root / member / "Cargo.toml"
        if not manifest_path.exists():
            continue
        manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        for section, table in dependency_tables(manifest):
            for name, spec in table.items():
                if package_name(name, spec) not in shared or inherits(spec):
                    continue
                found.setdefault(f"{member}::{section}", set()).add(name)
    return found


def load_baseline(path: Path) -> dict[str, set[str]]:
    data = json.loads(path.read_text(encoding="utf-8"))
    return {key: set(names) for key, names in data["allow"].items()}


def check(root: Path, baseline: dict[str, set[str]]) -> list[str]:
    found = find_violations(root)
    errors: list[str] = []
    for key in sorted(found):
        member, section = key.split("::", 1)
        for name in sorted(found[key] - baseline.get(key, set())):
            errors.append(
                f"{member}/Cargo.toml: [{section}] {name} repeats a version the "
                f"workspace already declares\n"
                f"    Use: {name}.workspace = true  (add features on the same line)\n"
                f"    Convention: {CONVENTION} · rule: workspace-deps"
            )
    for key in sorted(baseline):
        stale = baseline[key] - found.get(key, set())
        for name in sorted(stale):
            errors.append(
                f"workspace-deps-baseline.json: {key} lists {name}, but it no "
                f"longer violates the rule\n"
                f"    Delete the entry: the baseline only shrinks.\n"
                f"    Convention: {CONVENTION} · rule: workspace-deps"
            )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--baseline", type=Path, default=BASELINE)
    args = parser.parse_args()
    errors = check(args.root, load_baseline(args.baseline))
    if errors:
        print("\n\n".join(errors), file=sys.stderr)
        print(f"\n{len(errors)} workspace-dependency violation(s).", file=sys.stderr)
        return 1
    print("Workspace dependency inheritance passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
