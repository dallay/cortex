'use strict';

const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {execFileSync, spawnSync} = require('node:child_process');
const {test} = require('node:test');

const root = path.resolve(__dirname, '../..');
const workflow = fs.readFileSync(
    path.join(root, '.github/workflows/release.yml'), 'utf8');
const assetScript = path.join(__dirname, 'reconcile-release-assets.py');
const npmScript = path.join(__dirname, 'release-npm-package.cjs');

function fixture(t) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-test-'));
  t.after(() => fs.rmSync(directory, {recursive: true, force: true}));
  return directory;
}

function writeGhMock(directory) {
  const bin = path.join(directory, 'bin');
  fs.mkdirSync(bin);
  const gh = path.join(bin, 'gh');
  fs.writeFileSync(gh, `#!/usr/bin/env node
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const args = process.argv.slice(2);
const state = JSON.parse(fs.readFileSync(process.env.FAKE_RELEASE_STATE, 'utf8'));
const remote = state.remote;
const flag = (name) => args[args.indexOf(name) + 1];
if (args[0] === 'api') {
  process.stdout.write(JSON.stringify({assets: fs.readdirSync(remote)}));
} else if (args[0] === 'release' && args[1] === 'download') {
  const destination = flag('--dir');
  const pattern = flag('--pattern');
  const source = path.join(remote, pattern);
  if (!fs.existsSync(source)) process.exit(1);
  fs.copyFileSync(source, path.join(destination, pattern));
} else if (args[0] === 'release' && args[1] === 'upload') {
  const files = args.slice(3, args.indexOf('--repo'));
  const uploaded = [];
  for (const file of files) {
    const name = path.basename(file);
    if (fs.existsSync(path.join(remote, name))) {
      console.error('asset already exists: ' + name);
      process.exit(1);
    }
    fs.copyFileSync(file, path.join(remote, name));
    uploaded.push(name);
  }
  fs.appendFileSync(process.env.FAKE_RELEASE_UPLOAD_LOG,
      JSON.stringify(uploaded) + '\\n');
} else {
  console.error('unexpected gh invocation: ' + args.join(' '));
  process.exit(2);
}
`);
  fs.chmodSync(gh, 0o755);
  return bin;
}

function createTar(directory, target, mtime) {
  const base = `rook-1.2.3-${target}`;
  const content = path.join(directory, base);
  fs.mkdirSync(content, {recursive: true});
  fs.writeFileSync(path.join(content, 'rook'), 'release binary');
  fs.writeFileSync(path.join(content, 'README.md'), 'release readme');
  fs.utimesSync(path.join(content, 'rook'), mtime, mtime);
  fs.utimesSync(path.join(content, 'README.md'), mtime, mtime);
  fs.utimesSync(content, mtime, mtime);
  const archive = `${base}.tar.gz`;
  const archivePath = path.join(directory, archive);
  execFileSync('tar', ['-czf', archivePath, '-C', directory, base]);
  const digest = crypto.createHash('sha256')
      .update(fs.readFileSync(archivePath)).digest('hex');
  fs.writeFileSync(`${archivePath}.sha256`, `${digest}  ${archive}\n`);
  return {archive, archivePath, checksumPath: `${archivePath}.sha256`};
}

function createZip(directory, target, mtime) {
  const base = `rook-1.2.3-${target}`;
  const content = path.join(directory, base);
  fs.mkdirSync(content, {recursive: true});
  fs.writeFileSync(path.join(content, 'rook.exe'), 'release binary');
  fs.writeFileSync(path.join(content, 'README.md'), 'release readme');
  fs.utimesSync(path.join(content, 'rook.exe'), mtime, mtime);
  fs.utimesSync(path.join(content, 'README.md'), mtime, mtime);
  const archive = `${base}.zip`;
  const archivePath = path.join(directory, archive);
  execFileSync('python3', ['-c', [
    'import json, os, sys, zipfile',
    'options = json.loads(sys.argv[1])',
    'directory, base, output = options["directory"], options["base"], options["output"]',
    'with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:',
    '  for name in ("rook.exe", "README.md"):',
    '    archive.write(os.path.join(directory, base, name), base + "/" + name)',
  ].join('\n'), JSON.stringify({directory, base, output: archivePath})]);
  const digest = crypto.createHash('sha256')
      .update(fs.readFileSync(archivePath)).digest('hex');
  fs.writeFileSync(`${archivePath}.sha256`, `${digest}  ${archive}\n`);
  return {archive, archivePath, checksumPath: `${archivePath}.sha256`};
}

