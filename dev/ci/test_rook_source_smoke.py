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


if __name__ == '__main__':
    unittest.main()
