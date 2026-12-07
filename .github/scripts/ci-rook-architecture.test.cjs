'use strict';

// Rule tests for .github/scripts/check-rook-architecture.py.
//
// Each test hands the rule a captured cargo metadata document, so the boundary
// is proven on its own evidence: the fixture that crosses it must fail with the
// rule's name, and the fixture that respects it must pass.

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const script = path.join(__dirname, 'check-rook-architecture.py');

function pkg(name, dependencies = []) {
  return {
    name,
    manifest_path: `/workspace/crates/${name}/Cargo.toml`,
    dependencies: dependencies.map((dependency) => ({name: dependency})),
  };
}

function run(packages) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-architecture-'));
  const file = path.join(root, 'metadata.json');
  fs.writeFileSync(file, JSON.stringify({packages}));
  return spawnSync('python3', [script, '--metadata', file], {encoding: 'utf8'});
}

const CLEAN = [
  pkg('rook-core', ['shared-kernel', 'serde', 'thiserror']),
  pkg('rook-usecases', ['rook-core', 'reqwest', 'tokio']),
  pkg('shared-kernel'),
  pkg('provider-sqlite', ['rusqlite']),
];

it('passes when every boundary holds', () => {
  const result = run(CLEAN);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Rook architecture boundaries passed/);
});

it('accepts an upstream HTTP client in the use cases', () => {
  const result = run(CLEAN);
  assert.equal(result.status, 0, result.stderr);
});

it('fails when the domain depends on the transport', () => {
  const result = run([
    pkg('rook-core', ['axum']),
    ...CLEAN.slice(1),
  ]);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rook-core: the domain must not depend on axum/);
  assert.match(result.stderr, /rule: rook-architecture/);
});

it('fails when the domain depends on a SQLite crate discovered by suffix',
    () => {
      const result = run([
        pkg('rook-core', ['provider-sqlite']),
        ...CLEAN.slice(1),
      ]);
      assert.equal(result.status, 1);
      assert.match(result.stderr,
          /the domain must not depend on provider-sqlite/);
    });

it('fails when a use case depends on the transport', () => {
  const result = run([
    CLEAN[0],
    pkg('rook-usecases', ['rook-core', 'transport-axum']),
    ...CLEAN.slice(2),
  ]);
  assert.equal(result.status, 1);
  assert.match(result.stderr,
      /rook-usecases: the use cases must not depend on transport-axum/);
});

it('fails when a guarded package leaves the workspace', () => {
  const result = run([pkg('shared-kernel'), pkg('provider-sqlite')]);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rook-core is not in the workspace/);
  assert.match(result.stderr, /rook-usecases is not in the workspace/);
});