function makeAssetFixture(t) {
  const directory = fixture(t);
  const workspace = path.join(directory, 'workspace');
  const artifacts = path.join(workspace, 'artifacts');
  const remote = path.join(directory, 'remote');
  const downloads = path.join(directory, 'downloads');
  fs.mkdirSync(workspace);
  fs.mkdirSync(artifacts);
  fs.mkdirSync(remote);
  fs.mkdirSync(downloads);
  const bin = writeGhMock(directory);
  const statePath = path.join(directory, 'state.json');
  fs.writeFileSync(statePath, JSON.stringify({remote}));
  const uploadLog = path.join(directory, 'uploads.jsonl');
  const run = ({artifactDirectory = artifacts, repository = 'dallay/cortex'} = {}) =>
    spawnSync('python3', [assetScript], {
      cwd: workspace,
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        FAKE_RELEASE_STATE: statePath,
        FAKE_RELEASE_UPLOAD_LOG: uploadLog,
        GITHUB_REPOSITORY: repository,
        RELEASE_TAG: 'rook@v1.2.3',
        ARTIFACT_DIRECTORY: artifactDirectory,
      },
    });
  const uploaded = () => fs.existsSync(uploadLog) ?
    fs.readFileSync(uploadLog, 'utf8').trim().split('\n')
        .filter(Boolean).flatMap((line) => JSON.parse(line)) : [];
  return {artifacts, directory, downloads, remote, run, uploaded};
}

function writeNpmMock(directory) {
  const bin = path.join(directory, 'bin');
  fs.mkdirSync(bin);
  const npm = path.join(bin, 'npm');
  fs.writeFileSync(npm, `#!/usr/bin/env node
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const args = process.argv.slice(2);
if (args[0] === 'pack') {
  const destination = args[args.indexOf('--pack-destination') + 1];
  const packageDir = args[args.length - 1];
  fs.appendFileSync(process.env.FAKE_NPM_PACK_DIRECTORY_LOG, packageDir + '\\n');
  const pkg = JSON.parse(fs.readFileSync(path.join(packageDir, 'package.json')));
  const filename = pkg.name.replace('@', '').replace('/', '-') + '-' + pkg.version + '.tgz';
  fs.writeFileSync(path.join(destination, filename), 'package tarball');
  process.stdout.write(JSON.stringify([{
    name: pkg.name,
    version: pkg.version,
    filename,
    integrity: process.env.FAKE_NPM_PACK_INTEGRITY,
  }]));
} else if (args[0] === 'view') {
  const state = process.env.FAKE_NPM_REGISTRY_STATE;
  if (state === 'missing') {
    console.error('npm error code E404');
    process.exit(1);
  }
  if (state === 'unavailable') {
    console.error('npm error code ECONNRESET');
    process.exit(1);
  }
  const integrity = state === 'conflict' ? 'sha512-conflicting' :
    process.env.FAKE_NPM_PACK_INTEGRITY;
  process.stdout.write(JSON.stringify(integrity));
} else if (args[0] === 'publish') {
  fs.appendFileSync(process.env.FAKE_NPM_PUBLISH_LOG,
      JSON.stringify(args) + '\\n');
} else {
  console.error('unexpected npm invocation: ' + args.join(' '));
  process.exit(2);
}
`);
  fs.chmodSync(npm, 0o755);
  return bin;
}

