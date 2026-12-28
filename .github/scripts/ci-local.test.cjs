'use strict';

// Contract tests for the local CI surface.
//
// `dev/ci/pipeline.py` is the executable manifest. The justfile and the
// Makefile are thin delegations to it, so this file compares the manifest with
// the GitHub workflow instead of scraping recipe text: a threshold or a gate
// that drifts now fails here even if both interfaces drift together.

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const root = path.join(__dirname, '../..');
const workflow = fs.readFileSync(
    path.join(__dirname, '../workflows/ci.yml'), 'utf8');
const vitestConfig = fs.readFileSync(
    path.join(root, 'apps/rook/vitest.config.ts'), 'utf8');
const dashboardPackage = JSON.parse(fs.readFileSync(
    path.join(root, 'apps/rook/package.json'), 'utf8'));

function readManifest() {
  const result = spawnSync('python3', ['dev/ci/pipeline.py', 'manifest'],
      {cwd: root, encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

const manifest = readManifest();
const steps = new Map(manifest.steps.map((step) => [step.id, step]));

function stepScript(step) {
  const command = step.commands.find((entry) =>
      entry.argv.some((arg) => arg.startsWith('dev/ci/steps/')));
  assert.ok(command, `${step.id} runs a shared step script`);
  const relative = command.argv.find((arg) => arg.startsWith('dev/ci/steps/'));
  return fs.readFileSync(path.join(root, relative), 'utf8');
}

function configThreshold(key) {
  const block = vitestConfig.match(/thresholds:\s*{([\s\S]*?)}/);
  assert.ok(block, 'vitest.config.ts declares coverage thresholds');
  const value = block[1].match(new RegExp(`${key}:\\s*(\\d+)`));
  assert.ok(value, `vitest.config.ts declares ${key}`);
  return Number(value[1]);
}

describe('local CI manifest', () => {
  it('exposes every step through a named group', () => {
    assert.ok(manifest.steps.length > 0, 'the manifest declares steps');
    const referenced = new Set(Object.values(manifest.groups).flat());
    for (const step of manifest.steps) {
      assert.ok(referenced.has(step.id), `${step.id} belongs to a group`);
    }
    for (const [group, ids] of Object.entries(manifest.groups)) {
      for (const id of ids) {
        assert.ok(steps.has(id), `${group} references the known step ${id}`);
      }
    }
  });

  it('runs install first and E2E last in the local PR suite', () => {
    const local = manifest.groups.local;
    assert.equal(local[0], 'ci-install');
    assert.equal(local.at(-1), 'ci-e2e');
    assert.equal(new Set(local).size, local.length, 'no duplicated steps');
  });

  it('covers every PR gate that the workflow enforces', () => {
    const required = [
      'ci-install', 'ci-contract', 'ci-doctor-test', 'ci-labeler-test',
      'ci-tooling-test', 'ci-dashboard-build', 'ci-lint', 'ci-fmt',
      'ci-clippy', 'ci-check', 'ci-test-rust', 'ci-muninn-c1',
      'ci-test-vitest', 'ci-doc', 'ci-audit', 'ci-muninn-evidence',
      'ci-muninn-opencode', 'ci-trivy', 'ci-gitleaks',
      'ci-semgrep', 'ci-coverage-rust', 'ci-coverage-frontend', 'ci-e2e',
    ];
    for (const id of required) {
      assert.ok(manifest.groups.local.includes(id),
          `the local suite includes ${id}`);
    }
  });

  it('keeps the no-Docker group free of E2E and coverage containers', () => {
    const ci = manifest.groups.ci;
    assert.ok(!ci.includes('ci-e2e'), 'ci excludes E2E');
    for (const id of ['ci-lint', 'ci-fmt', 'ci-clippy', 'ci-check',
      'ci-test-rust', 'ci-muninn-c1', 'ci-test-vitest', 'ci-doc',
      'ci-audit']) {
      assert.ok(ci.includes(id), `ci includes ${id}`);
    }
  });

  it('installs dependencies from the frozen lockfile like CI does', () => {
    const install = steps.get('ci-install');
    assert.deepEqual(install.commands[0].argv,
        ['pnpm', 'install', '--frozen-lockfile']);
    assert.match(workflow, /install --frozen-lockfile/,
        'the workflow never installs a drifting lockfile either');
  });

  it('runs every CI contract test file from the shared step', () => {
    const argv = steps.get('ci-contract').commands[0].argv;
    assert.deepEqual(argv.slice(0, 2), ['node', '--test']);
    const declared = new Set(argv.slice(2));
    const expected = fs.readdirSync(path.join(root, '.github/scripts'))
        .filter((name) => /^ci-.*\.test\.cjs$/.test(name))
        .map((name) => `.github/scripts/${name}`);
    assert.ok(expected.length > 0, 'the contract suite exists');
    for (const file of expected) {
      assert.ok(declared.has(file), `the manifest runs ${file}`);
    }
    assert.match(workflow, /node --test \.github\/scripts\/ci-\*\.test\.cjs/,
        'the workflow runs the same contract suite');
  });
});

describe('threshold parity', () => {
  it('matches the Rust line coverage gate to the workflow', () => {
    const threshold = manifest.thresholds.rust_line_coverage;
    const workflowThreshold = workflow.match(
        /--fail-under-lines\s+(\d+(?:\.\d+)?)(?=\s|$)/)?.[1];
    assert.ok(workflowThreshold, 'the workflow declares a coverage gate');
    assert.equal(String(threshold), workflowThreshold,
        'the manifest and the workflow must enforce the same value');

    const step = steps.get('ci-coverage-rust');
    assert.equal(step.metadata.rust_line_coverage, threshold);
    const environment = step.commands[0].env;
    assert.equal(environment.CORTEX_RUST_COVERAGE_MIN, String(threshold),
        'the step receives the manifest threshold');

    const script = stepScript(step);
    assert.match(script, /--exclude huginn/,
        'the workspace report excludes Huginn in favor of its dedicated package gate');
    assert.match(script, /threshold="\$\{CORTEX_RUST_COVERAGE_MIN:-82\}"/);
    assert.match(script, /cargo llvm-cov report --fail-under-lines "\$threshold"/);

    const huginnThreshold = manifest.thresholds.huginn_line_coverage;
    assert.equal(huginnThreshold, 93);
    assert.equal(step.metadata.huginn_line_coverage, huginnThreshold);
    assert.equal(environment.CORTEX_HUGINN_COVERAGE_MIN, String(huginnThreshold));
    assert.match(script, /huginn_threshold="\$\{CORTEX_HUGINN_COVERAGE_MIN:-93\}"/);
    assert.match(script,
        /cargo llvm-cov -p huginn --all-targets --all-features[\s\S]*?--fail-under-lines "\$huginn_threshold" --show-missing-lines/);
  });

  it('enforces the Huginn coverage threshold in the workflow serially', () => {
    const huginnThreshold = manifest.thresholds.huginn_line_coverage;
    const workflowHuginnThreshold = workflow.match(
        /cargo llvm-cov report -p huginn --fail-under-lines\s+(\d+(?:\.\d+)?)/)?.[1];
    assert.ok(workflowHuginnThreshold,
        'the workflow enforces a package-specific Huginn coverage gate');
    assert.equal(workflowHuginnThreshold, String(huginnThreshold));
    assert.match(workflow,
        /cargo llvm-cov -p huginn --all-targets --all-features --no-report -- --test-threads=1/);

    const script = stepScript(steps.get('ci-coverage-rust'));
    assert.match(script,
        /cargo llvm-cov -p huginn --all-targets --all-features \\\s*--fail-under-lines "\$huginn_threshold" --show-missing-lines -- --test-threads=1/);
  });

  it('matches the frontend thresholds to the dashboard decision', () => {
    const declared = manifest.thresholds.frontend;
    for (const key of ['statements', 'branches', 'functions', 'lines']) {
      assert.equal(declared[key], configThreshold(key),
          `the manifest ${key} threshold matches vitest.config.ts`);
    }
    const environment = steps.get('ci-coverage-frontend').commands[0].env;
    for (const key of ['statements', 'branches', 'functions', 'lines']) {
      assert.equal(environment[`CORTEX_FRONTEND_${key.toUpperCase()}`],
          String(declared[key]), `${key} reaches the step`);
    }
    const script = stepScript(steps.get('ci-coverage-frontend'));
    assert.match(script,
        /--coverage\.thresholds\.statements="\$\{CORTEX_FRONTEND_STATEMENTS:-83\}"/);
    assert.match(script,
        /--coverage\.thresholds\.branches="\$\{CORTEX_FRONTEND_BRANCHES:-72\}"/);
    assert.match(script,
        /--coverage\.thresholds\.functions="\$\{CORTEX_FRONTEND_FUNCTIONS:-79\}"/);
    assert.match(script,
        /--coverage\.thresholds\.lines="\$\{CORTEX_FRONTEND_LINES:-84\}"/);
  });

  it('runs the frontend coverage provider that the dashboard pins', () => {
    assert.match(dashboardPackage.devDependencies['@vitest/coverage-v8'], /\d/);
    assert.match(stepScript(steps.get('ci-coverage-frontend')),
        /--coverage\.provider=v8/);
  });

  it('merges the default-profile and all-features coverage in one report',
      () => {
        const script = stepScript(steps.get('ci-coverage-rust'));
        assert.match(script, /cargo llvm-cov clean --workspace/);
        assert.match(script,
            /cargo llvm-cov --workspace --all-features[\s\S]*?--exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn[\s\S]*?--no-report/);
        assert.match(script,
            /cargo llvm-cov -p muninn-providers -p muninn --no-report/);
        assert.match(script, /cargo llvm-cov report[^\n]*--lcov/);
        assert.doesNotMatch(script, /cargo llvm-cov report[^\n]*--exclude/);
      });
});

describe('security gates', () => {
  it('scans the same Trivy surface locally and in CI', () => {
    const script = stepScript(steps.get('ci-trivy'));
    const trivyFs = workflow.split('\n  trivy-fs:\n')[1]
        .split('\n  gitleaks-pr:\n')[0];
    for (const token of ['--severity HIGH,CRITICAL', '--ignore-unfixed',
      '--skip-dirs tmp', '--skip-dirs .opencode',
      '--skip-dirs .claude/worktrees', '--skip-dirs node_modules']) {
      assert.ok(script.includes(token), `trivy.sh includes ${token}`);
    }
    assert.match(trivyFs, /scanners: vuln,misconfig/);
    assert.match(trivyFs, /severity: HIGH,CRITICAL/);
    assert.match(trivyFs, /limit-severities-for-sarif: true/);
    assert.match(trivyFs, /ignore-unfixed: true/);
    // Both the local script and the CI trivy-fs job enforce exit code 1 on
    // fixable HIGH/CRITICAL findings while keeping SARIF upload always-on.
    assert.match(trivyFs, /exit-code: '1'/);
    assert.match(trivyFs, /name: Upload Trivy SARIF\n\s+if: always\(\)/);
    assert.match(script, /--exit-code 1/);
    assert.ok(!/\|\|\s*true/.test(script), 'the gate never swallows failure');
  });

  it('pins the Semgrep interpreter and refuses to hide findings', () => {
    const script = stepScript(steps.get('ci-semgrep'));
    assert.match(script, /semgrep==1\.126\.0/);
    assert.match(script, /--python 3\.11/);
    assert.match(script, /--severity ERROR/);
    assert.match(script, /jq -e/);
    assert.match(workflow, /semgrep==1\.126\.0/);
    assert.match(workflow, /--severity ERROR/);
  });

  it('refuses an incomplete Gitleaks commit range', () => {
    const script = stepScript(steps.get('ci-gitleaks'));
    assert.match(script, /CI_BASE_REF/);
    assert.match(script, /refusing an incomplete Gitleaks range scan/);
    assert.ok(!/\|\|\s*true/.test(script));
  });

  it('never writes scan reports into a tracked directory', () => {
    for (const id of ['ci-trivy', 'ci-gitleaks', 'ci-semgrep']) {
      const script = stepScript(steps.get(id));
      assert.match(script, /tmp\/ci-reports\//,
          `${id} keeps reports under tmp/`);
      assert.ok(!/["'\s]reports\/(trivy|gitleaks|semgrep)/.test(script),
          `${id} must not use the tracked reports/ directory`);
    }
  });
});

describe('local-only exclusions', () => {
  it('documents the checks that cannot run in the local suite', () => {
    const readme = fs.readFileSync(
        path.join(root, 'docs/development.md'), 'utf8');
    assert.match(readme, /SonarCloud/);
    assert.match(readme, /Windows/);
  });
});
