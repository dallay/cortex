'use strict';

// Rule tests for .github/scripts/check-huginn-architecture.py.

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const script = path.join(__dirname, 'check-huginn-architecture.py');
const hookPath = path.join(__dirname, '../../lefthook.yml');
const contextPath = path.join(__dirname, '../../.agents/contexts/huginn.md');
const PYTHON_RUNNER = `
import importlib.util
import json
import sys
from pathlib import Path

spec = importlib.util.spec_from_file_location("huginn_architecture", sys.argv[1])
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)
checker.ROOT = Path(sys.argv[2])
print(json.dumps(checker.check(json.load(sys.stdin))))
`;

function fixture(t, options = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'huginn-architecture-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));

  function pkg(name, dependencies, source) {
    const packageRoot = path.join(root, name);
    fs.mkdirSync(path.join(packageRoot, 'src'), {recursive: true});
    fs.writeFileSync(path.join(packageRoot, 'src', 'lib.rs'), source);
    return {
      name,
      manifest_path: path.join(packageRoot, 'Cargo.toml'),
      dependencies,
    };
  }

  const safeSource = [
    '// Examples: std::fs::read, tokio::process::Command, reqwest::Client.',
    'const EXAMPLE: &str = "std::net::TcpStream and rusqlite::Connection";',
    'const RAW_EXAMPLE: &str = r###"std::fs::read and ratatui::Terminal"###;',
    'use std::collections::BTreeMap;',
    'use tokio::sync::Mutex;',
  ].join('\n');
  const packages = [
    pkg('huginn-core', options.coreDependencies ?? [{name: 'serde'}],
        options.coreSource ?? safeSource),
    pkg('huginn-application',
        options.applicationDependencies ?? [{name: 'huginn-core'}],
        options.applicationSource ?? safeSource),
  ];
  return {root, metadata: {packages}};
}

function run(root, metadata) {
  const result = spawnSync(
      'python3',
      ['-c', PYTHON_RUNNER, script, root],
      {encoding: 'utf8', input: JSON.stringify(metadata)},
  );
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

it('passes when allowed dependencies and effect-free imports stay in the inner crates',
    (t) => {
      const {root, metadata} = fixture(t);
      assert.deepEqual(run(root, metadata), []);
    });

it('rejects an adapter dependency and points to the Huginn convention', (t) => {
  const {root, metadata} = fixture(t, {
    applicationDependencies: [
      {name: 'huginn-core'},
      {name: 'reqwest', rename: 'transport', optional: true},
    ],
  });
  const errors = run(root, metadata).join('\n');
  assert.match(errors, /huginn-application.*forbidden reqwest/);
  assert.match(errors, /huginn-runtime or huginn-presentation/);
  assert.match(errors, /Convention: \.agents\/contexts\/huginn\.md · rule: huginn-architecture/);
});

it('rejects filesystem, process, and network I/O in core and application sources',
    (t) => {
      for (const layer of ['core', 'application']) {
        for (const source of [
          'use std::fs;\n',
          'use tokio::process::Command;\n',
          'use std::net::TcpStream;\n',
          'use std::{fs, path};\n',
          'use std as standard;\nfn read() { let _ = standard::fs::read("config"); }\n',
          'use tokio::*;\nasync fn connect() { let _ = net::TcpStream::connect("localhost:0").await; }\n',
        ]) {
          const options = {[`${layer}Source`]: source};
          const {root, metadata} = fixture(t, options);
          const errors = run(root, metadata).join('\n');
          assert.match(errors, /concrete filesystem\/process\/network I\/O/);
          assert.match(errors, /Convention: \.agents\/contexts\/huginn\.md · rule: huginn-architecture/);
        }
      }
    });

it('masks character literals without hiding I/O or Rust lifetimes', (t) => {
  for (const source of [
    `fn probe() { let _ = '"'; let _ = std::fs::read("config"); }`,
    `fn probe() { let _ = b'"'; let _ = std::fs::read("config"); }`,
    `fn borrow<'a>(value: &'a str) { let _ = std::fs::read("config"); }`,
  ]) {
    const {root, metadata} = fixture(t, {applicationSource: source});
    const errors = run(root, metadata).join('\n');
    assert.match(errors, /concrete filesystem\/process\/network I\/O/);
  }
});

it('rejects direct imports of adapters from core and application sources', (t) => {
  const {root, metadata} = fixture(t, {
    applicationSource: 'use reqwest::Client;\n',
  });
  const errors = run(root, metadata).join('\n');
  assert.match(errors, /imports adapter reqwest/);
  assert.match(errors, /huginn-runtime or huginn-presentation/);
});

it('runs the architecture guard before commit when its inputs change', () => {
  const hook = fs.readFileSync(hookPath, 'utf8');
  const entry = hook.match(
      /    huginn-architecture:\n([\s\S]*?)(?=\n    [\w-]+:|\npre-push:)/,
  )?.[1];
  assert.ok(entry, 'pre-commit must define the Huginn architecture guard');
  assert.match(entry, /crates\/huginn\/core\/src/);
  assert.match(entry, /crates\/huginn\/application\/src/);
  assert.match(entry, /Cargo\.toml/);
  assert.match(entry, /\.github\/scripts\/check-huginn-architecture\.py/);
  assert.match(entry, /\.github\/scripts\/ci-huginn-architecture\.test\.cjs/);
  assert.match(entry, /\.agents\/contexts\/huginn\.md/);
  assert.match(entry, /run: python3 \.github\/scripts\/check-huginn-architecture\.py/);

  const context = fs.readFileSync(contextPath, 'utf8');
  assert.match(context,
      /Enforced by: `check-huginn-architecture\.py` · `huginn-architecture`/);
});