function makeNpmFixture(t, registryState) {
  const directory = fixture(t);
  const packageDirectory = path.join(directory, 'package');
  const injectedDirectory = path.join(directory, 'injected-package');
  fs.mkdirSync(packageDirectory);
  fs.mkdirSync(injectedDirectory);
  const packageJson = JSON.stringify({
    name: '@dallay/rook-linux-x64',
    version: '1.2.3',
  });
  fs.writeFileSync(path.join(packageDirectory, 'package.json'), packageJson);
  fs.writeFileSync(path.join(injectedDirectory, 'package.json'), packageJson);
  const bin = writeNpmMock(directory);
  const publishLog = path.join(directory, 'published.jsonl');
  const packDirectoryLog = path.join(directory, 'pack-directory.txt');
  const run = (pkg = '@dallay/rook-linux-x64', version = '1.2.3',
      packageDirectoryOverride = packageDirectory) =>
    spawnSync(process.execPath, [npmScript], {
      cwd: packageDirectory,
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        FAKE_NPM_REGISTRY_STATE: registryState,
        FAKE_NPM_PACK_INTEGRITY: 'sha512-matching-integrity',
        FAKE_NPM_PACK_DIRECTORY_LOG: packDirectoryLog,
        FAKE_NPM_PUBLISH_LOG: publishLog,
        PACKAGE_DIRECTORY: packageDirectoryOverride,
        PACKAGE_NAME: pkg,
        PACKAGE_VERSION: version,
      },
    });
  const published = () => fs.existsSync(publishLog) ?
    fs.readFileSync(publishLog, 'utf8').trim().split('\n')
        .filter(Boolean).map((line) => JSON.parse(line)) : [];
  const packedDirectories = () => fs.existsSync(packDirectoryLog) ?
    fs.readFileSync(packDirectoryLog, 'utf8').trim().split('\n') : [];
  return {packageDirectory, packedDirectories, run, published};
}

