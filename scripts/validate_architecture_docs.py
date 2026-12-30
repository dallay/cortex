#!/usr/bin/env python3
"""Validate Rook C4 and architecture docs against the Rust workspace.

Checks performed without compiling the Rust workspace:
  1. Mermaid fenced blocks in docs/c4/*.md pass syntax validation.
  2. Documented crate names in C2/C3 docs match Cargo.toml workspace members,
     and anthropic-compat-transport is documented across all three guides.
  3. Documented routing strategies in docs/c4/c3-components.md match
     StrategyConfig in apps/rook/src/config.rs.
  4. Documented provider stream() support in docs/c4/c3-components.md matches
     the workspace provider crates.
  5. Removed/stale symbols (anthropic_adapter, PluginId, ModelBased,
     axum::Server::bind) do not reappear in the architecture docs.
"""

from __future__ import annotations

import fnmatch
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

ARCHITECTURE_DOCS = (
    "docs/c4/c2-containers.md",
    "docs/c4/c3-components.md",
    "docs/rook/architecture.md",
)

FORBIDDEN_SYMBOLS = (
    "anthropic_adapter.rs",
    "anthropic_adapter",
    "PluginId",
    "ModelBased",
    "axum::Server::bind",
)

MERMAID_HEADERS = (
    "graph ",
    "flowchart ",
    "sequenceDiagram",
    "classDiagram",
    "stateDiagram",
    "stateDiagram-v2",
    "erDiagram",
    "gantt",
    "pie",
    "journey",
    "gitGraph",
    "C4Context",
    "C4Container",
    "C4Component",
)

SEQUENCE_KEYWORDS = (
    "participant ",
    "actor ",
    "Note ",
    "note ",
    "loop ",
    "alt ",
    "else",
    "opt ",
    "par ",
    "and ",
    "critical ",
    "option ",
    "break ",
    "rect ",
    "end",
    "activate ",
    "deactivate ",
    "autonumber",
    "title ",
    "link ",
    "links ",
    "properties ",
    "create ",
    "destroy ",
    "box ",
)

