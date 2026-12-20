#!/usr/bin/env python3
"""Read-only preflight for publishing the Rook crate family to crates.io."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys


def analyze(metadata, manifest):
    """Return all normal/build-path packages in dependency-first order."""
    root = Path(metadata["workspace_root"]).resolve()
    entries = {
        Path(pkg["manifest_path"]).resolve().parent: pkg for pkg in metadata["packages"]
    }
    manifest = manifest.resolve()
    start = entries.get(manifest.parent)
    if start is None:
        raise ValueError(f"{manifest} is not a workspace package")
    blockers = []
    order = []
    visited = set()
    visiting = set()

    def visit(directory):
        if directory in visited:
            return
        if directory in visiting:
            raise ValueError(f"cyclic Cargo package dependencies at {directory}")
        if not directory.is_relative_to(root) or directory not in entries:
            raise ValueError(f"local dependency outside the workspace: {directory}")
        visiting.add(directory)
        pkg = entries[directory]
        name = pkg["name"]
        target_registries = pkg.get("publish")
        if target_registries is not None and "crates-io" not in target_registries:
            blockers.append(f"{name}: manifest does not allow crates.io publication")
        if not (pkg.get("license") or pkg.get("license_file")):
            blockers.append(f"{name}: has neither a license nor a license file")
        if not pkg.get("description"):
            blockers.append(f"{name}: has no package description")
        for dep in sorted(pkg["dependencies"], key=lambda d: (d["name"], d.get("kind") or "")):
            if dep.get("kind") == "dev":
                continue
            path = dep.get("path")
            is_git = (dep.get("source") or "").startswith("git+")
            if not (path or is_git):
                continue
            if not dep.get("req") or dep["req"] == "*":
                blockers.append(f"{name} -> {dep['name']}: version requirement is missing")
            if path:
                visit(Path(path).resolve())
        visiting.remove(directory)
        visited.add(directory)
        order.append(name)

    visit(manifest.parent)
    if start["name"] != "dallay-rook":
        blockers.append(
            f"{start['name']}: package name must be dallay-rook; keep the rook executable"
        )
    if not any(
        target["name"] == "rook" and "bin" in target["kind"]
        for target in start.get("targets", [])
    ):
        blockers.append(f"{start['name']}: expected a binary target named rook")
    return {"package_order": order, "blockers": sorted(set(blockers))}


def dashboard_blockers(paths, dashboard_dir):
    """Check that the archive contains every dashboard asset the loader links."""
    files = {path.strip().replace("\\", "/").removeprefix("./") for path in paths}
    prefix = "public/build/"
    if prefix + "manifest.json" not in files:
        return ["rook: archive is missing public/build/manifest.json"]
    try:
        manifest = json.loads((dashboard_dir / "manifest.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return ["rook: packaged dashboard manifest is unreadable or invalid JSON"]
    entry = manifest.get("index.html") if isinstance(manifest, dict) else None
    script = entry.get("file") if isinstance(entry, dict) else None
    css = entry.get("css", []) if isinstance(entry, dict) else []
    if not isinstance(css, list):
        return ["rook: dashboard manifest index.html has an invalid css list"]

    blockers = []
    for field, asset, suffix in [
        ("file", script, ".js"),
        *((f"css[{index}]", asset, ".css") for index, asset in enumerate(css)),
    ]:
        # Match the runtime loader's accepted asset paths and require the file type.
        if (
            not isinstance(asset, str)
            or not asset.startswith("assets/")
            or not asset.endswith(suffix)
            or not re.fullmatch(r"[a-zA-Z0-9/._@-]+", asset)
            or any(part in {"", ".", ".."} for part in asset.split("/"))
        ):
            blockers.append(f"rook: dashboard manifest index.html has an invalid {field} asset")
        elif prefix + asset not in files:
            blockers.append(f"rook: archive is missing {prefix}{asset}")
    return blockers


def cargo(root, *args):
    """Use locked, offline Rust metadata; never execute build scripts or uploads."""
    result = subprocess.run(
        ["cargo", *args], cwd=root, capture_output=True, text=True, check=False
    )
    if result.returncode:
        last_line = (result.stderr or result.stdout).strip().splitlines()
        reason = last_line[-1] if last_line else "no diagnostic"
        raise ValueError(f"cargo {args[0]} failed: {reason}")
    return result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="emit the plan as JSON")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    manifest = root / "apps/rook/Cargo.toml"
    try:
        metadata = json.loads(cargo(root, "metadata", "--no-deps", "--format-version", "1",
                                    "--locked", "--offline"))
        report = analyze(metadata, manifest)
        # Cargo calls intentional, gitignored dashboard output dirty when the
        # include list makes it visible. This is inspection only; no archive
        # is verified or published with this flag.
        package_list = cargo(
            root, "package", "--manifest-path", str(manifest),
            "--list", "--allow-dirty", "--locked", "--offline",
        ).splitlines()
        report["blockers"].extend(dashboard_blockers(package_list, manifest.parent / "public/build"))
    except (OSError, ValueError) as error:
        print(f"Rook Cargo preflight could not run: {error}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"Dependency-first package order ({len(report['package_order'])}):")
        print("  " + " → ".join(report["package_order"]))
        for blocker in report["blockers"]:
            print(f"  BLOCKED: {blocker}")
        if not report["blockers"]:
            print("Local manifest/archive preflight passed. No registry was queried.")
    return 1 if report["blockers"] else 0


if __name__ == "__main__":
    sys.exit(main())
