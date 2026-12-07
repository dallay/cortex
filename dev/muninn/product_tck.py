"""TCK normativo sobre producto actual hash en Docker aislado; sin inferencia."""
import argparse
from contextlib import contextmanager
import csv
import hashlib
import json
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile

from product_chain_fixture import ProductFixture
from product_tck_process import run_profile
from product_tck_report import build_profile_receipt, validate_profile_result
from product_tck_selector import select_profiles
from product_tck_transport import profile_connections
from reference import verify_source_tree
from rust_tck_spike import (SILVER_SPLIT_PROFILES, load_normative_lock,
                            profile_selector as rust_profile_selector)
from tck_runner import prepare_suite


# El perfil combinado `silver` no se ejecuta aquí: mezclaría H2 (largo plazo) con
# los casos de reasoning de H3 en una sola evidencia.
GOLD_CROSS_MEMORY_PROFILE = 'gold-cross-memory'
GOLD_CROSS_MEMORY_FILE = 'v1/test_cross_memory.py'
GOLD_CROSS_MEMORY_CASES = 18
PLATINUM_PROFILE = 'platinum'
PLATINUM_FILE = 'v1/test_platinum.py'
PLATINUM_CASES = 11
PROFILES = ('messages', 'chains', 'search', 'schema', 'bronze', *SILVER_SPLIT_PROFILES,
            GOLD_CROSS_MEMORY_PROFILE, PLATINUM_PROFILE)


def profile_selector(profile, items, suite=None):
    """Select the pinned cross-memory Gold or Platinum marker cases without broadening scope."""
    if profile == PLATINUM_PROFILE:
        return _select_platinum(items, suite)
    if profile != GOLD_CROSS_MEMORY_PROFILE:
        return rust_profile_selector(profile, items, suite)
    if suite is None:
        raise ValueError('El perfil Gold requiere el source suite fijado')
    selected = {item['nodeid'] for item in items
                if item['nodeid'].startswith(GOLD_CROSS_MEMORY_FILE + '::')
                and 'gold' in item['markers']}
    if len(selected) != GOLD_CROSS_MEMORY_CASES:
        raise ValueError(f'El inventario Gold cross-memory debe contener exactamente {GOLD_CROSS_MEMORY_CASES} IDs')
    if any(not nodeid.startswith(GOLD_CROSS_MEMORY_FILE + '::') for nodeid in selected):
        raise ValueError('El inventario Gold cross-memory contiene IDs fuera del archivo fijado')
    arguments = [str(Path(suite) / nodeid) for nodeid in sorted(selected)]
    return selected, arguments


def _select_platinum(items, suite=None):
    """Select exactly the pinned Platinum marker cases from test_platinum.py."""
    if suite is None:
        raise ValueError('El perfil Platinum requiere el source suite fijado')
    selected = {item['nodeid'] for item in items
                if item['nodeid'].startswith(PLATINUM_FILE + '::')
                and 'platinum' in item['markers']}
    if len(selected) != PLATINUM_CASES:
        raise ValueError(
            f'El inventario Platinum debe contener exactamente {PLATINUM_CASES} IDs; '
            f'se encontraron {len(selected)}'
        )
    if any(not nodeid.startswith(PLATINUM_FILE + '::') for nodeid in selected):
        raise ValueError('El inventario Platinum contiene IDs fuera del archivo fijado')
    arguments = [str(Path(suite) / nodeid) for nodeid in sorted(selected)]
    return selected, arguments


