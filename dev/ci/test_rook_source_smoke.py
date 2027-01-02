from pathlib import Path
import tempfile
import subprocess
import sys
import unittest

import smoke_rook_source_package as smoke


class SourceSmokeInputsTests(unittest.TestCase):
    def test_only_installed_rook_and_matching_archive_are_selected(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp)
            (stage / 'source').mkdir()
            (stage / 'source/Cargo.toml').write_text('[package]\nname="dallay-rook"\nversion="1.2.3"\n')
            binary = stage / 'install/bin/rook'
            binary.parent.mkdir(parents=True)
            binary.write_text('fixture')
            binary.chmod(0o700)
            archive = stage / 'extract/dallay-rook-1.2.3'
            archive.mkdir(parents=True)
            (archive / 'Cargo.toml').write_text('[package]\nname="dallay-rook"\nversion="1.2.3"\n')
            self.assertEqual(smoke.installed_inputs(stage), (binary.resolve(), archive.resolve()))
            binary.unlink()
            binary.symlink_to('/bin/sh')
            with self.assertRaisesRegex(ValueError, 'regular installed Rook'):
                smoke.installed_inputs(stage)

    def test_cli_rejects_an_external_staging_path(self):
        script = Path(__file__).with_name('smoke_rook_source_package.py').resolve()
        result = subprocess.run([sys.executable, str(script), '--staging', '/outside'],
                                capture_output=True, text=True)
        self.assertIn('unrecognized arguments', result.stderr)
        self.assertEqual(result.returncode, 2)

    def test_dashboard_assets_cannot_escape_or_follow_symlinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            dashboard = Path(tmp).resolve() / 'dashboard'
            dashboard.mkdir()
            (dashboard / 'index.html').write_text('index')
            (dashboard / 'assets').mkdir()
            (dashboard / 'assets/app.js').write_text('js')
            self.assertEqual(smoke.dashboard_assets(dashboard, ['index.html', 'assets/app.js']),
                             [dashboard / 'index.html', dashboard / 'assets/app.js'])
            (Path(tmp) / 'outside').write_text('not an asset')
            (dashboard / 'assets/link.js').symlink_to(Path(tmp) / 'outside')
            for name in ('../outside', 'assets/link.js', '/outside'):
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, 'unsafe or absent'):
                    smoke.dashboard_assets(dashboard, [name])

    def test_toolchain_is_pinned_before_entering_staging(self):
        helper = Path(__file__).with_name('verify_rook_source_package.sh').read_text()
        self.assertIn('export RUSTUP_TOOLCHAIN=', helper)
        self.assertIn('rust-toolchain.toml', helper)
        self.assertLess(helper.index('export RUSTUP_TOOLCHAIN='), helper.index('package_rook_source.py'))

    def test_verify_script_rejects_invalid_arguments_and_target_dirs(self):
        script = Path(__file__).with_name('verify_rook_source_package.sh').resolve()
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            existing_staging = base / 'existing'
            existing_staging.mkdir()
            regular_file = base / 'not-a-dir'
            regular_file.write_text('x')
            symlink_target = base / 'target-link'
            symlink_target.symlink_to(existing_staging)
            fresh_staging = base / 'fresh-staging'

            cases = [
                [],
                [str(fresh_staging), '--unknown-flag'],
                [str(fresh_staging), '--target-dir'],
                [str(fresh_staging), '--target-dir', 'relative/target'],
                [str(fresh_staging), '--target-dir', str(symlink_target)],
                [str(fresh_staging), '--target-dir', str(regular_file)],
                [str(fresh_staging), '--target-dir', '/'],
                [str(fresh_staging), '--target-dir', str(fresh_staging / 'target')],
                [str(existing_staging)],
            ]
            for args in cases:
                with self.subTest(args=args):
                    result = subprocess.run(
                        ['bash', str(script), *args],
                        capture_output=True,
                        text=True,
                    )
                    self.assertNotEqual(result.returncode, 0, result.stdout)

    def test_verify_script_supports_cached_target_dir_and_default_target_dir(self):
        import os
        import stat
        import tarfile

        script = Path(__file__).with_name('verify_rook_source_package.sh').resolve()
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            fake_repo = base / 'repo'
            (fake_repo / 'dev/ci').mkdir(parents=True)
            (fake_repo / 'rust-toolchain.toml').write_text('[toolchain]\nchannel = "1.99"\n')
            (fake_repo / 'dev/ci/package_rook_source.py').write_text(
                'import argparse\n'
                'from pathlib import Path\n'
                'p = argparse.ArgumentParser()\n'
                'p.add_argument("--output", type=Path, required=True)\n'
                'p.add_argument("--fetch-registry", action="store_true")\n'
                'a = p.parse_args()\n'
                'a.output.mkdir()\n'
                '(a.output / "Cargo.toml").write_text(\'[package]\\nname = "dallay-rook"\\nversion = "0.4.0"\\n\')\n'
            )
            (fake_repo / 'dev/ci/smoke_rook_source_package.py').write_text(
                'from pathlib import Path\n'
                'assert (Path.cwd() / "source/Cargo.toml").is_file()\n'
                'assert (Path.cwd() / "extract/dallay-rook-0.4.0/Cargo.toml").is_file()\n'
                'assert (Path.cwd() / "install/bin/rook").is_file()\n'
            )

            # Build a valid fixture .crate archive that the stub cargo package copies into place.
            fixture_crate = base / 'fixture.crate'
            fixture_src = base / 'fixture_src' / 'dallay-rook-0.4.0'
            fixture_src.mkdir(parents=True)
            (fixture_src / 'Cargo.toml').write_text('[package]\nname = "dallay-rook"\nversion = "0.4.0"\n')
            with tarfile.open(fixture_crate, 'w:gz') as archive:
                archive.add(fixture_src, arcname='dallay-rook-0.4.0')

            fake_bin = base / 'bin'
            fake_bin.mkdir()
            git_stub = fake_bin / 'git'
            git_stub.write_text(f'#!/usr/bin/env bash\necho "{fake_repo}"\n')
            git_stub.chmod(git_stub.stat().st_mode | stat.S_IXUSR)

            cargo_stub = fake_bin / 'cargo'
            cargo_stub.write_text(
                '#!/usr/bin/env bash\n'
                'set -euo pipefail\n'
                'cmd=$1; shift\n'
                'if [[ "$cmd" == "package" ]]; then\n'
                '  if [[ -e "$CARGO_TARGET_DIR/package/dallay-rook-0.3.0.crate" ]]; then\n'
                '    echo "stale crate was not cleaned" >&2\n'
                '    exit 1\n'
                '  fi\n'
                '  mkdir -p "$CARGO_TARGET_DIR/package"\n'
                f'  cp "{fixture_crate}" "$CARGO_TARGET_DIR/package/dallay-rook-0.4.0.crate"\n'
                'elif [[ "$cmd" == "install" ]]; then\n'
                '  root=""\n'
                '  while [[ $# -gt 0 ]]; do\n'
                '    if [[ "$1" == "--root" ]]; then root=$2; shift 2; else shift; fi\n'
                '  done\n'
                '  mkdir -p "$root/bin"\n'
                '  printf "#!/bin/sh\\n" > "$root/bin/rook"\n'
                '  chmod +x "$root/bin/rook"\n'
                'fi\n'
            )
            cargo_stub.chmod(cargo_stub.stat().st_mode | stat.S_IXUSR)

            env = dict(os.environ)
            env['PATH'] = f'{fake_bin}:{env.get("PATH", "")}'

            # 1) Cached external target directory: stale .crate removed, deps preserved, staging fresh.
            cached_target = fake_repo / 'target'
            (cached_target / 'package').mkdir(parents=True)
            (cached_target / 'package/dallay-rook-0.3.0.crate').write_text('stale')
            (cached_target / 'release/deps').mkdir(parents=True)
            (cached_target / 'release/deps/libcached.rlib').write_text('cached')

            staging_cached = base / 'staging-cached'
            result = subprocess.run(
                ['bash', str(script), str(staging_cached), '--fetch-registry', '--target-dir', str(cached_target)],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((cached_target / 'package/dallay-rook-0.3.0.crate').exists())
            self.assertTrue((cached_target / 'package/dallay-rook-0.4.0.crate').is_file())
            self.assertTrue((cached_target / 'release/deps/libcached.rlib').is_file())
            self.assertFalse((staging_cached / 'target').exists())

            # 2) Backward-compatible invocation without --target-dir defaults to $staging/target.
            staging_default = base / 'staging-default'
            result = subprocess.run(
                ['bash', str(script), str(staging_default)],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((staging_default / 'target/package/dallay-rook-0.4.0.crate').is_file())


if __name__ == '__main__':
    unittest.main()
