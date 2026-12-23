"""Cargo-enforced inward boundaries plus source checks for standard-library escapes."""
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
CONVENTION = ".agents/contexts/huginn.md"
RULE = "huginn-architecture"
RAW_STRING = re.compile(r"(?:br|r)(#+)?\"")
CHAR_LITERAL = re.compile(
    r"""(?:b)?'(?:[^'\\\r\n]|\\(?:[nrt0\\'\x22]|x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f_]+\}))'"""
)
ALLOWED = {
    "huginn-core": {"async-trait", "futures", "serde", "serde_json", "thiserror", "tokio", "tokio-util", "uuid", "zeroize", "url"},
    "huginn-application": {"huginn-core", "async-trait", "futures", "serde_json", "sha2", "tokio", "uuid"},
}


def violation(location, problem, use):
    return (
        f"{location}: {problem}\n"
        f"    Use: {use}\n"
        f"    Convention: {CONVENTION} · rule: {RULE}"
    )


def mask_non_code(source):
    """Blank Rust comments and string literals before checking source paths."""
    masked = list(source)

    def blank(start, end):
        for position in range(start, end):
            if masked[position] not in "\r\n":
                masked[position] = " "

    index = 0
    while index < len(source):
        if source.startswith("//", index):
            end = source.find("\n", index)
            end = len(source) if end == -1 else end
            blank(index, end)
            index = end
            continue

        if source.startswith("/*", index):
            start = index
            depth = 1
            index += 2
            while index < len(source) and depth:
                if source.startswith("/*", index):
                    depth += 1
                    index += 2
                elif source.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            blank(start, index)
            continue

        raw_string = RAW_STRING.match(source, index)
        if raw_string:
            hashes = raw_string.group(1) or ""
            start = index
            content_start = index + len(raw_string.group(0))
            terminator = f'"{hashes}'
            closing = source.find(terminator, content_start)
            index = len(source) if closing == -1 else closing + len(terminator)
            blank(start, index)
            continue

        char_literal = CHAR_LITERAL.match(source, index)
        if char_literal:
            blank(index, char_literal.end())
            index = char_literal.end()
            continue

        quote = index
        if source.startswith(("b\"", "c\""), index):
            quote += 1
        if source[quote] == '"':
            start = index
            index = quote + 1
            while index < len(source):
                if source[index] == "\\":
                    index += 2
                elif source[index] == '"':
                    index += 1
                    break
                else:
                    index += 1
            blank(start, index)
            continue

        index += 1

    return "".join(masked)


def uses_concrete_io(source):
    io_module = r"(?:fs|process|net)"
    if (re.search(rf"\b(?:std|tokio)\s*::\s*{io_module}\b", source)
            or re.search(rf"\buse\s+(?:std|tokio)\s*::\s*\{{[^;]*\b{io_module}\b", source)):
        return True

    aliases = re.findall(
        r"\b(?:use\s+|extern\s+crate\s+)(?:std|tokio)\s+as\s+([A-Za-z_]\w*)",
        source,
    )
    aliases.extend(re.findall(
        r"\buse\s+(?:std|tokio)\s*::\s*\{[^}]*\bself\s+as\s+([A-Za-z_]\w*)",
        source,
    ))
    if any(re.search(rf"\b{re.escape(alias)}\s*::\s*{io_module}\b", source)
           for alias in aliases):
        return True

    has_glob_import = re.search(r"\buse\s+(?:std|tokio)\s*::\s*\*\s*;", source)
    return bool(has_glob_import and re.search(rf"\b{io_module}\s*::", source))


def check(metadata):
    errors = []
    packages = {p["name"]: p for p in metadata["packages"]}
    for name, allowed in ALLOWED.items():
        package = packages[name]
        # Check all declarations, including optional and target-specific edges.
        # Tests live on the inward side too; no adapter back doors through dev deps.
        for dep in package["dependencies"]:
            if dep["name"] not in allowed:
                errors.append(violation(
                    f"{name}/Cargo.toml",
                    f"depends on forbidden {dep['name']}",
                    "keep core contracts in huginn-core and orchestration in "
                    "huginn-application; put adapters in huginn-runtime or "
                    "huginn-presentation and wire them in apps/huginn",
                ))
        for source in (Path(package["manifest_path"]).parent / "src").rglob("*.rs"):
            text = mask_non_code(source.read_text())
            if uses_concrete_io(text):
                errors.append(violation(
                    source.relative_to(ROOT).as_posix(),
                    "uses concrete filesystem/process/network I/O",
                    "move that I/O to an adapter in huginn-runtime and expose "
                    "it through a core port",
                ))
            adapter = re.search(
                r"\b(huginn_runtime|huginn_presentation|reqwest|rusqlite|rmcp|ratatui|crossterm)\s*::",
                text,
            )
            if adapter:
                errors.append(violation(
                    source.relative_to(ROOT).as_posix(),
                    f"imports adapter {adapter.group(1)}",
                    "move adapter use to huginn-runtime or huginn-presentation "
                    "and wire it in apps/huginn",
                ))
    return errors


def main():
    result = subprocess.run(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
                            cwd=ROOT, check=True, capture_output=True, text=True)
    metadata = json.loads(result.stdout)
    errors = check(metadata)
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    # Negative control: a renamed, optional, target-specific dependency still fails.
    injected = json.loads(result.stdout)
    package = next(p for p in injected["packages"] if p["name"] == "huginn-application")
    package["dependencies"].append({"name": "reqwest", "rename": "transport", "optional": True})
    if not check(injected):
        raise AssertionError("architecture guard failed its negative control")
    print("Huginn architecture boundaries passed (including negative control)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
