#!/usr/bin/env python3
"""Refresh the shared workspace artifacts on one component release candidate."""

import json
from pathlib import Path
import subprocess
import sys
import tomllib

try:
    from .check_inventory import ROOT, cargo_inventory
except ImportError:  # Running the file directly rather than as a module.
    from check_inventory import ROOT, cargo_inventory


def target_key(row):
    """Match the same target before and after the workspace version changes."""
    return row["manifest"], row["target"], row["kinds"]


def refresh_inventory(metadata, inventory):
    """Replace versioned IDs without adding targets or changing review decisions."""
    rows = cargo_inventory(metadata)
    current = {target_key(row): row["package_id"] for row in rows}
    previous = {target_key(row) for row in inventory["entries"]}
    if len(current) != len(rows) or len(previous) != len(inventory["entries"]) or previous != current.keys():
        raise ValueError("Cargo targets changed; review Bazel mappings before syncing this candidate")

    def id_prefix(value):
        directory, fragment = value.split("#", 1)
        return directory, fragment.rpartition("@")[0]

    for row in inventory["entries"]:
        new_id = current[target_key(row)]
        if row["package_id"] != new_id:
            if id_prefix(row["package_id"]) != id_prefix(new_id):
                raise ValueError(f"Package identity changed for {row['manifest']}; review the mapping")
            row["package_id"] = new_id


def run(*arguments, capture=False):
    """Run the repository's existing Cargo and Bazel tools."""
    return subprocess.run(arguments, cwd=ROOT, check=True, capture_output=capture, text=True).stdout


def external_dependencies(lock):
    """Capture registry and Git packages, including checksums and dependencies."""
    return [p for p in tomllib.loads(lock)["package"] if "source" in p]


def main():
    """Only update derived files; never create a commit, tag, or release."""
    lock = ROOT / "Cargo.lock"
    original_lock = lock.read_text()
    inventory = ROOT / "dev/bazel/cargo_inventory.json"
    original_inventory = inventory.read_text()
    mapping = json.loads(original_inventory)
    try:
        # --workspace retains unrelated registry/git versions.
        run("cargo", "update", "--workspace")
        if external_dependencies(lock.read_text()) != external_dependencies(original_lock):
            raise ValueError("External dependencies changed; review the candidate instead of repinning")
        run("cargo", "metadata", "--locked", "--format-version", "1", capture=True)
        metadata = json.loads(run("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1", capture=True))
        refresh_inventory(metadata, mapping)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        lock.write_text(original_lock)
        print(f"Release candidate not synchronized: {getattr(exc, 'stderr', None) or exc}", file=sys.stderr)
        return 1
    if mapping != json.loads(original_inventory):
        inventory.write_text(json.dumps(mapping, indent=2, ensure_ascii=False) + "\n")
    # Refresh BUILD files without regenerating the reviewed inventory mappings.
    run(sys.executable, "dev/bazel/generate_build_files.py")
    run("bash", "dev/bazel/sync_lockfiles.sh", "--write")
    run(sys.executable, "dev/bazel/check_inventory.py")
    return 0


if __name__ == "__main__":
    sys.exit(main())
