#!/usr/bin/env python3
"""Repository invariants that no compiler or linter can express.

Each rule enforces one statement from the agent contract. Every rule starts with
an empty baseline: the repository satisfies each statement today, so a violation
is always new and fails immediately. There is nothing to grandfather and no
suppression file to keep.

Rules, all from ``.agents/AGENTS.md``:

  cooldown-alignment    the Cargo publish-age cooldown and the top-level Renovate
                        window are the same duration
  unsafe-code-deny      the workspace denies unsafe code and every member
                        inherits the workspace lints table, so the deny reaches
                        the member
  clippy-deny-warnings  the canonical clippy recipes and every workflow clippy
                        step pass ``-D warnings``
  managed-symlinks      every AgentSync destination declared ``type = "symlink"``
                        is a link to its canonical file, not a standalone copy
  makefile-targets      every Makefile target exists as a justfile recipe, and the
                        Makefile never invokes ``just``
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONVENTION = ".agents/AGENTS.md"

DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
# A recipe header is `name args: dependencies`. The lookahead keeps `name := value`
# (a variable assignment) out, since that colon is followed by `=`.
RECIPE_HEADER = re.compile(r"^([A-Za-z_][A-Za-z0-9_-]*)(?:\s[^:=]*)?:(?!=)")
MAKEFILE_TARGET = re.compile(r"^([A-Za-z_][A-Za-z0-9_.-]*):(?!=)")
MAKE_SHELL_NOISE = ("printf", "echo", "#")


def violation(location: str, problem: str, use: str, rule: str) -> str:
    return (
        f"{location}: {problem}\n"
        f"    Use: {use}\n"
        f"    Convention: {CONVENTION} · rule: {rule}"
    )


def workspace_members(cargo: dict, root: Path) -> list[str]:
    members: list[str] = []
    for entry in cargo.get("workspace", {}).get("members", []):
        if any(char in entry for char in "*?["):
            for match in sorted(glob.glob(os.path.join(str(root), entry))):
                members.append(os.path.relpath(match, str(root)))
        else:
            members.append(entry)
    return members


def duration_days(value, where: str) -> int:
    match = re.fullmatch(r"\s*(\d+)\s*(day|days|week|weeks)\s*", str(value or ""))
    if not match:
        raise ValueError(f"{where} is not a day or week duration: {value!r}")
    weeks = match.group(2).startswith("week")
    return int(match.group(1)) * (7 if weeks else 1)


def cooldown_alignment(root: Path) -> list[str]:
    """`.cargo/config.toml` and `renovate.json` share one publish-age window."""
    rule = "cooldown-alignment"
    cargo = tomllib.loads((root / ".cargo" / "config.toml").read_text())
    cooldown = cargo.get("registry", {}).get("global-min-publish-age")
    renovate = json.loads((root / "renovate.json").read_text())
    window = renovate.get("minimumReleaseAge")
    if cooldown is None:
        return [violation(
            ".cargo/config.toml", "[registry] has no global-min-publish-age",
            "declare the cooldown window so Cargo skips freshly published crates",
            rule)]
    if window is None:
        return [violation(
            "renovate.json", "no top-level minimumReleaseAge",
            "declare the Renovate window that mirrors the Cargo cooldown", rule)]
    try:
        cargo_days = duration_days(cooldown, ".cargo/config.toml global-min-publish-age")
        renovate_days = duration_days(window, "renovate.json minimumReleaseAge")
    except ValueError as error:
        return [violation(
            ".cargo/config.toml", str(error),
            "write the window as \"<n> days\" or \"<n> weeks\" in both files", rule)]
    if cargo_days != renovate_days:
        return [violation(
            ".cargo/config.toml",
            f"global-min-publish-age is \"{cooldown}\" but renovate.json "
            f"minimumReleaseAge is \"{window}\"",
            f"set both windows to the same duration ({cargo_days} days or {renovate_days} days)",
            rule)]
    return []


def unsafe_code_deny(root: Path) -> list[str]:
    """The workspace denies unsafe code, and every member inherits that deny."""
    rule = "unsafe-code-deny"
    errors: list[str] = []
    cargo = tomllib.loads((root / "Cargo.toml").read_text())
    rust = cargo.get("workspace", {}).get("lints", {}).get("rust", {})
    if rust.get("unsafe_code") != "deny":
        errors.append(violation(
            "Cargo.toml",
            f"[workspace.lints.rust] unsafe_code is {rust.get('unsafe_code')!r}, not \"deny\"",
            "keep `unsafe_code = \"deny\"`; fix the unsafe code instead of weakening the lint",
            rule))
    for member in workspace_members(cargo, root):
        manifest_path = root / member / "Cargo.toml"
        if not manifest_path.exists():
            continue
        lints = tomllib.loads(manifest_path.read_text()).get("lints")
        if not (isinstance(lints, dict) and lints.get("workspace") is True):
            errors.append(violation(
                f"{member}/Cargo.toml", "the package does not inherit the workspace lints table",
                "add `[lints]` with `workspace = true` so `unsafe_code = \"deny\"` reaches this member",
                rule))
    return errors


def justfile_recipes(text: str) -> dict[str, list[str]]:
    recipes: dict[str, list[str]] = {}
    current: str | None = None
    for line in text.splitlines():
        if line and not line[0].isspace() and not line.startswith(("#", "[")):
            match = RECIPE_HEADER.match(line)
            current = match.group(1) if match else None
            if current:
                recipes[current] = []
        elif current and line.strip():
            recipes[current].append(line.strip())
    return recipes


def strip_comment(line: str) -> str:
    """Remove a YAML comment, respecting quoted text."""
    quote: str | None = None
    for position, char in enumerate(line):
        if quote is not None:
            if char == quote:
                quote = None
        elif char in "\"'":
            quote = char
        elif char == "#" and (position == 0 or line[position - 1] in " \t"):
            return line[:position]
    return line


def workflow_commands(text: str):
    """Yield ``(line number, command)`` for each logical shell line.

    A trailing backslash joins the next physical line, exactly as the shell
    reads it, so a clippy invocation split over several lines is judged as one
    command. Comment lines are skipped before joining.
    """
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        start = index
        command = strip_comment(lines[index]).strip()
        index += 1
        while command.endswith("\\") and index < len(lines):
            command = f"{command[:-1]} {strip_comment(lines[index]).strip()}"
            index += 1
        if command:
            yield start + 1, command


def clippy_deny_warnings(root: Path) -> list[str]:
    """The clippy recipes and the workflow clippy steps treat warnings as errors.

    The workflows are scanned as text, so a clippy step configured through
    ``RUSTFLAGS`` instead of ``-D warnings`` is not recognized.
    """
    rule = "clippy-deny-warnings"
    recipes = justfile_recipes((root / "justfile").read_text())
    errors: list[str] = []
    for recipe in ("clippy", "ci-clippy"):
        body = recipes.get(recipe)
        if body is None:
            errors.append(violation(
                "justfile", f"the {recipe} recipe is missing",
                "keep the recipe that runs `cargo clippy --workspace --all-targets -- -D warnings`",
                rule))
        elif not any("-D warnings" in line for line in body):
            errors.append(violation(
                "justfile", f"the {recipe} recipe does not pass -D warnings",
                "keep `-- -D warnings` so a warning fails the gate instead of being ignored",
                rule))
    for path in sorted((root / ".github" / "workflows").glob("*.yml")):
        relative = path.relative_to(root).as_posix()
        for line_number, command in workflow_commands(path.read_text()):
            if "cargo clippy" not in command or "-D warnings" in command:
                continue
            errors.append(violation(
                f"{relative}:{line_number}",
                f"the clippy step runs without -D warnings: {command}",
                "append `-- -D warnings` so a warning fails the gate instead of being ignored",
                rule))
    return errors


def managed_symlinks(root: Path) -> list[str]:
    """AgentSync file links stay links to their canonical source."""
    rule = "managed-symlinks"
    config_path = root / ".agents" / "agentsync.toml"
    config = tomllib.loads(config_path.read_text())
    errors: list[str] = []
    for agent, body in config.get("agents", {}).items():
        for name, target in (body.get("targets") or {}).items():
            if target.get("type") != "symlink":
                continue
            destination = root / target["destination"]
            source = (root / ".agents" / target["source"]).resolve()
            location = f"{agent}.{name} → {target['destination']}"
            if not destination.exists() and not destination.is_symlink():
                # AgentSync destinations are gitignored generated files. They
                # exist in developer checkouts after `agents:sync`, but a clean
                # CI checkout can legitimately omit them.
                continue
            if not destination.is_symlink():
                errors.append(violation(
                    location, "the destination is a standalone copy, not a symlink",
                    f"delete it and run `pnpm agents:sync`; edit {target['source']} in .agents/ instead",
                    rule))
            elif destination.resolve() != source:
                errors.append(violation(
                    location, f"the link resolves to {os.path.relpath(destination.resolve(), root)}, "
                    f"not {os.path.relpath(source, root)}",
                    f"delete it and run `pnpm agents:sync`; edit {target['source']} in .agents/ instead",
                    rule))
    return errors


def makefile_targets(root: Path) -> list[str]:
    """The Makefile mirrors justfile recipes and never shells out to `just`."""
    rule = "makefile-targets"
    recipes = set(justfile_recipes((root / "justfile").read_text()))
    errors: list[str] = []
    for line in (root / "Makefile").read_text().splitlines():
        if not line.startswith("\t"):
            target = MAKEFILE_TARGET.match(line)
            if target and target.group(1) not in recipes:
                errors.append(violation(
                    "Makefile", f"the {target.group(1)} target has no justfile recipe",
                    "delete the dead target, or add the recipe it mirrors to the justfile",
                    rule))
            continue
        command = line.strip().lstrip("@-")
        if not command or command.startswith(MAKE_SHELL_NOISE):
            continue
        if re.search(r"(^|[;&|(]\s*)just(\s|$)", command):
            errors.append(violation(
                "Makefile", f"the target runs `just`, which only wraps the command: {command}",
                "run the underlying tool directly; the Makefile is an independent alternative",
                rule))
    return errors


RULES = {
    "cooldown-alignment": cooldown_alignment,
    "unsafe-code-deny": unsafe_code_deny,
    "clippy-deny-warnings": clippy_deny_warnings,
    "managed-symlinks": managed_symlinks,
    "makefile-targets": makefile_targets,
}


def check(root: Path) -> list[str]:
    errors: list[str] = []
    for rule, run in RULES.items():
        try:
            errors.extend(run(root))
        except (KeyError, OSError, ValueError) as error:
            errors.append(violation(
                rule, f"the rule could not read its input: {error}",
                "restore the file the rule inspects", rule))
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args()
    errors = check(args.root)
    if errors:
        print("\n\n".join(errors), file=sys.stderr)
        print(f"\n{len(errors)} repository invariant violation(s).", file=sys.stderr)
        return 1
    print(f"Repository invariants passed ({len(RULES)} rules).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