test('release runs for a recovery tag share concurrency without dry runs replacing them', () => {
  assert.match(workflow,
      /group: release-\$\{\{[^\n]*inputs\.release_tag[^\n]*inputs\.dry_run/s);
  assert.match(workflow,
      /python3 workflow-source\/\.github\/scripts\/reconcile-release-assets\.py/);
  assert.doesNotMatch(workflow, /softprops\/action-gh-release/);
  assert.equal((workflow.match(/node \.github\/scripts\/release-npm-package\.cjs/g) || [])
      .length, 2);
  assert.equal((workflow.match(/ref: \$\{\{ github\.workflow_sha \}\}/g) || [])
      .length, 8);
  assert.doesNotMatch(workflow, /ARTIFACT_DIRECTORY|\bPACKAGE_DIRECTORY/);
  const assetJob = workflow.split('\n  upload-assets:')[1].split('\n  validate-npm:')[0];
  assert.match(workflow, /^permissions:\n  contents: read\n/m);
  assert.match(assetJob,
      /permissions:\n      contents: write\n      id-token: write\n      attestations: write/);
  assert.match(assetJob, /GH_TOKEN: \$\{\{ github\.token \}\}/);
  assert.match(assetJob, /test "\$\(gh api[^\n]*\)" = "\$RELEASE_SHA"/);
  assert.doesNotMatch(assetJob, /APP_PRIVATE_KEY/);
  const reconcilePos = assetJob.indexOf('reconcile-release-assets.py');
  const attestPos = assetJob.indexOf('uses: actions/attest-build-provenance@');
  assert.ok(reconcilePos !== -1 && attestPos > reconcilePos,
      'attest-build-provenance must run after reconcile-release-assets.py');
  assert.match(assetJob, /uses: actions\/attest-build-provenance@[0-9a-f]{40} # v4/);
  assert.match(assetJob, /artifacts\/rook-\*\.tar\.gz/);
  assert.match(assetJob, /artifacts\/rook-\*\.zip/);
});

test('Cargo source verification selects the exact release and does not publish', () => {
  const job = workflow.split('\n  validate-cargo-source:')[1].split('\n  publication-config:')[0];
  assert.match(job, /EXPECTED_SHA: \$\{\{ needs\.release-please\.outputs\.rook_release_sha \}\}/);
  assert.match(job, /git merge-base --is-ancestor/);
  assert.match(job, /git checkout --detach "\$EXPECTED_SHA"/);
  assert.match(job, /pnpm install --filter @dallay\/rook-dashboard --frozen-lockfile/);
  assert.match(job, /verify_rook_source_package\.sh/);
  assert.match(job, /if-no-files-found: error/);
  assert.doesNotMatch(job, /cargo publish|CARGO_REGISTRY_TOKEN|id-token: write/);
  assert.match(workflow, /CARGO_SOURCE_RESULT: \$\{\{ needs\.validate-cargo-source\.result \}\}/);
});

test('a release with no existing assets uploads every archive and checksum', (t) => {
  const data = makeAssetFixture(t);
  const release = createTar(data.artifacts, 'x86_64-unknown-linux-gnu', 1_600_000_000);
  const windowsRelease = createZip(
      data.artifacts, 'x86_64-pc-windows-msvc', 1_600_000_000);

  const result = data.run();

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.uploaded().sort(),
      [
        release.archive, `${release.archive}.sha256`,
        windowsRelease.archive, `${windowsRelease.archive}.sha256`,
      ].sort());
  assert.ok(fs.existsSync(path.join(data.remote, release.archive)));
});

test('release reconciliation ignores an artifact directory outside the workspace', (t) => {
  const data = makeAssetFixture(t);
  const expected = createTar(data.artifacts, 'x86_64-unknown-linux-gnu', 1_600_000_000);
  const injectedDirectory = path.join(data.directory, 'injected-artifacts');
  fs.mkdirSync(injectedDirectory);
  const injected = createTar(injectedDirectory, 'aarch64-apple-darwin', 1_600_000_000);

  const result = data.run({artifactDirectory: injectedDirectory});

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.uploaded().sort(),
      [expected.archive, `${expected.archive}.sha256`].sort());
  assert.ok(!fs.existsSync(path.join(data.remote, injected.archive)));
});

test('release reconciliation rejects repository names beyond GitHub limits', (t) => {
  const data = makeAssetFixture(t);
  const result = data.run({repository: `dallay/${'a'.repeat(101)}`});

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /GITHUB_REPOSITORY is invalid/);
  assert.deepEqual(data.uploaded(), []);
});

test('release reconciliation rejects path segments in repository metadata', (t) => {
  const data = makeAssetFixture(t);

  for (const repository of ['../repo', 'owner/..']) {
    const result = data.run({repository});

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /GITHUB_REPOSITORY is invalid/);
  }
  assert.deepEqual(data.uploaded(), []);
});

test('a retry reuses verified assets and uploads only the missing target', (t) => {
  const data = makeAssetFixture(t);
  const existing = createTar(data.artifacts, 'x86_64-unknown-linux-gnu', 1_600_000_000);
  const remoteDirectory = path.join(data.downloads, 'verified');
  fs.mkdirSync(remoteDirectory);
  const rebuilt = createTar(remoteDirectory, 'x86_64-unknown-linux-gnu', 1_700_000_000);
  assert.notDeepEqual(fs.readFileSync(existing.archivePath),
      fs.readFileSync(rebuilt.archivePath));
  fs.copyFileSync(rebuilt.archivePath, path.join(data.remote, rebuilt.archive));
  fs.copyFileSync(rebuilt.checksumPath,
      path.join(data.remote, `${rebuilt.archive}.sha256`));
  const missing = createTar(data.artifacts, 'aarch64-apple-darwin', 1_600_000_000);

  const result = data.run();

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.uploaded().sort(),
      [missing.archive, `${missing.archive}.sha256`].sort());
});

