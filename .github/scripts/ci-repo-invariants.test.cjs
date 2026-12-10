'use strict';

// Rule tests for .github/scripts/check-repo-invariants.py.
//
// Every test builds a throwaway repository that satisfies all five rules and
// then breaks exactly one, so the rule is proven on its own evidence: the broken
// fixture must fail with that rule's name, and the untouched one must pass.

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const script = path.join(__dirname, 'check-repo-invariants.py');

const CARGO = `[workspace]
members = ["crates/app"]
resolver = "2"

[workspace.lints.rust]
unsafe_code = "deny"

[workspace.lints.clippy]
correctness = { level = "deny", priority = -2 }
`;

const MEMBER = `[package]
name = "app"
version = "0.0.1"
edition = "2021"

[lints]
workspace = true
`;

const JUSTFILE = `clippy:
    cargo clippy --workspace --all-targets -- -D warnings

ci-clippy:
    @python3 dev/ci/pipeline.py step ci-clippy

build:
    cargo build --workspace

_ci-header phase:
    @echo "phase"
`;

const MAKEFILE = `build:
\tcargo build --workspace

clippy:
\tcargo clippy --workspace --all-targets -- -D warnings

ci-clippy:
\t@$(CI) step ci-clippy
`;

const PIPELINE = `import json
import sys

STEPS = [
    {
        "id": "ci-clippy",
        "commands": [
            {"argv": ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]},
        ],
    },
]

if sys.argv[1:] == ["manifest"]:
    print(json.dumps({"steps": STEPS, "groups": {"ci": ["ci-clippy"]}}))
    raise SystemExit(0)
raise SystemExit(2)
`;

const AGENTSYNC = `[agents.claude]
enabled = true

[agents.claude.targets.instructions]
source = "AGENTS.md"
destination = "CLAUDE.md"
type = "symlink"
`;

const WORKFLOW = `name: ci
on: [push]
jobs:
  clippy:
    runs-on: ubuntu-latest
    steps:
      - name: Run Clippy
        run: cargo clippy --workspace --all-targets -- -D warnings
      - name: Run Windows clippy
        run: cargo clippy --workspace --exclude huginn -- -D warnings
`;

const DEFAULTS = {
  'Cargo.toml': CARGO,
  'crates/app/Cargo.toml': MEMBER,
  '.cargo/config.toml': '[registry]\nglobal-min-publish-age = "14 days"\n',
  'renovate.json': JSON.stringify({minimumReleaseAge: '14 days'}, null, 2),
  justfile: JUSTFILE,
  Makefile: MAKEFILE,
  'dev/ci/pipeline.py': PIPELINE,
  '.github/workflows/ci.yml': WORKFLOW,
  '.agents/agentsync.toml': AGENTSYNC,
  '.agents/AGENTS.md': '# Canonical instructions\n',
};

function repo(overrides = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'repo-invariants-'));
  const files = {...DEFAULTS, ...overrides};
  for (const [name, body] of Object.entries(files)) {
    if (body === null) {
      continue;
    }
    const file = path.join(root, name);
    fs.mkdirSync(path.dirname(file), {recursive: true});
    fs.writeFileSync(file, body);
  }
  fs.symlinkSync('.agents/AGENTS.md', path.join(root, 'CLAUDE.md'));
  return root;
}

function run(root) {
  return spawnSync('python3', [script, '--root', root], {encoding: 'utf8'});
}

it('passes on a repository that satisfies every rule', () => {
  const result = run(repo());
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Repository invariants passed \(7 rules\)/);
});