SEQUENCE_ARROWS = ("-->>", "->>", "--x", "-x", "--)", "-)", "-->", "->")
FENCED_MERMAID_RE = re.compile(r"^```mermaid[ \t]*\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)

PROVIDER_STREAM_SOURCES = {
    "OpenAI": "crates/infrastructure/providers-openai/src/provider.rs",
    "Groq": "crates/infrastructure/providers-openai/src/provider.rs",
    "Anthropic": "crates/infrastructure/providers-anthropic/src/lib.rs",
    "Ollama": "crates/infrastructure/providers-ollama/src/lib.rs",
    "Gemini": "crates/infrastructure/providers-gemini/src/lib.rs",
}


def pascal_to_kebab(name: str) -> str:
    return re.sub(r"(?<!^)(?=[A-Z])", "-", name).lower()


def load_workspace_crates(root: Path) -> tuple[set[str], set[str]]:
    """Return (package_names, member_paths) declared in the Cargo workspace."""
    cargo_toml = root / "Cargo.toml"
    data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    members = data.get("workspace", {}).get("members", [])
    package_names: set[str] = set()
    member_paths: set[str] = set()
    resolved_root = root.resolve()
    for member in members:
        member_paths.add(member)
        member_manifest = (resolved_root / member / "Cargo.toml").resolve()
        if not member_manifest.is_relative_to(resolved_root):
            raise ValueError(f"Workspace member escapes repository root: {member!r}")
        if member_manifest.exists():
            pkg = tomllib.loads(member_manifest.read_text(encoding="utf-8")).get("package", {})
            if "name" in pkg:
                package_names.add(pkg["name"])
    return package_names, member_paths


def extract_routing_strategies(root: Path) -> list[str]:
    """Extract kebab-case routing strategy names from StrategyConfig in config.rs."""
    config_rs = root / "apps" / "rook" / "src" / "config.rs"
    text = config_rs.read_text(encoding="utf-8")
    match = re.search(r"pub\s+enum\s+StrategyConfig\s*\{([^}]*)\}", text, re.DOTALL)
    if not match:
        raise ValueError("Could not find `pub enum StrategyConfig` in apps/rook/src/config.rs")
    variants: list[str] = []
    for raw_line in match.group(1).splitlines():
        line = re.sub(r"//.*", "", raw_line).strip()
        if not line or line.startswith("#"):
            continue
        variant_match = re.match(r"^([A-Z][A-Za-z0-9_]*)\s*,?$", line)
        if variant_match:
            variants.append(pascal_to_kebab(variant_match.group(1)))
    if not variants:
        raise ValueError("StrategyConfig enum has no variants")
    return variants


def validate_mermaid_block(block: str, location: str) -> list[str]:
    """Validate syntax of a single Mermaid diagram block."""
    errors: list[str] = []
    lines = block.splitlines()
    non_empty = [
        (idx + 1, line.strip())
        for idx, line in enumerate(lines)
        if line.strip() and not line.strip().startswith("%%")
    ]
    if not non_empty:
        return [f"{location}: empty Mermaid diagram block"]

    first_line_no, header = non_empty[0]
    if not any(header == h or header.startswith(h) for h in MERMAID_HEADERS):
        errors.append(
            f"{location}:{first_line_no}: unrecognized Mermaid diagram header {header!r}"
        )
        return errors

    # Check balanced double quotes across the entire block.
    quote_count = sum(line.count('"') for _, line in non_empty)
    if quote_count % 2 != 0:
        errors.append(f"{location}: unbalanced double quotes in Mermaid block")

    if header.startswith(("graph ", "flowchart ")):
        errors.extend(_validate_flowchart_block(non_empty[1:], location))
    elif header == "classDiagram":
        errors.extend(_validate_class_diagram_block(non_empty[1:], location))
    elif header == "sequenceDiagram":
        errors.extend(_validate_sequence_diagram_block(non_empty[1:], location))

    return errors


def _validate_flowchart_block(lines: list[tuple[int, str]], location: str) -> list[str]:
    errors: list[str] = []
    subgraph_depth = 0
    in_quotes = False
    bracket_depth = 0
    for line_no, line in lines:
        if not in_quotes:
            if line.startswith("subgraph "):
                subgraph_depth += 1
            elif line == "end":
                subgraph_depth -= 1
                if subgraph_depth < 0:
                    errors.append(f"{location}:{line_no}: unexpected `end` without matching `subgraph`")
        for ch in line:
            if ch == '"':
                in_quotes = not in_quotes
            elif not in_quotes:
                if ch == "[":
                    bracket_depth += 1
                elif ch == "]":
                    bracket_depth -= 1
        if not in_quotes and bracket_depth < 0:
            errors.append(f"{location}:{line_no}: unmatched closing `]` in flowchart")
            bracket_depth = 0
    if subgraph_depth != 0:
        errors.append(f"{location}: unclosed `subgraph` block (depth={subgraph_depth})")
    if bracket_depth != 0:
        errors.append(f"{location}: unclosed `[` bracket in flowchart (depth={bracket_depth})")
    return errors


def _validate_class_diagram_block(lines: list[tuple[int, str]], location: str) -> list[str]:
    errors: list[str] = []
    brace_depth = 0
    for line_no, line in lines:
        if "{" in line:
            brace_depth += line.count("{")
        if "}" in line:
            brace_depth -= line.count("}")
            if brace_depth < 0:
                errors.append(f"{location}:{line_no}: unmatched closing `}}` in classDiagram")
                brace_depth = 0
            continue

        if brace_depth > 0:
            # Member or stereotype inside a class block.
            if line.startswith("<<") and line.endswith(">>"):
                continue
            if line.startswith("--") and line.endswith("--"):
                continue
            if "-&)" in line or re.search(r"-\&\w", line):
                errors.append(
                    f"{location}:{line_no}: malformed return type syntax in classDiagram: {line!r}"
                )
            if line.count("~") % 2 != 0:
                errors.append(
                    f"{location}:{line_no}: unbalanced `~` generic delimiters in classDiagram: {line!r}"
                )
            if line.count("(") != line.count(")"):
                errors.append(
                    f"{location}:{line_no}: unbalanced parentheses in classDiagram member: {line!r}"
                )
            if re.search(r"~[^~]+~\(\)\s*$", line):
                errors.append(
                    f"{location}:{line_no}: stray `()` after generic return type in classDiagram: {line!r}"
                )
    if brace_depth != 0:
        errors.append(f"{location}: unclosed `{{` brace in classDiagram (depth={brace_depth})")
    return errors


def _validate_sequence_diagram_block(lines: list[tuple[int, str]], location: str) -> list[str]:
    errors: list[str] = []
    for line_no, line in lines:
        if any(line == kw or line.startswith(kw) for kw in SEQUENCE_KEYWORDS):
            continue
        if not any(arrow in line for arrow in SEQUENCE_ARROWS):
            errors.append(
                f"{location}:{line_no}: invalid sequenceDiagram statement (missing arrow): {line!r}"
            )
    return errors


def check_mermaid_files(root: Path) -> list[str]:
    errors: list[str] = []
    c4_dir = root / "docs" / "c4"
    md_files = sorted(c4_dir.glob("*.md"))
    if not md_files:
        return ["docs/c4: no markdown files found"]
    for md_file in md_files:
        rel = md_file.relative_to(root).as_posix()
        text = md_file.read_text(encoding="utf-8")
        blocks = list(FENCED_MERMAID_RE.finditer(text))
        if not blocks:
            errors.append(f"{rel}: expected at least one mermaid diagram block")
            continue
        for idx, match in enumerate(blocks, start=1):
            start_line = text[: match.start()].count("\n") + 1
            errors.extend(validate_mermaid_block(match.group(1), f"{rel}:block#{idx}(L{start_line})"))
    return errors


def _crate_matches_workspace(name: str, package_names: set[str], member_paths: set[str]) -> bool:
    if name in package_names or name in member_paths:
        return True
    if "*" in name:
        return any(fnmatch.fnmatch(pkg, name) for pkg in package_names)
    return False


def check_documented_crates(root: Path, package_names: set[str], member_paths: set[str]) -> list[str]:
    errors: list[str] = []

    # 1. C2 Crate Responsibilities table
    c2_path = root / "docs" / "c4" / "c2-containers.md"
    c2_text = c2_path.read_text(encoding="utf-8")
    table_match = re.search(
        r"^## Crate Responsibilities\s*\n+(.*?)(?=^---|\Z)",
        c2_text,
        re.MULTILINE | re.DOTALL,
    )
    if not table_match:
        errors.append("docs/c4/c2-containers.md: missing `## Crate Responsibilities` section")
    else:
        found_c2_crates: list[str] = []
        for line in table_match.group(1).splitlines():
            row = re.match(r"^\|\s*`([^`]+)`\s*\|", line)
            if not row:
                continue
            crate = row.group(1).strip()
            found_c2_crates.append(crate)
            if not _crate_matches_workspace(crate, package_names, member_paths):
                errors.append(
                    f"docs/c4/c2-containers.md: documented crate `{crate}` is not in Cargo.toml workspace"
                )
        if not found_c2_crates:
            errors.append("docs/c4/c2-containers.md: no crates parsed from Crate Responsibilities table")

    # 2. C3 component section headers (`## `<crate>` Components`)
    c3_path = root / "docs" / "c4" / "c3-components.md"
    c3_text = c3_path.read_text(encoding="utf-8")
    c3_crates = re.findall(r"^## `([^`]+)` Components", c3_text, re.MULTILINE)
    if not c3_crates:
        errors.append("docs/c4/c3-components.md: no `## `<crate>` Components` headings found")
    for crate in c3_crates:
        if not _crate_matches_workspace(crate, package_names, member_paths):
            errors.append(
                f"docs/c4/c3-components.md: documented component crate `{crate}` is not in Cargo.toml workspace"
            )

    # 3. anthropic-compat-transport must be documented in all three architecture docs
    if "anthropic-compat-transport" in package_names:
        for rel in ARCHITECTURE_DOCS:
            text = (root / rel).read_text(encoding="utf-8")
            if "anthropic-compat-transport" not in text:
                errors.append(
                    f"{rel}: workspace crate `anthropic-compat-transport` is not documented"
                )

    return errors


def check_routing_strategies(root: Path, strategies: list[str]) -> list[str]:
    errors: list[str] = []
    c3_path = root / "docs" / "c4" / "c3-components.md"
    c3_text = c3_path.read_text(encoding="utf-8")
    section_match = re.search(
        r"^## `rook-usecases` Components\s*\n(.*?)(?=^---|\Z)",
        c3_text,
        re.MULTILINE | re.DOTALL,
    )
    if not section_match:
        return ["docs/c4/c3-components.md: missing `## `rook-usecases` Components` section"]
    section = section_match.group(1)
    for strategy in strategies:
        if not re.search(rf"(?<![A-Za-z0-9_-]){re.escape(strategy)}(?![A-Za-z0-9_-])", section):
            errors.append(
                f"docs/c4/c3-components.md: routing strategy `{strategy}` from StrategyConfig "
                "is missing in `rook-usecases` Components"
            )
    return errors


def _provider_stream_is_stub(root: Path, rel_path: str) -> bool:
    text = (root / rel_path).read_text(encoding="utf-8")
    match = re.search(r"async\s+fn\s+stream\s*\((.*?)\n    \}", text, re.DOTALL)
    if not match:
        raise ValueError(f"Could not locate `async fn stream` in {rel_path}")
    return "not yet implemented" in match.group(1).lower()


def check_provider_streaming_matrix(root: Path) -> list[str]:
    errors: list[str] = []
    c3_path = root / "docs" / "c4" / "c3-components.md"
    c3_text = c3_path.read_text(encoding="utf-8")
    table_match = re.search(
        r"^(\|\s*Method\s*\|[^\n]+)\n\|[-| ]+\|\n((?:\|[^\n]+\n?)+)",
        c3_text,
        re.MULTILINE,
    )
    if not table_match:
        return ["docs/c4/c3-components.md: missing provider method matrix table"]
    headers = [cell.strip() for cell in table_match.group(1).strip().strip("|").split("|")]
    stream_row = None
    for line in table_match.group(2).splitlines():
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if cells and cells[0] == "`stream()`":
            stream_row = cells
            break
    if stream_row is None:
        return ["docs/c4/c3-components.md: missing `` `stream()` `` row in provider matrix"]
    if len(stream_row) != len(headers):
        return ["docs/c4/c3-components.md: malformed `` `stream()` `` row column count"]

    row_by_provider = dict(zip(headers[1:], stream_row[1:]))
    for provider, rel_src in PROVIDER_STREAM_SOURCES.items():
        if provider not in row_by_provider:
            errors.append(
                f"docs/c4/c3-components.md: provider `{provider}` missing from provider matrix"
            )
            continue
        is_stub = _provider_stream_is_stub(root, rel_src)
        expected = "stub" if is_stub else "✅"
        actual = row_by_provider[provider]
        if actual != expected:
            errors.append(
                f"docs/c4/c3-components.md: provider `{provider}` stream() documented as "
                f"{actual!r}, expected {expected!r} (from {rel_src})"
            )
    return errors


def check_forbidden_symbols(root: Path) -> list[str]:
    errors: list[str] = []
    for rel in ARCHITECTURE_DOCS:
        text = (root / rel).read_text(encoding="utf-8")
        for symbol in FORBIDDEN_SYMBOLS:
            if symbol in text:
                errors.append(f"{rel}: contains stale/removed symbol `{symbol}`")
    return errors


def validate(root: Path) -> list[str]:
    errors: list[str] = []
    package_names, member_paths = load_workspace_crates(root)
    strategies = extract_routing_strategies(root)
    errors.extend(check_mermaid_files(root))
    errors.extend(check_documented_crates(root, package_names, member_paths))
    errors.extend(check_routing_strategies(root, strategies))
    errors.extend(check_provider_streaming_matrix(root))
    errors.extend(check_forbidden_symbols(root))
    return errors


def main() -> int:
    errors = validate(ROOT)
    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        print(f"\n{len(errors)} architecture documentation drift error(s).", file=sys.stderr)
        return 1
    print("Architecture documentation validation passed (Mermaid syntax, crates, strategies, streaming).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