test('a conflicting existing asset fails without uploading other assets', (t) => {
  const data = makeAssetFixture(t);
  const expected = createTar(data.artifacts, 'x86_64-unknown-linux-gnu', 1_600_000_000);
  fs.writeFileSync(path.join(data.remote, expected.archive), 'not the expected archive');
  const digest = crypto.createHash('sha256')
      .update(fs.readFileSync(path.join(data.remote, expected.archive))).digest('hex');
  fs.writeFileSync(path.join(data.remote, `${expected.archive}.sha256`),
      `${digest}  ${expected.archive}\n`);
  const missing = createTar(data.artifacts, 'aarch64-apple-darwin', 1_600_000_000);
  const result = data.run();

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /conflict|match/i);
  assert.deepEqual(data.uploaded(), []);
  assert.ok(!fs.existsSync(path.join(data.remote, missing.archive)));
});

test('a matching Windows ZIP is reused and its missing checksum is repaired', (t) => {
  const data = makeAssetFixture(t);
  const windowsRelease = createZip(
      data.artifacts, 'x86_64-pc-windows-msvc', 1_600_000_000);
  const rebuilt = createZip(
      data.downloads, 'x86_64-pc-windows-msvc', 1_700_000_000);
  assert.notDeepEqual(fs.readFileSync(windowsRelease.archivePath),
      fs.readFileSync(rebuilt.archivePath));
  fs.copyFileSync(rebuilt.archivePath,
      path.join(data.remote, rebuilt.archive));

  const result = data.run();

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.uploaded(), [`${windowsRelease.archive}.sha256`]);
  assert.equal(fs.readFileSync(path.join(data.remote,
      `${windowsRelease.archive}.sha256`), 'utf8'),
  fs.readFileSync(rebuilt.checksumPath, 'utf8'));
});

test('an existing matching npm package version is reused without republishing', (t) => {
  const data = makeNpmFixture(t, 'matching');

  const result = data.run();

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.published(), []);
});

test('a conflicting npm integrity fails without publishing', (t) => {
  const data = makeNpmFixture(t, 'conflict');

  const result = data.run();

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /integrity|conflict/i);
  assert.deepEqual(data.published(), []);
});

test('npm publishing ignores a package directory supplied through the environment', (t) => {
  const data = makeNpmFixture(t, 'matching');
  const injectedDirectory = path.join(path.dirname(data.packageDirectory), 'injected-package');

  const result = data.run(undefined, undefined, injectedDirectory);

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(data.packedDirectories(), [fs.realpathSync(data.packageDirectory)]);
  assert.deepEqual(data.published(), []);
});

test('a missing npm version is published from the validated package tarball', (t) => {
  const data = makeNpmFixture(t, 'missing');

  const result = data.run();

  assert.equal(result.status, 0, result.stderr);
  assert.equal(data.published().length, 1);
  assert.ok(data.published()[0][1].endsWith('.tgz'));
  assert.ok(data.published()[0].includes('--provenance'));
  assert.ok(data.published()[0].includes('--access'));
  assert.ok(data.published()[0].includes('--ignore-scripts'));
});

