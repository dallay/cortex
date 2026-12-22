#!/usr/bin/env python3
"""Smoke-test an installed, standalone Rook binary without using real credentials."""

import argparse
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time
import tomllib
from urllib.error import URLError
from urllib.request import build_opener, ProxyHandler, Request


def smoke(binary, archive_root):
    binary = binary.resolve(strict=True)
    archive_root = archive_root.resolve(strict=True)
    version = tomllib.loads((archive_root / 'Cargo.toml').read_text())['package']['version']
    dashboard = archive_root / 'public/build'
    manifest = json.loads((dashboard / 'manifest.json').read_text())['index.html']
    assets = ['index.html', manifest['file'], *manifest.get('css', [])]
    migrations = list((archive_root / 'crates/infrastructure/db-migration/src/migrations').glob('*.sql'))
    if not migrations:
        raise ValueError('no migrations in the source archive')
    with tempfile.TemporaryDirectory(prefix='rook-source-smoke-') as tmp:
        work = Path(tmp)
        # Do not inherit any provider API key, credential, config or proxy.
        env = {'PATH': os.defpath, 'HOME': tmp, 'USERPROFILE': tmp, 'TMPDIR': tmp}
        config_dir = work / 'config'
        config_path = config_dir / 'config.toml'
        env['ROOK_CONFIG'] = str(config_path)
        actual = subprocess.check_output([str(binary), '--version'], cwd=work, env=env, text=True).strip()
        if actual != f'rook {version}':
            raise ValueError(f'CLI version mismatch: {actual}')
        subprocess.run([str(binary), 'init', '--dir', str(config_dir)], cwd=work, env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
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
            with subprocess.Popen([str(binary)], cwd=work, env=env, stdout=log, stderr=log) as process:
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
                    for asset in assets:
                        path = dashboard / asset
                        if not path.resolve().is_relative_to(dashboard.resolve()) or not path.is_file():
                            raise ValueError(f'unsafe or absent packaged dashboard asset: {asset}')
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
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--archive-root', type=Path, required=True)
    args = parser.parse_args()
    smoke(args.binary, args.archive_root)


if __name__ == '__main__':
    main()
