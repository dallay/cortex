#!/usr/bin/env python3
"""Generate and validate a source-only Rook distribution outside the workspace."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tomllib


# Rust comments and literals are opaque; only path-head tokens may be changed.
_RAW = re.compile(r'(?:br|cr|r)(#*)"')
_QUOTED = re.compile(r'(?:b|c)?"(?:\\[\s\S]|[^"\\])*"')
_CHAR = re.compile(r"(?:b)?'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|[^\n])|[^'\\\n])'")
_TOKEN = re.compile(r'(?:r#)?[A-Za-z_][A-Za-z_0-9]*|::|\S')


def code_tokens(source):
    """Yield the spelling and offsets of Rust tokens outside literals/comments."""
    index = 0
    while index < len(source):
        if source[index].isspace():
            index += 1
            continue
        if source.startswith('//', index):
            end = source.find('\n', index)
            index = len(source) if end < 0 else end
            continue
        if source.startswith('/*', index):
            start = index
            depth = 1
            index += 2
            while depth and index < len(source):
                if source.startswith('/*', index):
                    depth += 1
                    index += 2
                elif source.startswith('*/', index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            if depth:
                raise ValueError(f'unterminated Rust comment at {start}')
            continue
        raw = _RAW.match(source, index)
        if raw:
            close = '"' + raw.group(1)
            end = source.find(close, raw.end())
            if end < 0:
                raise ValueError(f'unterminated Rust raw string at {index}')
            end += len(close)
            yield '<literal>', index, end
            index = end
            continue
        literal = _QUOTED.match(source, index) or _CHAR.match(source, index)
        if literal:
            yield '<literal>', index, literal.end()
            index = literal.end()
            continue
        if source[index] == '"' or source.startswith(('b"', 'c"'), index):
            raise ValueError(f'unterminated Rust string at {index}')
        token = _TOKEN.match(source, index)
        yield token.group(), index, token.end()
        index = token.end()


def project_source(source, module, local_names, *, binary=False):
    """Rebase internal crate path heads while preserving all other source bytes."""
    tokens = list(code_tokens(source))
    edits = []
    # Preserve bare imports and name resolution through them. Only top-level
    # bare imports are supported; a nested one needs a scope-aware projection.
    bare_imports = set()
    depth = 0
    for i, (value, _, _) in enumerate(tokens):
        if value == '{':
            depth += 1
        elif value == '}':
            depth -= 1
        elif value in local_names and i and i + 1 < len(tokens) and tokens[i - 1][0] == 'use' and tokens[i + 1][0] == ';':
            if depth:
                raise ValueError(f'unsupported nested bare import: {value}')
            bare_imports.add(value)
    prefix = 'rook' if binary else 'crate'
    for i, (value, start, end) in enumerate(tokens):
        previous = tokens[i - 1][0] if i else None
        following = tokens[i + 1][0] if i + 1 < len(tokens) else None
        if module and value == 'crate' and following == '::':
            if previous == '$':
                raise ValueError('unsupported $crate macro path in projected module')
            edits.append((start, end, f'crate::{module}'))
        elif value in local_names and previous not in ('::', '.', '$') and (
            (following == '::' and value not in bare_imports) or (previous == 'use' and following in (';', 'as'))
        ):
            edits.append((start, end, f'{prefix}::{value}'))
    for start, end, replacement in reversed(edits):
        source = source[:start] + replacement + source[end:]
    return source


CRATES_IO = 'registry+https://github.com/rust-lang/crates.io-index'


def locked_external_version(lock, parent, dependency):
    """Resolve an external direct dependency against its parent's locked edges."""
    name = dependency['name']
    edges = [edge.split() for edge in parent.get('dependencies', []) if edge.split()[0] == name]
    candidates = [p for p in lock if p['name'] == name and p.get('source') == CRATES_IO
                  and any(len(edge) == 1 or edge[1] == p['version'] for edge in edges)]
    if len(candidates) != 1:
        raise ValueError(f'{parent["name"]}: cannot resolve exactly one registry entry for {name}')
    return candidates[0]['version']


