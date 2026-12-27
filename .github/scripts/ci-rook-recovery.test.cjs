'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {spawnSync} = require('node:child_process');
const {test} = require('node:test');
const workflow = fs.readFileSync(path.join(__dirname, '../workflows/release.yml'), 'utf8');
const job = (id) => workflow.match(new RegExp(`^  ${id}:\\n([\\s\\S]*?)(?=^  [a-z0-9-]+:|(?![\\s\\S]))`, 'm'))?.[1] || '';

test('one-off artifact recovery requires original provenance and keeps publication gates', () => {
  assert.match(workflow, /recover_rook_030:/);
  assert.match(job('release-please'), /resolve-rook-030-recovery\.sh/);
  const resolver = fs.readFileSync(path.join(__dirname, 'resolve-rook-030-recovery.sh'), 'utf8');
  assert.match(resolver, /rook@v0\.3\.0/);
  assert.match(resolver, /0e8331f24e96f3b4e11892790020f2792f4a3186/);
  assert.match(job('recover-rook-artifacts'), /actions: read/);
  assert.doesNotMatch(job('recover-rook-artifacts'), /id-token: write|packages: write|secrets\./);
  for (const [id, validation] of [['publish-npm-platform', 'validate-npm'], ['publish-docker', 'validate-docker']]) {
    const condition = job(id).split('\n').find((line) => line.startsWith('    if:'));
    assert.match(condition, /!cancelled\(\)/);
    assert.match(condition, /needs\.publication-config\.result == 'success'/);
    assert.match(condition, /needs\.recover-rook-artifacts\.result == 'success'/);
    assert.match(condition, new RegExp(`needs\\.${validation}\\.result == 'success'`));
    assert.match(condition, /publish_requested == 'true'/);
  }
  assert.match(job('publish-docker'), /environment: \$\{\{ format\('release-rook-\{0\}', matrix\.registry\) \}\}/);
  assert.match(job('publish-npm-base'), /needs\.publish-npm-platform\.result == 'success'/);
});

test('original run and archive verification reject substitutions, expiry and traversal', () => {
  const result = spawnSync('python3', [path.join(__dirname, 'test_recover_rook_030.py')], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
});

test('recovery context accepts only exact tag on canonical main and preserves dry-run', (t) => {
  const os = require('node:os');
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-030-context-'));
  t.after(() => fs.rmSync(directory, {recursive: true, force: true}));
  const scripts = path.join(directory, '.github/scripts');
  fs.mkdirSync(scripts, {recursive: true});
  const sha = '0e8331f24e96f3b4e11892790020f2792f4a3186';
  fs.writeFileSync(path.join(scripts, 'resolve-published-release.sh'),
      '#!/bin/sh\nprintf \'%s\\n\' "$FIXTURE_RELEASE"\n');
  const script = path.join(__dirname, 'resolve-rook-030-recovery.sh');
  const output = path.join(directory, 'output');
  const run = (overrides = {}) => {
    fs.writeFileSync(output, '');
    const result = spawnSync('bash', [script], {cwd: directory, encoding: 'utf8', env: {
      ...process.env, GITHUB_REPOSITORY: 'dallay/cortex', GITHUB_REF: 'refs/heads/main',
      EVENT_NAME: 'workflow_dispatch', RECOVER_ROOK_030: 'true', INPUT_RELEASE_TAG: 'rook@v0.3.0',
      DRY_RUN: 'true', GITHUB_OUTPUT: output, FIXTURE_RELEASE: JSON.stringify({sha}), ...overrides,
    }});
    return {...result, outputs: fs.readFileSync(output, 'utf8')};
  };
  for (const overrides of [{GITHUB_REPOSITORY: 'fork/cortex'}, {GITHUB_REF: 'refs/heads/feature'},
    {EVENT_NAME: 'release'}, {INPUT_RELEASE_TAG: 'rook@v0.3.1'}, {DRY_RUN: 'invalid'}, {FIXTURE_RELEASE: '{"sha":"wrong"}'}]) {
    assert.notEqual(run(overrides).status, 0);
  }
  const preview = run();
  assert.equal(preview.status, 0, preview.stderr);
  assert.match(preview.outputs, /publish_requested=false/);
  assert.match(preview.outputs, /release_pipeline_requested=false/);
  assert.match(preview.outputs, /recover_rook_030=true/);
  const publish = run({DRY_RUN: 'false'});
  assert.equal(publish.status, 0, publish.stderr);
  assert.match(publish.outputs, /publish_requested=true/);
  assert.match(publish.outputs, /release_pipeline_requested=false/);
});

test('one-off crate publication uses the existing protected environment and ephemeral OIDC', () => {
  const body = job('publish-rook-030-crate');
  assert.match(body, /needs: \[ release-please, recover-rook-artifacts, publication-config \]/);
  assert.match(body, /recover_rook_030 == 'true' && needs.release-please.outputs.publish_requested == 'true'/);
  assert.match(body, /environment: release-rook-crates/);
  assert.match(body, /id-token: write/);
  assert.match(body, /rust-lang\/crates-io-auth-action@3268eb413133e2960fa4ae0e963ca76380c54cd9/);
  assert.match(body, /CARGO_REGISTRY_TOKEN: \$\{\{ steps.crates-auth.outputs.token \}\}/);
  assert.doesNotMatch(body, /secrets\.|packages: write|contents: write/);
  assert.match(job('recover-rook-artifacts'), /publish-rook-030-crate\.py --verify-only/);
  const result = spawnSync('python3', [path.join(__dirname, 'test_publish_rook_030_crate.py')], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
});
