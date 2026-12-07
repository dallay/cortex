'use strict';

// Rule tests for .github/scripts/check-workspace-deps.py.
//
// Every test builds a throwaway workspace so the rule is proven on its own
// evidence: a member that repeats a version the workspace already declares must
// fail, and a member that inherits it must pass.

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const script = path.join(__dirname, 'check-workspace-deps.py');

const WORKSPACE = `[workspace]
members = ["crates/app"]
resolver = "2"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
sha2 = "0.10.9"
`;

function workspace(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'workspace-deps-'));
  fs.writeFileSync(path.join(root, 'Cargo.toml'), WORKSPACE);
  fs.mkdirSync(path.join(root, 'crates/app'), {recursive: true});
  for (const [name, body] of Object.entries(files)) {
    fs.writeFileSync(path.join(root, 'crates/app', name), body);
  }
  return root;
}

function baseline(root, allow) {
  const file = path.join(root, 'baseline.json');
  fs.writeFileSync(file, JSON.stringify({allow}));
  return file;
}

function run(root, allow = {}, cwd) {
  return spawnSync(
      'python3',
      [script, '--root', root, '--baseline', baseline(root, allow)],
      {encoding: 'utf8', ...(cwd ? {cwd} : {})},
  );
}

it('passes when a member inherits a workspace dependency', () => {
  const root = workspace({
    'Cargo.toml': '[dependencies]\nserde.workspace = true\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Workspace dependency inheritance passed/);
});

it('fails when a member repeats a version as a bare string', () => {
  const root = workspace({
    'Cargo.toml': '[dependencies]\nsha2 = "0.11"\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /crates\/app\/Cargo\.toml/);
  assert.match(result.stderr, /sha2\.workspace = true/);
  assert.match(result.stderr, /\.agents\/AGENTS\.md/);
});

it('fails when a member repeats a version inside an inline table', () => {
  const root = workspace({
    'Cargo.toml':
        '[dependencies]\nserde = { version = "1", features = ["derive"] }\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /serde repeats a version/);
});

it('fails inside dev-dependencies and target sections', () => {
  const root = workspace({
    'Cargo.toml': [
      '[dev-dependencies]',
      'sha2 = "0.10"',
      '',
      "[target.'cfg(unix)'.dependencies]",
      'serde = "1"',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /\[dev-dependencies\] sha2/);
  assert.match(result.stderr, /\[target\.cfg\(unix\)\.dependencies\] serde/);
});

it('accepts a path dependency even when the workspace declares the name',
    () => {
      const root = workspace({
        'Cargo.toml': '[dependencies]\nserde = { path = "../serde" }\n',
      });
      const result = run(root);
      assert.equal(result.status, 0, result.stderr);
    });

it('compares the package name for a renamed dependency', () => {
  const root = workspace({
    'Cargo.toml': '[dependencies]\nsha = { package = "sha2", version = "0.11" }\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /sha repeats a version/);
});

it('compares the package name for a workspace alias', () => {
  const root = workspace({});
  fs.writeFileSync(
      path.join(root, 'Cargo.toml'),
      '[workspace]\nmembers = ["crates/app"]\nresolver = "2"\n\n' +
      '[workspace.dependencies]\nsha = { package = "sha2", version = "0.10.9" }\n',
  );
  fs.writeFileSync(
      path.join(root, 'crates/app/Cargo.toml'),
      '[dependencies]\nsha2 = "0.11"\n',
  );
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /sha2 repeats a version/);
});

it('resolves member globs against --root, not the working directory', () => {
  const root = workspace({});
  fs.writeFileSync(
      path.join(root, 'Cargo.toml'),
      '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n\n' +
      '[workspace.dependencies]\nsha2 = "0.10.9"\n',
  );
  fs.writeFileSync(
      path.join(root, 'crates/app/Cargo.toml'),
      '[dependencies]\nsha2 = "0.11"\n',
  );
  const result = run(root, {},
      fs.mkdtempSync(path.join(os.tmpdir(), 'elsewhere-')));
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stderr, /crates\/app\/Cargo\.toml/);
});

it('a baseline entry silences only the declaration it names', () => {
  const root = workspace({
    'Cargo.toml': '[dependencies]\nserde = "1"\nsha2 = "0.11"\n',
  });
  const result = run(root, {'crates/app::dependencies': ['serde']});
  assert.equal(result.status, 1);
  assert.doesNotMatch(result.stderr, /serde repeats a version/);
  assert.match(result.stderr, /sha2 repeats a version/);
});

it('fails when a baseline entry no longer violates the rule', () => {
  const root = workspace({
    'Cargo.toml': '[dependencies]\nserde.workspace = true\n',
  });
  const result = run(root, {'crates/app::dependencies': ['serde']});
  assert.equal(result.status, 1);
  assert.match(result.stderr, /no longer violates the rule/);
  assert.match(result.stderr, /baseline only shrinks/);
});

it('the committed baseline matches the repository', () => {
  const result = spawnSync('python3', [script], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
});