def merge_dependency(deps, dependency, version):
    """Combine resolved features; reject incompatible or non-registry edges."""
    if dependency.get('source') != CRATES_IO or dependency.get('registry') or dependency.get('path'):
        raise ValueError(f'{dependency["name"]}: expected crates.io registry dependency')
    if dependency.get('optional') or dependency.get('rename') or dependency.get('kind'):
        raise ValueError(f'{dependency["name"]}: unsupported optional, renamed or build dependency')
    name = dependency['name']
    # Cargo ignores build metadata in requirements; the complete version and
    # checksum remain locked and are verified by validate_projected_lock.
    pinned = '=' + version.split('+', 1)[0]
    if any(key[1] == name and existing['version'] != pinned for key, existing in deps.items()):
        raise ValueError(f'{name}: conflicting locked versions')
    key = (dependency.get('target'), name)
    current = deps.setdefault(key, {'version': pinned, 'default-features': False, 'features': []})
    current['default-features'] |= dependency['uses_default_features']
    current['features'] = sorted(set(current['features']) | set(dependency['features']))


def render_manifest(root, dependencies):
    """Render a single Cargo package, never referencing the original workspace."""
    quote = json.dumps
    lines = ['[package]', 'name = "dallay-rook"', f'version = {quote(root["version"])}',
             f'edition = {quote(root["edition"])}', f'rust-version = {quote(root["rust_version"])}',
             f'description = {quote(root["description"])}', f'repository = {quote(root["repository"])}',
             'license-file = "LICENSE"', 'readme = "README.md"',
             'include = ["/src/**", "/crates/**", "/public/build/**", "/resources/views/**", "/build.rs", "/LICENSE", "/README.md", "/CHANGELOG.md"]',
             '', '[lib]', 'name = "rook"', 'path = "src/lib.rs"', '', '[[bin]]',
             'name = "rook"', 'path = "src/main.rs"', '', '[lints.rust]', 'unsafe_code = "deny"']
    targets = sorted({target for target, _ in dependencies}, key=lambda target: target or '')
    for target in targets:
        lines.extend(['', '[dependencies]' if target is None else f'[target.{quote(target)}.dependencies]'])
        for (dep_target, name), values in sorted(dependencies.items(), key=lambda item: item[0][1]):
            if dep_target != target:
                continue
            features = quote(values['features'])
            default = str(values['default-features']).lower()
            lines.append(f'{quote(name)} = {{ version = {quote(values["version"])}, default-features = {default}, features = {features} }}')
    return '\n'.join(lines) + '\n'


def production_closure(packages, root):
    """Return the dependency-first internal normal/build closure, never dev-only crates."""
    root = root.resolve()
    by_path = {Path(p['manifest_path']).resolve().parent: p for p in packages}
    result = []
    visited = set()
    active = set()

    def visit(path):
        if path in visited:
            return
        if path in active or not path.is_relative_to(root) or path not in by_path:
            raise ValueError(f'unsupported dependency path or cycle: {path}')
        active.add(path)
        for dep in by_path[path]['dependencies']:
            if dep.get('path') and dep.get('kind') != 'dev':
                if dep.get('kind') == 'build':
                    raise ValueError('local build dependencies are not supported')
                visit(Path(dep['path']).resolve())
        active.remove(path)
        visited.add(path)
        result.append(by_path[path])

    visit(root / 'apps/rook')
    return result


def copy_checked_file(source, destination, boundary):
    """Copy a regular file, rejecting symlinks in or above its relative path."""
    relative = source.relative_to(boundary)
    cursor = boundary
    for part in relative.parts:
        cursor = cursor / part
        if cursor.is_symlink():
            raise ValueError(f'symlink not allowed: {cursor}')
    if not source.is_file() or not source.resolve().is_relative_to(boundary.resolve()):
        raise ValueError(f'file outside source boundary: {source}')
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)