test('an npm registry error other than not found fails closed', (t) => {
  const data = makeNpmFixture(t, 'unavailable');

  const result = data.run();

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /ECONNRESET|registry.*fail/i);
  assert.deepEqual(data.published(), []);
});
function makeDelayedBundleFixture(t, finalState, {notFoundCount = 1, env = {}} = {}) {
  const directory = fixture(t);
  const bundles = path.join(directory, 'bundles');
  fs.mkdirSync(bundles);
  const name = '@dallay/rook-linux-x64';
  const version = '1.2.3';
  const filename = 'dallay-rook-linux-x64-1.2.3.tgz';
  const bytes = Buffer.from('validated synthetic tarball');
  const integrity = 'sha512-' + crypto.createHash('sha512').update(bytes).digest('base64');
  fs.writeFileSync(path.join(bundles, filename), bytes);
  fs.writeFileSync(
      path.join(bundles, 'rook-linux-x64.json'),
      JSON.stringify([{name, version, filename, integrity}]),
  );
  const bin = path.join(directory, 'bin');
  fs.mkdirSync(bin);
  const events = path.join(directory, 'events');
  fs.writeFileSync(path.join(bin, 'npm'), `#!/usr/bin/env node
'use strict';
const fs = require('node:fs');
const event = process.argv[2];
const old = fs.existsSync(process.env.TEST_EVENTS) ?
  fs.readFileSync(process.env.TEST_EVENTS, 'utf8').trim().split('\\n').filter(Boolean) : [];
fs.appendFileSync(process.env.TEST_EVENTS, event + '\\n');
if (event === 'publish') process.exit(0);
if (event !== 'view') process.exit(2);
const publishIndex = old.indexOf('publish');
if (publishIndex === -1) {
  console.error('npm error code E404');
  process.exit(1);
}
const postPublishViews = old.slice(publishIndex + 1).filter((entry) => entry === 'view').length;
const notFoundCount = Number(process.env.TEST_NOT_FOUND_COUNT);
if (process.env.TEST_FINAL === 'always-missing' || postPublishViews < notFoundCount) {
  console.error('npm error code E404');
  process.exit(1);
}
if (process.env.TEST_FINAL === 'unavailable') {
  console.error('npm error code ECONNRESET');
  process.exit(1);
}
console.log(JSON.stringify(
    process.env.TEST_FINAL === 'conflict' ? 'sha512-conflicting' : process.env.TEST_INTEGRITY));
`, {mode: 0o755});
  const run = () => spawnSync(process.execPath, [npmScript], {
    cwd: directory,
    encoding: 'utf8',
    env: {
      ...process.env,
      PATH: bin + path.delimiter + process.env.PATH,
      PACKAGE_NAME: name,
      PACKAGE_VERSION: version,
      PACKAGE_BUNDLE_DIRECTORY: 'bundles',
      TEST_EVENTS: events,
      TEST_INTEGRITY: integrity,
      TEST_FINAL: finalState,
      TEST_NOT_FOUND_COUNT: String(notFoundCount),
      ...env,
    },
  });
  const readEvents = () => fs.existsSync(events) ?
    fs.readFileSync(events, 'utf8').trim().split('\n').filter(Boolean) : [];
  return {run, events: readEvents};
}

test('npm publish jobs enforce explicit 15-minute timeouts in release workflow', () => {
  for (const jobId of ['publish-npm-platform', 'publish-npm-base']) {
    const body = workflow.match(
        new RegExp(`^  ${jobId}:\\n([\\s\\S]*?)(?=^  [a-z0-9-]+:|(?![\\s\\S]))`, 'm'))?.[1] || '';
    assert.ok(body, `job ${jobId} not found in release.yml`);
    assert.match(body, /^    timeout-minutes: 15$/m, jobId);
  }
});

test('npm publication waits for initially absent metadata then verifies without publishing again', (t) => {
  const delayed = makeDelayedBundleFixture(t, 'matching', {
    notFoundCount: 1,
    env: {
      NPM_INTEGRITY_POLL_INTERVAL_MS: '10',
      NPM_INTEGRITY_POLL_TIMEOUT_MS: '5000',
    },
  });
  const result = delayed.run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(delayed.events(), ['view', 'publish', 'view', 'view']);
});

