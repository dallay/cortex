'use strict';

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const {
  existsSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync
} = require(
    'node:fs');
const {join} = require('node:path');
const {tmpdir} = require('node:os');
const {parseMetadata, parseNameStatusDiff, resolveAffected} = require(
    './ci-affected-crates.cjs');

const repo = '/repo';
const metadata = {
  packages: [
    {
      id: 'leaf 1.0.0 (path+file:///repo/crates/leaf)',
      name: 'leaf',
      manifest_path: '/repo/crates/leaf/Cargo.toml',
      dependencies: []
    },
    {
      id: 'isolated 1.0.0 (path+file:///repo/crates/isolated)',
      name: 'isolated',
      manifest_path: '/repo/crates/isolated/Cargo.toml',
      dependencies: []
    },
    {
      id: 'external 1.0.0 (registry+https://example.invalid)',
      name: 'external',
      manifest_path: '/registry/external/Cargo.toml',
      dependencies: []
    },
    {
      id: 'normal-consumer 1.0.0 (path+file:///repo/crates/normal-consumer)',
      name: 'normal-consumer',
      manifest_path: '/repo/crates/normal-consumer/Cargo.toml',
      dependencies: [{
        pkg: 'leaf 1.0.0 (path+file:///repo/crates/leaf)',
        kind: null
      }]
    },
    {
      id: 'build-consumer 1.0.0 (path+file:///repo/crates/build-consumer)',
      name: 'build-consumer',
      manifest_path: '/repo/crates/build-consumer/Cargo.toml',
      dependencies: [{
        pkg: 'leaf 1.0.0 (path+file:///repo/crates/leaf)',
        kind: 'build'
      }]
    },
    {
      id: 'dev-consumer 1.0.0 (path+file:///repo/crates/dev-consumer)',
      name: 'dev-consumer',
      manifest_path: '/repo/crates/dev-consumer/Cargo.toml',
      dependencies: [{
        pkg: 'build-consumer 1.0.0 (path+file:///repo/crates/build-consumer)',
        kind: 'dev'
      }]
    },
  ],
  resolve: {
    nodes: [
      {id: 'leaf 1.0.0 (path+file:///repo/crates/leaf)', deps: []},
      {id: 'isolated 1.0.0 (path+file:///repo/crates/isolated)', deps: []},
      {
        id: 'normal-consumer 1.0.0 (path+file:///repo/crates/normal-consumer)',
        deps: [{
          pkg: 'leaf 1.0.0 (path+file:///repo/crates/leaf)',
          dep_kinds: [{kind: null}]
        }]
      },
      {
        id: 'build-consumer 1.0.0 (path+file:///repo/crates/build-consumer)',
        deps: [{
          pkg: 'leaf 1.0.0 (path+file:///repo/crates/leaf)',
          dep_kinds: [{kind: 'build'}]
        }]
      },
      {
        id: 'dev-consumer 1.0.0 (path+file:///repo/crates/dev-consumer)',
        deps: [{
          pkg: 'build-consumer 1.0.0 (path+file:///repo/crates/build-consumer)',
          dep_kinds: [{kind: 'dev'}]
        }]
      },
      {id: 'external 1.0.0 (registry+https://example.invalid)', deps: []},
    ]
  },
  workspace_members: [
    'leaf 1.0.0 (path+file:///repo/crates/leaf)',
    'isolated 1.0.0 (path+file:///repo/crates/isolated)',
    'normal-consumer 1.0.0 (path+file:///repo/crates/normal-consumer)',
    'build-consumer 1.0.0 (path+file:///repo/crates/build-consumer)',
    'dev-consumer 1.0.0 (path+file:///repo/crates/dev-consumer)',
  ],
};

function resolve(paths, fixture = metadata) {
  return resolveAffected(paths, fixture, repo);
}

