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
      '^  ' + id + ':\\n([\\s\\S]*?)(?=^  [a-z0-9-]+:|(?![\\s\\S]))', 'm'))?.[1] || '';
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
  return {resolve, sha, git, tag, root, env};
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
  assert.match(job('validate-docker'), /smoke-rook-container\.sh/);
  const smoke = fs.readFileSync(path.join(dir, 'smoke-rook-container.sh'), 'utf8');
  assert.match(smoke, /docker run --rm --network none/);
  assert.match(smoke, /docker run --detach --network none/);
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
  assert.match(job('publish-docker'), /publish-rook-docker-images\.sh/);
  const publish = fs.readFileSync(path.join(dir, 'publish-rook-docker-images.sh'), 'utf8');
  assert.match(publish, /docker load/);
  assert.doesNotMatch(publish, /docker build(?!x imagetools)/);
  assert.match(job('publish-docker'), /registry: \[ghcr, dockerhub\]/);
  assert.doesNotMatch(job('publish-docker'), /docker build|build-push-action/);
});
test('only external container publication enters the protected registry environment', () => {
  const docker = job('publish-docker');
  assert.match(docker, /registry: \[ghcr, dockerhub\]/);
  assert.match(docker, /environment: \$\{\{ format\('release-rook-\{0\}', matrix\.registry\) \}\}/);
  assert.match(docker, /username: \$\{\{ secrets\.DOCKERHUB_USERNAME \}\}/);
  assert.doesNotMatch(docker, /^          DOCKERHUB_USER:/m);
  assert.match(job('publish-muninn-image'), /environment: release-muninn-ghcr/);
  for (const id of ['build-binaries', 'build-docker-arm64', 'validate-docker', 'build-muninn-release']) {
    const body = job(id);
    assert.ok(body, `job ${id} not found in release.yml`);
    assert.doesNotMatch(body, /^    environment:/m, id);
  }
});

test('Docker publication queues all releases per registry without cancelling a waiter', () => {
  const body = job('publish-docker');
  assert.match(body, /concurrency:\n      group: rook-docker-publication-\$\{\{ matrix\.registry \}\}\n      queue: max/);
  assert.doesNotMatch(body, /cancel-in-progress: true/);
});

test('Docker aliases use fresh remote tags rather than the checkout snapshot', (t) => {
  const {root, env, git, sha, tag} = fixture(t);
  const remote = path.join(root, 'remote.git');
  git('init', '--bare', remote);
  git('remote', 'add', 'origin', remote);
  // Add tags on the remote after the checkout without updating its local tags.
  execFileSync('git', ['--git-dir=' + remote, 'fetch', root, 'main'], {env, stdio: 'pipe'});
  for (const newer of ['rook@v0.1.1', 'rook@v0.2.0-rc.1']) {
    execFileSync('git', ['--git-dir=' + remote, 'tag', newer, sha], {env, stdio: 'pipe'});
  }
  git('push', 'origin', 'refs/tags/' + tag);
  assert.equal(git('tag', '--list'), tag);
  const aliases = (version) => spawnSync('bash',
      [path.join(dir, 'rook-docker-aliases.sh'), 'rook@v' + version, version],
      {cwd: root, encoding: 'utf8', env});
  const old = aliases('0.1.0');
  assert.equal(old.status, 0, old.stderr);
  assert.equal(old.stdout, '');
  const latest = aliases('0.1.1');
  assert.equal(latest.status, 0, latest.stderr);
  assert.deepEqual(latest.stdout.trim().split('\n').sort(), ['0.1', 'latest']);
  assert.match(fs.readFileSync(path.join(dir, 'publish-rook-docker-images.sh'), 'utf8'), /rook-docker-aliases\.sh/);
});

