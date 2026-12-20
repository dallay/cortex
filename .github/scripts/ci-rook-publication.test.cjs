'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {execFileSync, spawnSync} = require('node:child_process');
const {test} = require('node:test');

const dir = __dirname;
const workflow = fs.readFileSync(path.join(dir, '../workflows/release.yml'), 'utf8');
const resolver = path.join(dir, 'resolve-published-release.sh');

function job(id) {
  return workflow.match(new RegExp(
      '^  ' + id + ':\\n([\\s\\S]*?)(?=^  [a-z-]+:|(?![\\s\\S]))', 'm'))?.[1] || '';
}

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-release-test-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  const env = {...process.env, GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null', GIT_AUTHOR_NAME: 'Release Test',
    GIT_AUTHOR_EMAIL: 'test@example.invalid', GIT_COMMITTER_NAME: 'Release Test',
    GIT_COMMITTER_EMAIL: 'test@example.invalid', GIT_CONFIG_COUNT: '0',
  };
  const git = (...args) => execFileSync(
      'git', args, {cwd: root, env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe']}).trim();
  git('init', '-b', 'main');
  fs.mkdirSync(path.join(root, 'apps/rook'), {recursive: true});
  fs.writeFileSync(path.join(root, 'apps/rook/Cargo.toml'),
      '[package]\nname = "rook"\nversion = "0.1.0"\n');
  git('add', 'apps');
  git('commit', '-m', 'fixture');
  const sha = git('rev-parse', 'HEAD');
  const tag = 'rook@v0.1.0';
  git('tag', tag, sha);
  git('update-ref', 'refs/remotes/origin/main', sha);
  fs.writeFileSync(path.join(root, 'gh'), '#!/bin/sh\nprintf "%s\\n" "$FIXTURE_RELEASE"\n', {mode: 0o755});
  const payload = {
    tag_name: tag, draft: false, prerelease: false,
    published_at: '2026-12-20T11:06:35Z', target_commitish: sha,
  };
  const resolve = (requested = tag, overrides = {}) => spawnSync(
      'bash', [resolver, requested], {
        cwd: root, encoding: 'utf8',
        env: {...env, PATH: root + path.delimiter + env.PATH,
          FIXTURE_RELEASE: JSON.stringify({...payload, ...overrides})},
      });
  return {resolve, sha, git, tag};
}

test('published tag resolves to the exact source SHA without mutating git', (t) => {
  const {resolve, sha, git} = fixture(t);
  const out = resolve();
  assert.equal(out.status, 0, out.stderr);
  assert.deepEqual(JSON.parse(out.stdout), {product: 'rook', version: '0.1.0',
    tag: 'rook@v0.1.0', sha});
  assert.equal(git('rev-parse', 'HEAD'), sha);
  assert.equal(git('status', '--porcelain', '--untracked-files=no'), '');
});
test('resolver rejects malformed tags, drafts and mismatched recorded targets', (t) => {
  const {resolve} = fixture(t);
  assert.match(resolve('rook@v0.1.0\nbad=true').stderr, /Unsupported release tag/);
  assert.match(resolve(undefined, {draft: true}).stderr, /published stable release/);
  assert.match(resolve(undefined, {prerelease: true}).stderr, /published stable release/);
  assert.match(resolve(undefined, {target_commitish: '1'.repeat(40)}).stderr, /recorded target/);
});
test('resolver will not build a release tag outside canonical main', (t) => {
  const {resolve, git, tag} = fixture(t);
  git('commit', '--allow-empty', '-m', 'side commit');
  const offMain = git('rev-parse', 'HEAD');
  git('tag', '-f', tag, offMain);
  assert.match(resolve(tag, {target_commitish: offMain}).stderr, /not reachable from main/);
});
test('resolver does not take the version from a tag alone', (t) => {
  const {resolve, git} = fixture(t);
  const sha = git('rev-parse', 'HEAD');
  git('tag', 'rook@v0.2.0', sha);
  assert.match(resolve('rook@v0.2.0', {tag_name: 'rook@v0.2.0'}).stderr, /manifest version/);
});
test('existing tag preview builds artifacts, but every external write needs live mode', () => {
  assert.match(job('release-please'), /resolve-published-release\.sh/);
  assert.match(job('build-binaries'), /release_pipeline_requested/);
  assert.match(job('validate-docker'), /docker run --rm --network none/);
  assert.match(job('validate-npm'), /npm pack/);
  for (const id of ['upload-assets', 'publish-npm-platform', 'publish-npm-base',
    'publish-docker', 'publish-muninn-image']) {
    assert.match(job(id).split('\n').find((l) => l.startsWith('    if:')) || '',
        /publish_requested == 'true'/, id);
  }
  assert.doesNotMatch(job('validate-docker'), /push: true|secrets\.|packages: write/);
  assert.doesNotMatch(job('validate-npm'), /npm publish|secrets\.|id-token: write/);
});

test('publish consumes the exact Docker image validated earlier and separates registries', () => {
  assert.match(job('validate-docker'), /docker save/);
  assert.match(job('publish-docker'), /docker load/);
  assert.match(job('publish-docker'), /registry: \[ghcr, dockerhub\]/);
  assert.doesNotMatch(job('publish-docker'), /docker build|build-push-action/);
});
test('npm verifies every package before publication and checks existing integrity', () => {
  assert.match(job('validate-npm'), /prepare-rook-npm-package\.sh/);
  assert.match(job('publish-npm-platform'), /PACKAGE_BUNDLE_DIRECTORY: bundles/);
  assert.match(job('publish-npm-base'), /PACKAGE_BUNDLE_DIRECTORY: bundles/);
  const publisher = fs.readFileSync(path.join(dir, 'release-npm-package.cjs'), 'utf8');
  assert.match(publisher, /dist\.integrity/);
  assert.match(publisher, /conflicting integrity/);
});
test('tampered validated npm bundle fails before a registry call', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-bundle-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  fs.writeFileSync(path.join(root, 'test.tgz'), 'altered');
  fs.writeFileSync(path.join(root, 'rook.json'), JSON.stringify([{
    name: '@dallay/rook', version: '0.1.0', filename: 'test.tgz',
    integrity: 'sha512-original',
  }]));
  const result = spawnSync(process.execPath, [path.join(dir, 'release-npm-package.cjs')], {
    encoding: 'utf8',
    env: {...process.env, PACKAGE_NAME: '@dallay/rook', PACKAGE_VERSION: '0.1.0',
      PACKAGE_BUNDLE_DIRECTORY: root},
  });
  assert.equal(result.status, 1, result.stdout);
  assert.match(result.stderr, /tarball checksum does not match/);
});