def validate_projected_lock(original, projected):
    """Every registry entry must have the same version, source and checksum as before."""
    def fingerprint(pkg):
        return tuple(pkg.get(key) for key in ('name', 'version', 'source', 'checksum'))
    allowed = {fingerprint(pkg) for pkg in original if pkg.get('source') == CRATES_IO}
    for pkg in projected:
        if pkg.get('source') is None and pkg['name'] == 'dallay-rook':
            continue
        if fingerprint(pkg) not in allowed:
            raise ValueError(f'{pkg["name"]} {pkg["version"]}: not in workspace lock')


def generate(root, output, *, fetch_registry=False):
    """Project a clean checkout into an empty external directory; never publish."""
    from check_rook_cargo_release import dashboard_blockers

    root = root.resolve()
    output = output.resolve()
    if output.is_relative_to(root) or output.exists():
        raise ValueError('output must be a new directory outside the source checkout')

    def tracked_files(path):
        return subprocess.check_output(['git', 'ls-files', '-z', '--', str(path)], cwd=root, text=True).split('\0')

    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--no-deps', '--format-version', '1', '--locked', '--offline',
    ], cwd=root, text=True))
    closure = production_closure(metadata['packages'], root)
    original_lock = tomllib.loads((root / 'Cargo.lock').read_text())['package']
    root_package = closure[-1]
    local_names = {p['name'].replace('-', '_') for p in closure[:-1]}
    if len(local_names) != len(closure) - 1:
        raise ValueError('colliding local crate names')
    deps = {}
    inputs = ['Cargo.toml', 'Cargo.lock', '.cargo/config.toml', 'LICENSE', 'pnpm-lock.yaml', 'package.json']
    for pkg in closure:
        directory = Path(pkg['manifest_path']).parent.relative_to(root)
        inputs.append(str(directory))
        expected_lib = pkg['name'].replace('-', '_')
        if [t['name'] for t in pkg['targets'] if 'lib' in t['kind']] != [expected_lib]:
            raise ValueError(f'{pkg["name"]}: unexpected library target')
        if pkg.get('features'):
            raise ValueError(f'{pkg["name"]}: local features are not supported by source projection')
        if pkg.get('publish') == [] and pkg['name'] != 'providers-core':
            raise ValueError(f'{pkg["name"]}: new publish opt-out needs an explicit source-boundary decision')
        if any('custom-build' in target['kind'] for target in pkg['targets']) and pkg['name'] not in ('rook', 'db-migration'):
            raise ValueError(f'{pkg["name"]}: unsupported build script')
        parent = next((p for p in original_lock if p['name'] == pkg['name'] and p['version'] == pkg['version'] and p.get('source') is None), None)
        if parent is None:
            raise ValueError(f'{pkg["name"]}: missing local lock entry')
        for dep in pkg['dependencies']:
            if dep.get('kind') == 'dev' or dep.get('path'):
                continue
            version = locked_external_version(original_lock, parent, dep)
            merge_dependency(deps, dep, version)

    # Source files, manifests and dashboard build inputs must match HEAD.
    if subprocess.run(['git', 'diff', '--quiet', 'HEAD', '--', *inputs], cwd=root, check=False).returncode:
        raise ValueError('source inputs differ from HEAD')
    output.mkdir()
    (output / 'Cargo.toml').write_text(render_manifest(root_package, deps), encoding='utf-8')
    copy_checked_file(root / 'Cargo.lock', output / 'Cargo.lock', root)
    copy_checked_file(root / '.cargo/config.toml', output / '.cargo/config.toml', root)
    copy_checked_file(root / 'LICENSE', output / 'LICENSE', root)
    for filename in ('README.md', 'CHANGELOG.md', 'build.rs'):
        copy_checked_file(root / 'apps/rook' / filename, output / filename, root)

    modules = []
    for pkg in closure:
        name = pkg['name']
        directory = Path(pkg['manifest_path']).parent.relative_to(root)
        source_dir = directory / 'src'
        module = None if name == 'rook' else name.replace('-', '_')
        if module:
            # Keep original file layout, including include_str! relative assets.
            if not re.fullmatch(r'[A-Za-z_][A-Za-z_0-9]*', module):
                raise ValueError(f'invalid module identifier: {module}')
            modules.append(f'#[doc(hidden)]\n#[path = "../{source_dir.as_posix()}/lib.rs"]\npub mod {module};\n')
        direct_local_names = {d['name'].replace('-', '_') for d in pkg['dependencies']
                              if d.get('path') and d.get('kind') != 'dev'}
        for rel in tracked_files(source_dir):
            if not rel:
                continue
            source = root / rel
            target = output / (Path(rel).relative_to(directory) if name == 'rook' else rel)
            if target.suffix not in {'.rs', '.sql', '.json', '.html', '.svg'}:
                raise ValueError(f'unexpected module source asset: {source}')
            copy_checked_file(source, target, root)
            if target.suffix == '.rs':
                text = project_source(target.read_text(encoding='utf-8'), module, direct_local_names,
                                      binary=(name == 'rook' and target.name == 'main.rs'))
                if name == 'db-migration' and target.name == 'lib.rs':
                    old = 'embed_migrations!("src/migrations");'
                    if text.count(old) != 1:
                        raise ValueError('migration macro changed; review its source projection')
                    text = text.replace(old, f'embed_migrations!("{source_dir.as_posix()}/migrations");')
                target.write_text(text, encoding='utf-8')
    with (output / 'src/lib.rs').open('a', encoding='utf-8') as library:
        library.write('\n// Internal workspace crates projected at package time.\n' + '\n'.join(modules))
    for rel in tracked_files('apps/rook/resources/views'):
        if rel:
            copy_checked_file(root / rel, output / Path(rel).relative_to('apps/rook'), root)
    dashboard = root / 'apps/rook/public/build'
    if not dashboard.is_dir():
        raise ValueError('build Rook dashboard from the frozen pnpm lockfile first')
    dashboard_paths = []
    for path in sorted(dashboard.rglob('*')):
        if path.is_symlink():
            raise ValueError(f'dashboard symlink not allowed: {path}')
        if not path.is_file():
            continue
        if path.suffix not in {'.js', '.css', '.json', '.html', '.png', '.svg', '.ico', '.xml', '.txt', '.woff', '.woff2', '.webp', '.jpg', '.jpeg'}:
            raise ValueError(f'unexpected dashboard asset: {path}')
        rel = Path('public/build') / path.relative_to(dashboard)
        dashboard_paths.append(rel.as_posix())
        copy_checked_file(path, output / rel, root)
    blockers = dashboard_blockers(dashboard_paths, dashboard)
    if blockers:
        raise ValueError('; '.join(blockers))
    # Cargo prunes the workspace lock to this package's graph without fetching.
    registry_flags = [] if fetch_registry else ['--offline']
    subprocess.check_output(['cargo', 'metadata', '--format-version', '1', *registry_flags], cwd=output, text=True)
    projected_lock = tomllib.loads((output / 'Cargo.lock').read_text())['package']
    validate_projected_lock(original_lock, projected_lock)
    subprocess.check_output(['cargo', 'metadata', '--format-version', '1', '--locked', '--offline'], cwd=output, text=True)
    print(f'Generated {root_package["version"]}: {len(closure) - 1} internal modules, {len(projected_lock)-1} registry packages from workspace lock')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--fetch-registry', action='store_true', help='allow fetching locked crates.io dependencies on a clean runner')
    args = parser.parse_args()
    generate(Path(__file__).resolve().parents[2], args.output, fetch_registry=args.fetch_registry)


if __name__ == '__main__':
    main()
