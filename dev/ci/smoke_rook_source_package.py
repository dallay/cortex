#!/usr/bin/env python3
"""Smoke-test an installed, standalone Rook binary without using real credentials."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time
import tomllib
from urllib.error import URLError
from urllib.request import build_opener, ProxyHandler, Request


def installed_inputs(staging):
    """Select only the archive and Rook installed by the verification helper."""
    staging = staging.resolve(strict=True)
    source_path = staging / 'source/Cargo.toml'
    if source_path.resolve(strict=True) != source_path or not source_path.is_file():
        raise ValueError('expected a regular source manifest')
    source_manifest = tomllib.loads(source_path.read_text())['package']
    version = source_manifest['version']
    if source_manifest['name'] != 'dallay-rook' or not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?', version):
        raise ValueError('unexpected source package identity')
    binary = staging / 'install/bin/rook'
    if (binary.is_symlink() or not binary.is_file() or not os.access(binary, os.X_OK)
            or binary.resolve() != binary):
        raise ValueError('expected a regular installed Rook executable in staging/install/bin')
    archive_root = staging / 'extract' / f'dallay-rook-{version}'
    if not archive_root.is_dir() or archive_root.resolve() != archive_root:
        raise ValueError('expected a real extracted Rook archive in staging/extract')
    manifest_path = archive_root / 'Cargo.toml'
    if manifest_path.resolve(strict=True) != manifest_path or not manifest_path.is_file():
        raise ValueError('expected a regular archive manifest')
    manifest = tomllib.loads(manifest_path.read_text())['package']
    if manifest['name'] != 'dallay-rook' or manifest['version'] != version:
        raise ValueError('archive identity does not match the source manifest')
    return binary, archive_root


def dashboard_assets(dashboard, names):
    """Match manifest names against actual contained files, never open a supplied path."""
    if dashboard.resolve(strict=True) != dashboard or not dashboard.is_dir():
        raise ValueError('expected a real packaged dashboard directory')
    present = {path.relative_to(dashboard).as_posix(): path
               for path in dashboard.rglob('*')
               if path.is_file() and path.resolve() == path}
    selected = []
    for name in names:
        if name not in present:
            raise ValueError(f'unsafe or absent packaged dashboard asset: {name}')
        selected.append(present[name])
    return selected


def smoke(staging):
    binary, archive_root = installed_inputs(staging)
    version = tomllib.loads((archive_root / 'Cargo.toml').read_text())['package']['version']
    dashboard = archive_root / 'public/build'
    manifest_path, = dashboard_assets(dashboard, ['manifest.json'])
    manifest = json.loads(manifest_path.read_text())['index.html']
    assets = dashboard_assets(dashboard, ['index.html', manifest['file'], *manifest.get('css', [])])
    migrations = list((archive_root / 'crates/infrastructure/db-migration/src/migrations').glob('*.sql'))
    if not migrations:
        raise ValueError('no migrations in the source archive')
    with tempfile.TemporaryDirectory(prefix='rook-source-smoke-') as tmp:
        work = Path(tmp)
        # Execute a fixed relative binary name from a private temporary directory.
        # The input cannot supply a command or arguments; no shell is invoked.
        shutil.copy2(binary, work / 'rook')
        # Do not inherit any provider API key, credential, config or proxy.
        env = {'PATH': os.defpath, 'HOME': tmp, 'USERPROFILE': tmp, 'TMPDIR': tmp}
        config_dir = work / 'config'
        config_path = config_dir / 'config.toml'
        env['ROOK_CONFIG'] = str(config_path)
        actual = subprocess.check_output(['./rook', '--version'], cwd=work, env=env, text=True).strip()
        if actual != f'rook {version}':
            raise ValueError(f'CLI version mismatch: {actual}')
        subprocess.run(['./rook', 'init', '--dir', 'config'], cwd=work, env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        config = config_path.read_text()
        if config.count('port = 3773') != 1 or 'host = "127.0.0.1"' not in config:
            raise ValueError('unexpected default server config; refusing to start')
        config_path.write_text(config.replace('port = 3773', f'port = {port}'))
        opener = build_opener(ProxyHandler({}))
        base = f'http://127.0.0.1:{port}'

        def request(route, timeout):
            return opener.open(Request(base + route, headers={'Host': 'localhost'}), timeout=timeout)
        with (work / 'server.log').open('wb') as log:
            with subprocess.Popen(['./rook'], cwd=work, env=env, stdout=log, stderr=log) as process:
                try:
                    deadline = time.monotonic() + 30
                    last_error = None
                    while time.monotonic() < deadline:
                        if process.poll() is not None:
                            raise RuntimeError(f'Rook exited during startup ({process.returncode})')
                        try:
                            with request('/health', 1) as response:
                                health = json.load(response)
                            break
                        except (OSError, URLError) as error:
                            last_error = str(error)
                            time.sleep(0.25)
                    else:
                        raise RuntimeError(f'Rook health endpoint not ready: {last_error}')
                    if health.get('app_name') != 'Rook' or health.get('status') != 'no_providers_configured' or health.get('providers') != []:
                        raise ValueError('isolated health response is not a fresh provider-free Rook instance')
                    if health.get('version') != version:
                        raise ValueError(f'health version mismatch: expected {version}, got {health.get("version")}')
                    for path in assets:
                        asset = path.relative_to(dashboard).as_posix()
                        route = '/' if asset == 'index.html' else '/dashboard/' + asset
                        with request(route, 5) as response:
                            if response.read() != path.read_bytes():
                                raise ValueError(f'dashboard asset mismatch: {asset}')
                    with sqlite3.connect(config_dir / 'rook.db') as database:
                        applied = database.execute('SELECT COUNT(*) FROM _migrations').fetchone()[0]
                    if applied != len(migrations):
                        raise ValueError(f'applied {applied} of {len(migrations)} packaged migrations')
                    print(f'{actual}; health HTTP 200; {len(assets)} exact dashboard assets; {applied} migrations')
                finally:
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=10)
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    # The helper enters its newly created private staging directory before
    # invoking this script. No command-line path or executable is accepted.
    smoke(Path.cwd())


if __name__ == '__main__':
    main()