test('npm publication propagates across more than six E404 responses and logs progress safely', (t) => {
  const syntheticToken = 'synthetic-secret-auth-value';
  const delayed = makeDelayedBundleFixture(t, 'matching', {
    notFoundCount: 8,
    env: {
      NODE_AUTH_TOKEN: syntheticToken,
      NPM_INTEGRITY_POLL_INTERVAL_MS: '1',
      NPM_INTEGRITY_POLL_TIMEOUT_MS: '15000',
    },
  });
  const result = delayed.run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(delayed.events(), [
    'view',
    'publish',
    'view', 'view', 'view', 'view', 'view', 'view', 'view', 'view', 'view',
  ]);
  assert.match(result.stdout, /attempt 1, \d+\.\ds elapsed/);
  assert.match(result.stdout, /attempt 8, \d+\.\ds elapsed/);
  assert.doesNotMatch(`${result.stdout}\n${result.stderr}`, new RegExp(syntheticToken));
});

test('npm publication fails after the integrity polling deadline expires', (t) => {
  const delayed = makeDelayedBundleFixture(t, 'always-missing', {
    env: {
      NPM_INTEGRITY_POLL_INTERVAL_MS: '5',
      NPM_INTEGRITY_POLL_TIMEOUT_MS: '120',
    },
  });
  const result = delayed.run();
  assert.notEqual(result.status, 0, result.stdout);
  assert.match(result.stderr, /npm registry did not return the published tarball integrity/);
  const events = delayed.events();
  assert.equal(events[0], 'view');
  assert.equal(events[1], 'publish');
  assert.equal(events.filter((entry) => entry === 'publish').length, 1);
  assert.ok(events.slice(2).length >= 2, `expected multiple poll attempts, got ${events.length - 2}`);
});

test('npm publication fails immediately on conflicting integrity or registry error', (t) => {
  for (const state of ['conflict', 'unavailable']) {
    const delayed = makeDelayedBundleFixture(t, state, {
      notFoundCount: 0,
      env: {
        NPM_INTEGRITY_POLL_INTERVAL_MS: '5',
        NPM_INTEGRITY_POLL_TIMEOUT_MS: '5000',
      },
    });
    const result = delayed.run();
    assert.notEqual(result.status, 0, result.stderr);
    assert.deepEqual(delayed.events(), ['view', 'publish', 'view']);
  }
});

test('npm publication fails immediately on conflict or registry error after prior E404 polls', (t) => {
  for (const state of ['conflict', 'unavailable']) {
    const delayed = makeDelayedBundleFixture(t, state, {
      notFoundCount: 2,
      env: {
        NPM_INTEGRITY_POLL_INTERVAL_MS: '5',
        NPM_INTEGRITY_POLL_TIMEOUT_MS: '5000',
      },
    });
    const result = delayed.run();
    assert.notEqual(result.status, 0, result.stderr);
    assert.deepEqual(delayed.events(), ['view', 'publish', 'view', 'view', 'view']);
  }
});

test('npm publication rejects invalid or out-of-range polling environment overrides before npm runs', (t) => {
  const invalidCases = [
    {NPM_INTEGRITY_POLL_TIMEOUT_MS: '0'},
    {NPM_INTEGRITY_POLL_TIMEOUT_MS: '-10'},
    {NPM_INTEGRITY_POLL_TIMEOUT_MS: 'abc'},
    {NPM_INTEGRITY_POLL_TIMEOUT_MS: '900001'},
    {NPM_INTEGRITY_POLL_INTERVAL_MS: '0'},
    {NPM_INTEGRITY_POLL_INTERVAL_MS: '1.5'},
    {NPM_INTEGRITY_POLL_INTERVAL_MS: '30001'},
  ];
  for (const overrides of invalidCases) {
    const delayed = makeDelayedBundleFixture(t, 'matching', {env: overrides});
    const result = delayed.run();
    assert.notEqual(result.status, 0, JSON.stringify(overrides));
    assert.match(result.stderr, /must be an integer between/, JSON.stringify(overrides));
    assert.deepEqual(delayed.events(), [], JSON.stringify(overrides));
  }
});
