import unittest

import package_rook_source as package


class SourceProjectionTests(unittest.TestCase):
    def test_internal_paths_are_projected_to_modules(self):
        source = 'use rook_core::{Model, Port};\nfn f() { let _ = crate::local(); rook_core::f(); }\n'
        self.assertEqual(package.project_source(source, 'provider', {'rook_core'}),
                         'use crate::rook_core::{Model, Port};\nfn f() { let _ = crate::provider::local(); crate::rook_core::f(); }\n')

    def test_comments_literals_and_method_names_are_unchanged(self):
        source = '// rook_core::x\n/* nested /* rook_core::x */ crate::x */\nlet a = r#"rook_core::x"#; let b = "crate::x"; let c = \'x\'; other::rook_core::f();\n'
        self.assertEqual(package.project_source(source, 'provider', {'rook_core'}), source)

    def test_binary_uses_the_library_and_bare_import_is_preserved(self):
        source = 'use db_migration; use rook::config; fn f() { db_migration::run(); }'
        self.assertEqual(package.project_source(source, None, {'db_migration'}, binary=True),
                         'use rook::db_migration; use rook::config; fn f() { db_migration::run(); }')

    def test_bare_internal_import_keeps_references_resolving_through_the_import(self):
        source = 'use db_migration; fn f() { db_migration::run(); }'
        self.assertEqual(package.project_source(source, 'adapter', {'db_migration'}),
                         'use crate::db_migration; fn f() { db_migration::run(); }')

    def test_raw_strings_comments_and_lifetime_are_preserved(self):
        source = 'fn f<\'a>(v: &\'a str) { let _ = br##"crate::x"##; /* crate::x */ core_module::f(v); }'
        self.assertEqual(package.project_source(source, 'provider', {'core_module'}),
                         'fn f<\'a>(v: &\'a str) { let _ = br##"crate::x"##; /* crate::x */ crate::core_module::f(v); }')


class ManifestProjectionTests(unittest.TestCase):
    REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index'

    def dependency(self, name, **overrides):
        return {'name': name, 'source': self.REGISTRY, 'features': [],
                'uses_default_features': True, 'kind': None, 'target': None,
                'path': None, 'optional': False, 'rename': None, 'registry': None} | overrides

    def test_exact_locked_version_is_resolved_for_each_parent(self):
        lock = [{'name': 'core', 'version': '1.0.0', 'dependencies': ['serde 1.0.2']},
                {'name': 'serde', 'version': '1.0.1', 'source': self.REGISTRY},
                {'name': 'serde', 'version': '1.0.2', 'source': self.REGISTRY}]
        self.assertEqual(package.locked_external_version(lock, lock[0], self.dependency('serde')), '1.0.2')

    def test_merge_uses_union_of_features_without_enabling_defaults(self):
        deps = {}
        package.merge_dependency(deps, self.dependency('serde', features=['derive'], uses_default_features=False), '1.0.2')
        package.merge_dependency(deps, self.dependency('serde', features=['alloc'], uses_default_features=False), '1.0.2')
        self.assertEqual(deps[(None, 'serde')], {'version': '=1.0.2', 'default-features': False, 'features': ['alloc', 'derive']})

    def test_manifest_omits_semver_build_metadata_but_lock_keeps_it(self):
        deps = {}
        package.merge_dependency(deps, self.dependency('toml'), '1.2.1+spec-1.1.0')
        self.assertEqual(deps[(None, 'toml')]['version'], '=1.2.1')

    def test_incompatible_versions_are_rejected(self):
        deps = {}
        package.merge_dependency(deps, self.dependency('serde'), '1.0.2')
        with self.assertRaisesRegex(ValueError, 'conflicting'):
            package.merge_dependency(deps, self.dependency('serde'), '1.0.3')

    def test_git_dependencies_are_rejected_even_with_version(self):
        with self.assertRaisesRegex(ValueError, 'registry'):
            package.merge_dependency({}, self.dependency('serde', source='git+https://example.invalid/repo'), '1.0.2')

    def test_manifest_target_and_executable_names(self):
        import tomllib
        deps = {}
        package.merge_dependency(deps, self.dependency('serde', target='cfg(unix)'), '1.0.2')
        manifest = tomllib.loads(package.render_manifest({'version': '0.1.1', 'edition': '2021', 'rust_version': '1.99', 'description': 'Rook', 'repository': 'https://github.com/dallay/cortex'}, deps))
        self.assertEqual(manifest['package']['name'], 'dallay-rook')
        self.assertEqual(manifest['lib']['name'], 'rook')
        self.assertEqual(manifest['bin'][0]['name'], 'rook')
        self.assertEqual(manifest['target']['cfg(unix)']['dependencies']['serde']['version'], '=1.0.2')


class ClosureTests(unittest.TestCase):
    def test_normal_closure_excludes_dev_only_packages(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            def pkg(name, rel, paths=()):
                return {'name': name, 'manifest_path': str(root / rel / 'Cargo.toml'),
                        'dependencies': [{'path': str(root / dep), 'kind': kind} for dep, kind in paths]}
            packages = [pkg('rook', 'apps/rook', [('crates/core', None), ('crates/test', 'dev')]),
                        pkg('core', 'crates/core'), pkg('test', 'crates/test')]
            self.assertEqual([p['name'] for p in package.production_closure(packages, root)], ['core', 'rook'])

    def test_untracked_symlink_is_not_copied(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        with TemporaryDirectory() as tmp:
            base = Path(tmp)
            (base / 'source').mkdir()
            (base / 'outside').write_text('must not copy')
            (base / 'source/link').symlink_to(base / 'outside')
            with self.assertRaisesRegex(ValueError, 'symlink'):
                package.copy_checked_file(base / 'source/link', base / 'out', base / 'source')
            self.assertFalse((base / 'out').exists())

    def test_lock_validation_rejects_new_external_dependency(self):
        old = [{'name': 'serde', 'version': '1.0.2', 'source': ManifestProjectionTests.REGISTRY, 'checksum': 'fixture'}]
        new = [dict(old[0], version='1.0.3')]
        with self.assertRaisesRegex(ValueError, 'not in workspace lock'):
            package.validate_projected_lock(old, new)


if __name__ == '__main__':
    unittest.main()
