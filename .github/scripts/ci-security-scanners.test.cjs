'use strict';

const {it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const read = (file) => fs.readFileSync(path.join(root, file), 'utf8');
const semgrepPr = read('.github/workflows/ci.yml')
    .split('\n  semgrep-pr:\n')[1].split('\n  coverage:\n')[0];
const semgrepFull = read('.github/workflows/security-deep.yml')
    .split('\n  semgrep-full:\n')[1].split('\n  trivy-full:\n')[0];
const semgrepPrGate = read('.github/scripts/semgrep-pr-gate.sh');

it('keeps CodeQL in scope for patched Rust dependencies', () => {
  const config = read('.github/code-scanning/codeql-config.yml');
  assert.match(config, /^languages:\n  - rust$/m);
  const pathsIgnore = config.split('\npaths-ignore:\n')[1];
  const exclusions = [...pathsIgnore.matchAll(/^  - '([^']+)'$/gm)]
      .map((match) => match[1]);
  assert.deepEqual(exclusions, [
    '**/tests/**', '**/test/**', '**/benches/**', '**/examples/**', 'dev/**',
  ]);
});

it('uses each OSV checkout root config for all recursive scans', () => {
  const workflow = read('.github/workflows/osv-scanner.yml');
  const scans = [...workflow.matchAll(/^( +)scan-args: \|-\n((?:\1 {2}\S[^\n]*\n)+)/gm)]
      .map((match) => match[2].trim().split(/\n\s*/))
      .filter((args) => args.includes('-r'));
  assert.deepEqual(scans.map((args) => [
    args.filter((arg) => arg.startsWith('--config=')), args.at(-1),
  ]), [
    [['--config=./osv-scanner.toml'], './'],
    [['--config=./osv-scanner.toml'], './'],
    [['--config=./source/osv-scanner.toml'], './source'],
    [['--config=./source/osv-scanner.toml'], './source'],
  ]);
});

it('limits the audited OSV exceptions to temporary unmaintained warnings', () => {
  const config = read('osv-scanner.toml');
  const exceptions = config.split(/^\[\[IgnoredVulns\]\]$/m).slice(1);
  const ids = exceptions.map((entry) => entry.match(/^id = "([^"]+)"$/m)?.[1]);
  assert.deepEqual(ids, [
    'RUSTSEC-2024-0384', 'RUSTSEC-2024-0436', 'RUSTSEC-2025-0012',
    'RUSTSEC-2025-0134', 'RUSTSEC-2026-0543', 'RUSTSEC-2026-0555',
    'RUSTSEC-2026-0559',
  ]);
  for (const entry of exceptions) {
    assert.match(entry, /^reason = "[^"]+ unmaintained warning[^\n]*"$/m);
    assert.match(entry, /^effectiveUntil = 2027-02-28$/m);
  }
});

it('keeps the scheduled full-history Gitleaks scan reporting-only', () => {
  const workflow = read('.github/workflows/security-deep.yml');
  const job = workflow.split('\n  gitleaks-history:\n')[1]
      .split('\n  semgrep-full:\n')[0];
  assert.match(workflow, /- cron: '17 3 \* \* 1-5'/);
  assert.match(job, /fetch-depth: 0/);
  assert.match(job, /--config \.gitleaks\.toml/);
  assert.match(job, /--log-opts="--all"/);
  assert.match(job, /--redact=100/);
  assert.match(job, /--report-format sarif/);
  assert.match(job, /--exit-code 0/);
  assert.match(job, /category: gitleaks-history/);
  assert.match(job, /security-events: write/);
});

it('binds the Gitleaks history triage record to the allowlist configuration', () => {
  const allowed = new Set();
  for (const block of read('.gitleaks.toml')
      .split(/^\[\[rules\.allowlists\]\]$/m).slice(1)) {
    const paths = block.match(/^paths = \[(.*)\]$/m)?.[1];
    if (!paths) continue;
    for (const raw of paths.matchAll(/'''([^']*)'''/g)) {
      allowed.add(raw[1].replace(/^\^/, '').replace(/\$$/, '')
          .replace(/\\\./g, '.'));
    }
  }
  assert.ok(allowed.size > 0);
  const documented = new Set(
      [...read('docs/security/gitleaks-history-triage.md')
          .matchAll(/^\| `([^`]+)` \| (?:Triaged here|Closed earlier) \|/gm)]
          .map((match) => match[1]));
  for (const path of allowed) {
    assert.ok(documented.has(path), `${path} is allowlisted but not documented`);
  }
  for (const path of documented) {
    assert.ok(allowed.has(path), `${path} is documented but not allowlisted`);
  }
});

it('keeps the Gitleaks history triage record free of credential literals', () => {
  const record = read('docs/security/gitleaks-history-triage.md');
  const rules = read('.gitleaks.toml').split(/^\[\[rules\]\]$/m).slice(1);
  let checked = 0;
  for (const block of rules) {
    const id = block.match(/^id = "([^"]+)"$/m)?.[1];
    const regex = block.match(/^regex = '''(.*)'''$/m)?.[1];
    if (!id || !regex) continue;
    checked += 1;
    const pattern = new RegExp(regex.replace(/^\(\?i\)/, ''), 'gi');
    assert.equal(record.match(pattern), null,
        `${id} matched a literal in the triage record`);
  }
  assert.ok(checked > 0);
});

it('keeps nightly Semgrep reporting at all severities and the PR scan at ERROR', () => {
  assert.match(semgrepPr, /--severity ERROR/);
  assert.match(semgrepPr,
      /name: Fail on findings\n +run: bash \.github\/scripts\/semgrep-pr-gate\.sh/);
  assert.doesNotMatch(semgrepFull, /--severity\b|--error\b/);
  assert.match(semgrepFull,
      /name: Run full Semgrep scan\n +run: \|\n +set -euo pipefail\n/);
  assert.match(semgrepPrGate, /^set -euo pipefail$/m);
  assert.match(semgrepPrGate, /jq -es -f \.github\/scripts\/filter-semgrep-sarif\.jq/);
  assert.match(semgrepFull, /jq -es -f \.github\/scripts\/filter-semgrep-sarif\.jq/);
  for (const [job, mode] of [[semgrepPr, 'pr'], [semgrepFull, 'full']]) {
    assert.match(job, new RegExp(`sarif_file: reports/semgrep/semgrep-${mode}-filtered\\.sarif`));
    assert.match(job, /name: Upload Semgrep artifact\n +if: always\(\)/);
    assert.match(job, new RegExp(`path: reports/semgrep/semgrep-${mode}\\.sarif\\s*$`, 'm'));
  }
});

it('filters SARIF once before counting, keeps raw evidence, and fails closed', (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'semgrep-contract-'));
  t.after(() => fs.rmSync(cwd, {recursive: true, force: true}));
  fs.symlinkSync(path.join(root, '.github'), path.join(cwd, '.github'), 'dir');
  const reports = path.join(cwd, 'reports/semgrep');
  fs.mkdirSync(reports, {recursive: true});
  const raw = path.join(reports, 'semgrep-pr.sarif');
  const filtered = path.join(reports, 'semgrep-pr-filtered.sarif');
  const suppressed = {
    ruleId: 'rust.actix.path-traversal.tainted-path.tainted-path',
    locations: [{physicalLocation: {artifactLocation: {uri: 'apps/rook/src/config.rs'}}}],
    suppressions: [{kind: 'inSource'}],
  };
  const otherRuleSuppressed = {
    ruleId: 'another.rule', locations: suppressed.locations,
    suppressions: [{kind: 'inSource'}],
  };
  const unapprovedLocationSuppressed = {
    ruleId: suppressed.ruleId,
    locations: [{physicalLocation: {artifactLocation: {uri: 'crates/example/src/lib.rs'}}}],
    suppressions: [{kind: 'inSource'}],
  };
  const active = [{ruleId: 'absent'}, {ruleId: 'null', suppressions: null},
    {ruleId: 'empty', suppressions: []}];

  const runGate = (input, status) => {
    fs.rmSync(filtered, {force: true});
    const body = typeof input === 'string' ? input : JSON.stringify(input);
    fs.writeFileSync(raw, body);
    const result = spawnSync('bash', ['.github/scripts/semgrep-pr-gate.sh'], {
      cwd, encoding: 'utf8',
    });
    assert.ifError(result.error);
    if (status === undefined) {
      assert.ok(result.status > 0, result.stdout + result.stderr);
    } else {
      assert.equal(result.status, status, result.stdout + result.stderr);
    }
    assert.equal(fs.readFileSync(raw, 'utf8'), body);
    return result;
  };
  const sarif = {version: '2.1.0', runs: [
    {tool: {driver: {name: 'Semgrep'}}, results: null},
    {tool: {driver: {name: 'Semgrep'}}},
    {tool: {driver: {name: 'Semgrep'}}, results: [suppressed]},
  ]};
  assert.match(runGate(sarif, 0).stdout, /No high-severity findings/);
  assert.deepEqual(JSON.parse(fs.readFileSync(filtered, 'utf8')), {
    ...sarif, runs: sarif.runs.map((run) => ({...run, results: []})),
  });
  sarif.runs[2].results.push(otherRuleSuppressed, unapprovedLocationSuppressed);
  assert.match(runGate(sarif, 1).stdout, /2 finding\(s\)/);
  assert.deepEqual(JSON.parse(fs.readFileSync(filtered, 'utf8')).runs[2].results,
      [otherRuleSuppressed, unapprovedLocationSuppressed]);
  sarif.runs[2].results.push(...active);
  assert.match(runGate(sarif, 1).stdout, /5 finding\(s\)/);
  assert.deepEqual(JSON.parse(fs.readFileSync(filtered, 'utf8')).runs[2].results,
      [otherRuleSuppressed, unapprovedLocationSuppressed, ...active]);

  for (const malformed of ['', '{', '{}', '{"runs":[null]}',
    '{"runs":[{"results":{}}]}', '{"runs":[{"results":[null]}]}',
    '{"runs":[{"results":[{"suppressions":"invalid"}]}]}',
    '{"runs":[]} {"runs":[]}']) {
    assert.notEqual(runGate(malformed).stderr, '');
    assert.equal(fs.existsSync(filtered), false);
  }
});