it('fails when the cooldown and the Renovate window differ', () => {
  const result = run(repo({
    '.cargo/config.toml': '[registry]\nglobal-min-publish-age = "7 days"\n',
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: cooldown-alignment/);
  assert.match(result.stderr,
      /global-min-publish-age is "7 days" but renovate\.json/);
});

it('accepts the same cooldown written in different units', () => {
  const result = run(repo({
    '.cargo/config.toml': '[registry]\nglobal-min-publish-age = "2 weeks"\n',
  }));
  assert.equal(result.status, 0, result.stderr);
});

it('fails when the workspace stops denying unsafe code', () => {
  const result = run(repo({
    'Cargo.toml': CARGO.replace('unsafe_code = "deny"', 'unsafe_code = "warn"'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: unsafe-code-deny/);
  assert.match(result.stderr, /Cargo\.toml: \[workspace\.lints\.rust\]/);
});

it('fails when a member does not inherit the workspace lints table', () => {
  const result = run(repo({
    'crates/app/Cargo.toml': MEMBER.replace('[lints]\nworkspace = true\n', ''),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: unsafe-code-deny/);
  assert.match(result.stderr,
      /crates\/app\/Cargo\.toml: the package does not inherit/);
});

it('requires each clippy invocation to pass -D warnings', () => {
  const result = run(repo({
    justfile: JUSTFILE.replace(
        'cargo clippy --workspace --all-targets -- -D warnings',
        'cargo clippy --workspace --all-targets -- -A warnings'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /clippy recipe does not pass -D warnings/);
});

it('does not accept an unrelated -D warnings mention in a just recipe', () => {
  const result = run(repo({
    justfile: JUSTFILE.replace(
        'cargo clippy --workspace --all-targets -- -D warnings',
        'cargo clippy --workspace --all-targets && echo -D warnings'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /clippy recipe does not pass -D warnings/);
});

it('fails when a shared CI step stops denying warnings', () => {
  const result = run(repo({
    'dev/ci/pipeline.py': PIPELINE.replace('"-D", "warnings"',
        '"-A", "warnings"'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: clippy-deny-warnings/);
  assert.match(result.stderr,
      /a shared CI step runs clippy without -D warnings/);
});

it('fails when a Make target stops denying warnings', () => {
  const result = run(repo({
    Makefile: MAKEFILE.replace(
        '\tcargo clippy --workspace --all-targets -- -D warnings',
        '\tcargo clippy --workspace'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: clippy-deny-warnings/);
  assert.match(result.stderr,
      /the clippy target runs clippy without -D warnings/);
});

it('fails when a canonical clippy recipe disappears', () => {
  const result = run(repo({
    justfile: JUSTFILE.replace(
        'ci-clippy:\n    @python3 dev/ci/pipeline.py step ci-clippy\n\n', ''),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /the ci-clippy recipe is missing/);
});

it('fails when a public justfile recipe has no Make target', () => {
  const result = run(repo({
    justfile: `${JUSTFILE}\ncoverage:\n    cargo llvm-cov --workspace\n`,
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: task-parity/);
  assert.match(result.stderr,
      /the public justfile recipe coverage has no Make target/);
});

it('fails when a Make target has no public justfile recipe', () => {
  const result = run(repo({
    justfile: JUSTFILE.replace('build:\n    cargo build --workspace\n', ''),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: task-parity/);
  assert.match(result.stderr,
      /the Make target build has no public justfile recipe/);
});

it('fails when a CI step is reimplemented instead of delegated', () => {
  const result = run(repo({
    Makefile: MAKEFILE.replace(
        '\t@$(CI) step ci-clippy',
        '\tcargo clippy --workspace --all-targets -- -D warnings'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: ci-delegation-parity/);
  assert.match(result.stderr, /the ci-clippy target does not delegate/);
});

it('fails when a workflow clippy step drops -D warnings', () => {
  const result = run(repo({
    '.github/workflows/ci.yml': WORKFLOW.replace(
        'run: cargo clippy --workspace --exclude huginn -- -D warnings',
        'run: cargo clippy --workspace --exclude huginn'),
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: clippy-deny-warnings/);
  assert.match(result.stderr,
      /ci\.yml:\d+: the clippy step runs without -D warnings/);
});

it('reads a clippy command split over continuation lines as one', () => {
  const result = run(repo({
    '.github/workflows/ci.yml': `jobs:
  clippy:
    steps:
      - run: |
          cargo clippy --workspace --all-targets \\
            -- -D warnings
`,
  }));
  assert.equal(result.status, 0, result.stderr);
});

it('fails on a split clippy command that never reaches -D warnings', () => {
  const result = run(repo({
    '.github/workflows/ci.yml': `jobs:
  clippy:
    steps:
      - run: |
          cargo clippy --workspace \\
            --all-targets
`,
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /the clippy step runs without -D warnings/);
});

it('ignores clippy mentions in workflow metadata', () => {
  const result = run(repo({
    '.github/workflows/ci.yml': `name: cargo clippy --workspace without -D warnings\njobs:\n  build:\n    name: cargo clippy --workspace without -D warnings\n    steps:\n      - name: cargo clippy without warnings flag\n        run: echo ok\n`,
  }));
  assert.equal(result.status, 0, result.stderr);
});

it('checks clippy commands in YAML block scalars without scanning metadata',
    () => {
      const result = run(repo({
        '.github/workflows/ci.yml': `name: cargo clippy --workspace without -D warnings\njobs:\n  build:\n    steps:\n      - name: cargo clippy --workspace without -D warnings\n        run: >-\n          cargo clippy --workspace\n`,
      }));
      assert.equal(result.status, 1);
      assert.match(result.stderr, /the clippy step runs without -D warnings/);
    });

it('ignores clippy mentions in workflow comments', () => {
  const result = run(repo({
    '.github/workflows/ci.yml': `${WORKFLOW}# run cargo clippy for exploration only\n`,
  }));
  assert.equal(result.status, 0, result.stderr);
});

it('accepts a missing ignored managed destination', () => {
  const root = repo();
  fs.rmSync(path.join(root, 'CLAUDE.md'));
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('fails when a managed destination is a standalone copy', () => {
  const root = repo();
  fs.rmSync(path.join(root, 'CLAUDE.md'));
  fs.writeFileSync(path.join(root, 'CLAUDE.md'), '# A hand-written copy\n');
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: managed-symlinks/);
  assert.match(result.stderr, /standalone copy, not a symlink/);
});

it('fails when a managed link points at another file', () => {
  const root = repo();
  fs.rmSync(path.join(root, 'CLAUDE.md'));
  fs.symlinkSync('../.agents/AGENTS.md', path.join(root, 'OTHER.md'));
  fs.symlinkSync('./OTHER.md', path.join(root, 'CLAUDE.md'));
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /the link resolves to /);
});

it('fails when a Makefile target has no justfile recipe', () => {
  const result = run(repo({
    Makefile: `${MAKEFILE}coverage:\n\tcargo llvm-cov\n`,
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /rule: makefile-targets/);
  assert.match(result.stderr, /the coverage target has no justfile recipe/);
});

it('fails when the Makefile shells out to just', () => {
  const result = run(repo({
    Makefile: 'build:\n\tjust build\n',
  }));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /the target runs `just`/);
});

it('checks every explicit Makefile target before a static pattern separator',
    () => {
      const result = run(repo({
        Makefile: `${MAKEFILE}.PHONY: build coverage\nbuild coverage: %.out: %.src\n\tcargo build --workspace\n`,
      }));
      assert.equal(result.status, 1);
      assert.match(result.stderr, /the coverage target has no justfile recipe/);
    });

it('finds just commands after echo or printf shell segments', () => {
  for (const command of [
    `@echo preparing; just build`,
    `@printf '%s\\n' ready && just build`,
  ]) {
    const result = run(repo({Makefile: `build:\n\t${command}\n`}));
    assert.equal(result.status, 1, command);
    assert.match(result.stderr, /the target runs `just`/);
  }
});

it('keeps help text that mentions just out of the violation', () => {
  const result = run(repo({
    Makefile: MAKEFILE.replace(
        '\tcargo build --workspace\n',
        "\t@printf '%s\\n' 'just is the recommended interface; just build'\n\tcargo build --workspace\n",
    ),
  }));
  assert.equal(result.status, 0, result.stderr);
});