function runScript({base, head, git, cargo, outputKind = 'valid'} = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'ci-affected-crates-'));
  try {
    const bin = join(dir, 'bin');
    mkdirSync(bin);
    const runner = join(dir, 'runner');
    const commands = join(runner, '_runner_file_commands');
    mkdirSync(commands, {recursive: true});
    const output = join(outputKind === 'outside' ? dir : commands,
        'set_output_fixture');
    const destination = outputKind === 'link' ? join(dir, 'link-target')
        : output;
    const summary = join(commands, 'step_summary_fixture');
    if (outputKind !== 'missing') {
      writeFileSync(destination, '');
    }
    if (outputKind === 'link') {
      symlinkSync(destination, output);
    }
    writeFileSync(summary, '');
    if (git !== undefined) {
      writeFileSync(join(bin, 'git'),
          `#!/bin/sh\n${git}\n`, {mode: 0o755});
    }
    if (cargo !== undefined) {
      writeFileSync(join(bin, 'cargo'),
          `#!/bin/sh\n${cargo}\n`, {mode: 0o755});
    }
    const result = spawnSync(process.execPath,
        [join(__dirname, 'ci-affected-crates.cjs')], {
          cwd: dir,
          encoding: 'utf8',
          env: {
            ...process.env,
            PATH: `${bin}:${process.env.PATH}`,
            RUNNER_TEMP: runner,
            GITHUB_OUTPUT: output,
            GITHUB_STEP_SUMMARY: summary,
            BASE: base ?? '',
            HEAD: head ?? '',
          },
        });
    if (outputKind === 'valid') {
      assert.equal(result.status, 0, result.stderr);
    }
    return {
      output: (outputKind === 'missing' && !existsSync(destination) ? null
          : readFileSync(destination, 'utf8')), stdout: result.stdout,
      stderr: result.stderr, status: result.status
    };
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
}

for (const outputKind of ['outside', 'link', 'missing']) {
  it(`refuses to write an invalid runner output (${outputKind})`, () => {
    const result = runScript({outputKind});
    assert.equal(result.status, 1);
    assert.match(result.stderr, /GITHUB_OUTPUT/);
    assert.equal(result.output, outputKind === 'missing' ? null : '');
  });
}

describe('git name-status diff parser', () => {
  it('includes both paths for rename and copy records', () => {
    assert.deepEqual(
        parseNameStatusDiff('R100\0crates/a/src/lib.rs\0crates/b/src/lib.rs\0'),
        [
          'crates/a/src/lib.rs',
          'crates/b/src/lib.rs',
        ]);
    assert.deepEqual(
        parseNameStatusDiff('C100\0crates/a/src/lib.rs\0crates/b/src/lib.rs\0'),
        [
          'crates/a/src/lib.rs',
          'crates/b/src/lib.rs',
        ]);
  });

  it('falls back when a rename destination is outside the workspace', () => {
    const paths = parseNameStatusDiff(
        'R100\0crates/leaf/src/lib.rs\0outside/lib.rs\0');
    assert.equal(resolve(paths).mode, 'workspace');
  });

  it('rejects malformed status/path records', () => {
    assert.throws(() => parseNameStatusDiff('R100\0crates/a/src/lib.rs\0'),
        /incomplete/);
    assert.throws(() => parseNameStatusDiff('M\0'), /incomplete/);
  });
});