test('release summary expands the selected mode in Markdown', () => {
  const command = job('release-summary').match(/^\s*(echo "- Mode:.*)$/m)?.[1];
  assert.equal(command, 'echo "- Mode: ' + String.fromCharCode(92, 96) + '$' + '{MODE}' +
    String.fromCharCode(92, 96) + '"');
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
  const bundles = path.join(root, 'bundles');
  fs.mkdirSync(bundles);
  fs.writeFileSync(path.join(bundles, 'dallay-rook-0.1.0.tgz'), 'altered');
  fs.writeFileSync(path.join(bundles, 'rook.json'), JSON.stringify([{
    name: '@dallay/rook', version: '0.1.0', filename: 'dallay-rook-0.1.0.tgz',
    integrity: 'sha512-original',
  }]));
  const result = spawnSync(process.execPath, [path.join(dir, 'release-npm-package.cjs')], {
    cwd: root, encoding: 'utf8',
    env: {...process.env, PACKAGE_NAME: '@dallay/rook', PACKAGE_VERSION: '0.1.0',
      PACKAGE_BUNDLE_DIRECTORY: 'bundles'},
  });
  assert.equal(result.status, 1, result.stdout);
  assert.match(result.stderr, /tarball checksum does not match/);
});

test('release jobs fetch canonical history and detach only a verified main commit without cache', () => {
  for (const id of ['build-binaries', 'build-docker-arm64', 'validate-npm', 'validate-docker']) {
    const body = job(id);
    assert.match(body, /repository: dallay\/cortex/, id);
    assert.match(body, /ref: refs\/heads\/main/, id);
    assert.doesNotMatch(body, /ref: \$\{\{ needs\./, id);
    assert.match(body, /git merge-base --is-ancestor "\$EXPECTED_SHA" refs\/remotes\/origin\/main/, id);
    assert.match(body, /git checkout --detach "\$EXPECTED_SHA"/, id);
    assert.doesNotMatch(body, /cache: pnpm|actions\/cache/, id);
  }
  assert.match(job('build-binaries'), /package-manager-cache: false/);
});

test('npm packaging accepts a valid Windows CRLF checksum but rejects mismatch', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-crlf-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  const version = '0.1.0';
  const archives = path.join(root, 'archives');
  fs.mkdirSync(archives);
  const platforms = new Map([
    ['rook-darwin-arm64', 'aarch64-apple-darwin'],
    ['rook-darwin-x64', 'x86_64-apple-darwin'],
    ['rook-linux-x64', 'x86_64-unknown-linux-gnu'],
    ['rook-windows-x64', 'x86_64-pc-windows-msvc'],
  ]);
  let windowsChecksum;
  let windowsContents;
  for (const [name, target] of [['rook', ''], ...platforms]) {
    const base = path.join(root, 'apps/rook/npm', name);
    fs.mkdirSync(path.join(base, 'lib'), {recursive: true});
    fs.writeFileSync(path.join(base, 'package.json'), JSON.stringify({
      name: '@dallay/' + name, version,
      optionalDependencies: name === 'rook' ?
        Object.fromEntries([...platforms.keys()].map((p) => ['@dallay/' + p, version])) : undefined,
    }));
    fs.writeFileSync(path.join(base, 'lib/index.js'), 'module.exports = {};\n');
    if (!target) continue;
    const windows = name === 'rook-windows-x64';
    const stem = 'rook-0.1.0-' + target;
    const archive = stem + (windows ? '.zip' : '.tar.gz');
    fs.mkdirSync(path.join(archives, stem));
    fs.writeFileSync(path.join(archives, stem, windows ? 'rook.exe' : 'rook'), 'fixture\n');
    const opts = {cwd: archives, stdio: 'pipe'};
    if (windows) execFileSync('zip', ['-qr', archive, stem], opts);
    else execFileSync('tar', ['-czf', archive, stem], opts);
    const digest = require('node:crypto').createHash('sha256')
        .update(fs.readFileSync(path.join(archives, archive))).digest('hex');
    const record = digest + '  ' + archive + (windows ? '\r\n' : '\n');
    fs.writeFileSync(path.join(archives, archive + '.sha256'), record);
    if (windows) {
      windowsChecksum = path.join(archives, archive + '.sha256');
      windowsContents = record;
    }
  }
  const pack = () => spawnSync('bash', [
    path.join(dir, 'prepare-rook-npm-package.sh'), version, 'archives', 'output',
  ], {cwd: root, encoding: 'utf8',
    env: {...process.env, npm_config_cache: path.join(root, 'cache')}});
  const valid = pack();
  assert.equal(valid.status, 0, valid.stderr);
  assert.equal(fs.readdirSync(path.join(root, 'output')).filter((p) => p.endsWith('.tgz')).length, 5);
  fs.writeFileSync(windowsChecksum, '0'.repeat(64) + windowsContents.slice(64));
  const corrupted = pack();
  assert.equal(corrupted.status, 1, corrupted.stdout);
  assert.match(corrupted.stderr, /Checksum mismatch/);
  fs.writeFileSync(windowsChecksum, windowsContents.replace('.zip', '-other.zip'));
  const otherFile = pack();
  assert.equal(otherFile.status, 1, otherFile.stdout);
  assert.match(otherFile.stderr, /Invalid checksum record/);
});

test('npm publisher rejects a redirected validated tarball before registry access', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-redirected-bundle-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  const bundles = path.join(root, 'bundles');
  fs.mkdirSync(bundles);
  const archive = 'dallay-rook-0.1.0.tgz';
  const external = path.join(root, 'not-a-bundle');
  fs.writeFileSync(external, 'not a validated archive');
  fs.symlinkSync(external, path.join(bundles, archive));
  fs.writeFileSync(path.join(bundles, 'rook.json'), JSON.stringify([{
    name: '@dallay/rook', version: '0.1.0', filename: archive, integrity: 'sha512-original',
  }]));
  const result = spawnSync(process.execPath, [path.join(dir, 'release-npm-package.cjs')], {
    cwd: root, encoding: 'utf8',
    env: {...process.env, PACKAGE_NAME: '@dallay/rook', PACKAGE_VERSION: '0.1.0',
      PACKAGE_BUNDLE_DIRECTORY: 'bundles'},
  });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /bundle is not a regular file/);
});