@contextmanager
def start_peer(fixture, owner):
    """Start an authenticated peer from the binary selected by the operator."""
    peer = ProductFixture(fixture.binary, owner_identifier=owner)
    peer.uri = fixture.uri
    peer.password = fixture.password
    try:
        peer.start_bridge()
        yield peer
    finally:
        peer.stop_bridge()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--sources', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--profile', action='append', choices=PROFILES, metavar='PROFILE',
                        help='Ejecuta solo el perfil indicado; se puede repetir')
    parser.add_argument('--preserve-conversation-owner', action='store_true',
                        help='Use an explicit decoder for the user_id the pinned adapter discards')
    args = parser.parse_args()
    try:
        profiles = select_profiles(args.profile, PROFILES)
    except ValueError as error:
        parser.error(str(error))
    base = Path(__file__).resolve().parent
    lock = load_normative_lock(base)
    verify_source_tree(args.sources.parent, {args.sources.name: lock})
    args.output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as directory, ProductFixture(args.binary) as fixture:
        suite = Path(directory) / 'suite'
        hashes = prepare_suite(args.sources, suite)
        (suite / 'v1/conftest.py').write_text(
            (base / 'product_tck_conftest.py').read_text(encoding='utf-8'),
            encoding='utf-8',
        )
        inventory = Path(directory) / 'collection.json'
        (suite / 'inventory_plugin.py').write_text('''import json
from pathlib import Path
import pytest
@pytest.hookimpl(tryfirst=True)
def pytest_collection_modifyitems(items):
    Path('collection.json').write_text(json.dumps([{'nodeid': i.nodeid, 'markers': sorted({m.name for m in i.iter_markers()})} for i in items], indent=2))
''', encoding='utf-8')
        import os
        env = {**os.environ, 'PYTHONPATH': os.pathsep.join(map(str, (args.sources.resolve(), suite, base))),
               'PYTEST_DISABLE_PLUGIN_AUTOLOAD': '1', 'PYTHONDONTWRITEBYTECODE': '1',
               'MUNINN_TCK_PRESERVE_CONVERSATION_OWNER':
                   '1' if args.preserve_conversation_owner else '0'}
        # Never pass executable paths or Bolt credentials into the test child.
        for key in ('MUNINN_TCK_BINARY', 'MUNINN_TCK_FIXTURE_URI',
                    'MUNINN_TCK_FIXTURE_PASSWORD', 'MUNINN_TCK_CONNECTIONS'):
            env.pop(key, None)
        env.pop('PYTEST_ADDOPTS', None)
        env.pop('PYTEST_PLUGINS', None)
        command = [sys.executable, '-m', 'pytest', '-c', str(base / 'tck-pytest.ini'),
                   '--rootdir', str(suite), '--import-mode=importlib', '-q', '--tb=short',
                   '-p', 'pytest_asyncio.plugin', '-p', 'pytest_jsonreport.plugin', '-p', 'pytest_metadata.plugin']
        with (args.output / 'collection.log').open('w') as log:
            code = subprocess.run(command + [str(suite / 'v1'), '--collect-only', '-p', 'inventory_plugin'], cwd=directory, env=env, stdout=log, stderr=log).returncode
        if code:
            raise RuntimeError('No se pudo coleccionar TCK normativo')
        items = json.loads(inventory.read_text())
        shutil.copyfile(inventory, args.output / 'collection.json')
        results = {}
        for profile in profiles:
            selected, selector = profile_selector(profile, items, suite)
            report = args.output.resolve() / (profile + '.json')
            with profile_connections(fixture, selected, lambda owner: start_peer(fixture, owner)) as connections:
                profile_env = {**env, 'MUNINN_TCK_CONNECTIONS': connections}
                with (args.output / (profile + '.log')).open('w') as log:
                    code = run_profile(command, selector, report, profile_env, log)
            data = json.loads(report.read_text())
            tests = data.get('tests', [])
            observed = [t.get('nodeid') for t in tests if isinstance(t, dict)]
            validation_error = None
            try:
                validate_profile_result(selected, code, data)
            except ValueError as error:
                validation_error = str(error)
            try:
                receipt = build_profile_receipt(items, selected, tests)
            except ValueError as error:
                receipt = None
                validation_error = validation_error or str(error)
            results[profile] = {'exit_code': code, 'selected': len(selected), 'observed': len(observed),
                                'collection_matches': selected == set(observed), 'summary': data.get('summary', {}),
                                'valid': validation_error is None, 'validation_error': validation_error,
                                'receipt': receipt}
        summary = {'commit': lock['commit'], 'historical_commit': lock['historical_commit'],
                   'binary_sha256': fixture.binary_sha256, 'neo4j_image_id': fixture.image,
                   'provider': 'hash', 'inference': False,
                   'bridge_owner_mode': 'authenticated_manifest_fixture_owners',
                   'conversation_decoder': ('preserve_wire_owner'
                                            if args.preserve_conversation_owner else 'pinned'),
                   'official_test_hashes': hashes,
                   'collected': len(items), 'bronze': sum('bronze' in i['markers'] for i in items),
                   'silver': sum('silver' in i['markers'] for i in items), 'profiles': results}
        (args.output / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
        print(json.dumps(summary, indent=2))
        if any(not result['valid'] for result in results.values()):
            raise SystemExit(2)


if __name__ == '__main__':
    main()