describe('Bazel advisory workflow contract', () => {
  it('splits strict lockfile verification from advisory Linux tests with docs-only pass-through',
      () => {
        const workflow = readFileSync(join(__dirname, '../workflows/bazel.yml'),
            'utf8');
        const lockfilesJobMatch = workflow.match(
            /^  bazel-lockfiles:\n([\s\S]*?)(?=^  bazel-test-linux:)/m);
        const testJobMatch = workflow.match(
            /^  bazel-test-linux:\n([\s\S]*)$/m);
        assert.ok(lockfilesJobMatch, 'bazel-lockfiles job must exist');
        assert.ok(testJobMatch, 'bazel-test-linux job must exist');
        const lockfilesJob = lockfilesJobMatch[1];
        const testJob = testJobMatch[1];

        assert.match(workflow, /name: Bazel \(non-blocking\)/);
        assert.match(lockfilesJob, /name: Bazel lockfiles/);
        assert.match(testJob, /name: Bazel test \(Linux, advisory\)/);
        assert.doesNotMatch(testJob, /^\s+needs:/m);

        const lockfilesSteps = lockfilesJob.split(/^      - /m);
        for (const prefix of [
          'uses: bazel-contrib/setup-bazel',
          'name: Restore Bazel repository cache',
          'name: Verify Bazel lockfiles',
        ]) {
          const step = lockfilesSteps.find(
              (candidate) => candidate.startsWith(prefix));
          assert.ok(step, `bazel-lockfiles: ${prefix}`);
          assert.match(step,
              /if: steps\.affected\.outputs\.mode != 'docs-only'/);
        }
        assert.ok(lockfilesSteps.some((candidate) =>
            candidate.includes('ci-affected-crates.cjs')));

        const testSteps = testJob.split(/^      - /m);
        for (const prefix of [
          'name: Install Linux Secret Service build dependencies',
          'uses: bazel-contrib/setup-bazel',
          'name: Restore Bazel repository cache',
          'name: Restore Bazel disk cache',
          'name: Run Bazel tooling tests',
          'name: Check generated Bazel files',
          'name: Check Bazel inventory',
          'name: Run Bazel test suite',
        ]) {
          const step = testSteps.find(
              (candidate) => candidate.startsWith(prefix));
          assert.ok(step, `bazel-test-linux: ${prefix}`);
          assert.match(step,
              /if: steps\.affected\.outputs\.mode != 'docs-only'/);
        }
        assert.ok(testSteps.some((candidate) =>
            candidate.includes('ci-affected-crates.cjs')));

        for (const step of testSteps.filter(
            (candidate) => candidate.includes('uses: actions/cache/save'))) {
          assert.match(step,
              /github\.event_name == 'push' && github\.ref == 'refs\/heads\/main'/);
        }
        assert.match(workflow, /schedule:\n\s+- cron:/);
        assert.match(lockfilesJob,
            /BASE: \$\{\{ github\.event\.pull_request\.base\.sha \|\| github\.event\.before \}\}/);
        assert.match(lockfilesJob,
            /HEAD: \$\{\{ github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
        assert.match(testJob,
            /BASE: \$\{\{ github\.event\.pull_request\.base\.sha \|\| github\.event\.before \}\}/);
        assert.match(testJob,
            /HEAD: \$\{\{ github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
        assert.doesNotMatch(workflow, /continue-on-error:\s*true/);

        // Lockfile verification fails strictly on both pull_request and push
        // events, and generates/uploads the repair patch artifact on failure.
        assert.match(lockfilesJob,
            /bash dev\/bazel\/sync_lockfiles\.sh --check/);
        assert.match(lockfilesJob, /echo "stale=true" >> "\$GITHUB_OUTPUT"/);
        assert.match(lockfilesJob,
            /echo "repairable=true" >> "\$GITHUB_OUTPUT"/);
        assert.doesNotMatch(lockfilesJob,
            /if \[\[ "\$GITHUB_EVENT_NAME" == "push" \]\]; then/);
        const verifyStep = lockfilesSteps.find((candidate) =>
            candidate.startsWith('name: Verify Bazel lockfiles'));
        assert.ok(verifyStep);
        assert.match(verifyStep,
            /echo "::error::Bazel lockfiles are stale\.[\s\S]*?exit "\$status"\n\s+fi\b/);
        const generatePatchStep = lockfilesSteps.find((candidate) =>
            candidate.startsWith('name: Generate Bazel lockfile repair patch'));
        assert.ok(generatePatchStep);
        assert.match(generatePatchStep,
            /if: failure\(\) && steps\.lockfiles\.outputs\.repairable == 'true'/);
        const uploadPatchStep = lockfilesSteps.find((candidate) =>
            candidate.startsWith('name: Upload Bazel lockfile repair patch'));
        assert.ok(uploadPatchStep);
        assert.match(uploadPatchStep,
            /if: failure\(\) && steps\.lockfile_patch\.outputs\.available == 'true'/);
        assert.match(uploadPatchStep, /name: bazel-lockfiles/);

        // Advisory test job never aborts on stale lockfiles.
        assert.doesNotMatch(testJob, /sync_lockfiles\.sh/);
        assert.match(workflow, /permissions:\s+contents: read/);
        assert.doesNotMatch(workflow,
            /pull_request_target|git push|contents: write/);
        assert.match(testJob,
            /python3 dev\/bazel\/generate_build_files\.py --check/);
        assert.match(testJob,
            /python3 dev\/bazel\/check_inventory\.py --lockfile-mode=update/);
        assert.match(testJob,
            /python3 -m unittest dev\.bazel\.test_check_inventory dev\.bazel\.test_generate_build_files/);
        assert.match(testJob, /bazel test \/\/\.\.\. --lockfile_mode=update/);
        assert.doesNotMatch(testJob,
            /bazel test \/\/\.\.\. --lockfile_mode=error/);
        assert.doesNotMatch(workflow, /paths-ignore:/);
      });
});

describe('affected crate resolver', () => {
  it('reports documentation-only changes without selecting Rust crates', () => {
    const result = resolve(
        ['docs/README.md', 'README.md', '.agents/rpi/plan/tasks/example.md']);
    assert.deepEqual(result, {
      mode: 'docs-only',
      packages: [],
      reason: 'documentation-only changes do not select Rust crates',
    });
  });

  it('recognizes only explicit documentation locations as docs-only', () => {
    for (const file of
        ['crates/leaf/README.md', 'apps/rook/resources/js/README.md',
          'dev/bazel/README.md', 'docs/muninn/specs/tck-baseline.csv']) {
      assert.equal(resolve([file]).mode, 'workspace', file);
    }
    assert.equal(resolve(['.agents/agentsync.toml']).mode, 'workspace');
  });

  it('selects Rust crates when code changes are mixed with documentation',
      () => {
        const result = resolve(
            ['docs/README.md', 'crates/isolated/src/lib.rs']);
        assert.equal(result.mode, 'packages');
        assert.deepEqual(result.packages, ['isolated']);
      });

  it('does not classify Markdown inside code or package directories as docs-only',
      () => {
        for (const file of [
          'crates/leaf/README.md',
          'apps/rook/resources/js/README.md',
          'dev/bazel/README.md',
          '.github/workflows/notes.md',
        ]) {
          assert.equal(resolve([file]).mode, 'workspace', file);
        }
      });

  it('returns only a leaf crate when no workspace package depends on it',
      () => {
        assert.deepEqual(resolve(['crates/isolated/src/lib.rs']).packages,
            ['isolated'], resolve(['crates/isolated/src/lib.rs']).reason);
      });

  it('closes over normal, build, and dev dependency edges', () => {
    assert.deepEqual(resolve(['crates/leaf/tests/ownership.rs']).packages,
        ['build-consumer', 'dev-consumer', 'leaf', 'normal-consumer']);
    assert.deepEqual(
        resolve(['crates/build-consumer/examples/demo.rs']).packages,
        ['build-consumer', 'dev-consumer']);
    assert.deepEqual(resolve(['crates/leaf/Cargo.toml']).packages,
        ['workspace']);
  });

  it('retains workspace dependents reached through non-member packages', () => {
    const fixture = structuredClone(metadata);
    const external = fixture.packages.find((pkg) => pkg.name === 'external');
    const leaf = fixture.packages.find((pkg) => pkg.name === 'leaf');
    const isolated = fixture.packages.find((pkg) => pkg.name === 'isolated');
    fixture.resolve.nodes.find((node) => node.id === external.id).deps.push(
        {pkg: leaf.id, dep_kinds: [{kind: null}]});
    fixture.resolve.nodes.find((node) => node.id === isolated.id).deps.push(
        {pkg: external.id, dep_kinds: [{kind: null}]});
    assert.ok(resolve(['crates/leaf/src/lib.rs'], fixture).packages.includes(
        'isolated'));
  });

  it('falls back when a workspace member resolves outside the repository',
      () => {
        const fixture = structuredClone(metadata);
        fixture.packages.find((pkg) => pkg.name
            === 'isolated').manifest_path = '/external/Cargo.toml';
        assert.equal(resolve(['crates/leaf/src/lib.rs'], fixture).mode,
            'workspace');
      });

  it('falls back for global paths, unmapped files, and ambiguous paths', () => {
    for (const file of
        ['Cargo.lock', 'Cargo.Bazel.lock', 'rust-toolchain.toml',
          '.github/workflows/ci.yml',
          '.cargo/config.toml', 'Cargo.toml', '.bazelrc', 'MODULE.bazel',
          'MODULE.bazel.lock', 'BUILD.bazel', 'crates/leaf/BUILD.bazel',
          'dev/bazel/defs.bzl', '.github/scripts/ci-workflow.test.cjs',
          '.github/ci-path-filters.json', 'unknown/file.txt']) {
      const result = resolve([file]);
      assert.deepEqual(result.packages, ['workspace'], file);
      assert.equal(result.mode, 'workspace');
      assert.ok(result.reason.length > 0);
    }
    const overlapping = structuredClone(metadata);
    overlapping.workspace_members.push('overlap');
    overlapping.packages.push({
      id: 'overlap',
      name: 'overlap',
      manifest_path: '/repo/crates/leaf/Cargo.toml',
      dependencies: []
    });
    assert.equal(resolve(['crates/leaf/src/main.rs'], overlapping).mode,
        'workspace');
  });

  it('falls back when no changed paths are supplied or a path is ambiguous',
      () => {
        assert.equal(resolve([]).mode, 'workspace');
        assert.equal(resolve(null).mode, 'workspace');
        assert.equal(resolve(['']).mode, 'workspace');
        assert.equal(resolve(['/repo/crates/leaf/src/lib.rs']).mode,
            'workspace');
        assert.equal(resolve(['../outside.rs']).mode, 'workspace');
      });

  it('falls back for added/deleted package paths that metadata cannot map',
      () => {
        assert.deepEqual(resolve(['crates/new-package/src/lib.rs']).packages,
            ['workspace']);
        assert.deepEqual(
            resolve(['crates/deleted-package/Cargo.toml']).packages,
            ['workspace']);
      });

  it('falls back for metadata parse and graph errors', () => {
    assert.deepEqual(resolve(['crates/leaf/src/lib.rs'], '{bad json}').packages,
        ['workspace']);
    const invalid = structuredClone(metadata);
    invalid.resolve.nodes[0].deps = [{
      pkg: 'missing-package',
      dep_kinds: [{kind: 'normal'}]
    }];
    assert.deepEqual(resolve(['crates/leaf/src/lib.rs'], invalid).packages,
        ['workspace']);
  });

  it('validates metadata structure and retains non-src package ownership',
      () => {
        assert.equal(parseMetadata(metadata).members.size, 5);
        assert.equal(resolve(['crates/leaf/build.rs']).mode, 'workspace');
        const result = resolve(['crates/leaf/fixtures/data.json']);
        assert.equal(result.mode, 'packages');
      });
});

describe('affected crate executable contract', () => {
  const validBase = 'a'.repeat(40);
  const validHead = 'b'.repeat(40);

  it('writes workspace fallback for an initial push with an invalid base',
      () => {
        const result = runScript({head: validHead});
        assert.equal(result.output,
            'mode=workspace\npackages=["workspace"]\nunclassified_paths=true\n');
        assert.match(result.stdout, /\*\*Mode:\*\* workspace/);
      });

  it('writes workspace fallback for workflow_dispatch with an invalid head',
      () => {
        const result = runScript({base: validBase});
        assert.equal(result.output,
            'mode=workspace\npackages=["workspace"]\nunclassified_paths=true\n');
      });

  it('classifies a synthetic package diff using the real BASE and HEAD environment contract',
      () => {
        const result = runScript({
          base: validBase,
          head: validHead,
          git: 'test "$1" = diff && test "$5" = aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb || exit 2; printf "M\\0crates/isolated/src/lib.rs\\0"',
          cargo: `printf '%s' '${JSON.stringify(
              metadata)}' | sed "s|/repo|$PWD|g"`,
        });
        assert.equal(result.output,
            'mode=packages\npackages=["isolated"]\nunclassified_paths=false\n');
        assert.match(result.stdout, /\*\*Mode:\*\* packages/);
        assert.match(result.stdout, /\*\*Plan:\*\* isolated/);
      });

  it('never classifies a git diff failure as docs-only', () => {
    const result = runScript(
        {base: validBase, head: validHead, git: 'echo failed >&2; exit 1'});
    assert.equal(result.output,
        'mode=workspace\npackages=["workspace"]\nunclassified_paths=true\n');
    assert.doesNotMatch(result.stdout, /\*\*Mode:\*\* docs-only/);
  });

  it('never classifies cargo metadata failure as docs-only', () => {
    const result = runScript({
      base: validBase,
      head: validHead,
      git: 'printf "M\\0crates/leaf/src/lib.rs\\0"',
      cargo: 'echo metadata failed >&2; exit 1',
    });
    assert.equal(result.output,
        'mode=workspace\npackages=["workspace"]\nunclassified_paths=false\n');
    assert.doesNotMatch(result.stdout, /\*\*Mode:\*\* docs-only/);
  });

  it('emits only exact docs-only for explicit documentation-only paths', () => {
    const result = runScript({
      base: validBase,
      head: validHead,
      git: 'printf "M\\0docs/README.md\\0"',
    });
    assert.equal(result.output,
        'mode=docs-only\npackages=[]\nunclassified_paths=false\n');
    assert.match(result.stdout, /\*\*Mode:\*\* docs-only/);
  });

  it('falls back when a routed change is mixed with an unclassified path',
      () => {
        const result = runScript({
          base: validBase, head: validHead,
          git: 'printf "M\\0crates/leaf/src/lib.rs\\0M\\0unknown.file\\0"',
          cargo: 'exit 1',
        });
        assert.match(result.output, /unclassified_paths=true/);
      });

  it('does not emit docs-only for non-documentation or malformed diff output',
      () => {
        for (const git of [
          'printf "M\\0crates/leaf/src/lib.rs\\0"',
          'printf "M\\0docs/README.md"',
        ]) {
          const result = runScript(
              {base: validBase, head: validHead, git, cargo: 'exit 1'});
          assert.match(result.output,
              /^mode=workspace\npackages=\["workspace"\]/);
          assert.doesNotMatch(result.stdout, /\*\*Mode:\*\* docs-only/);
        }
      });
});
