'use strict';

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {execFileSync, spawnSync} = require('node:child_process');
const {evaluateRequiredChecks} = require('./ci-required.cjs');

const workflow = fs.readFileSync(path.join(__dirname, '../workflows/ci.yml'),
    'utf8');
const toolingWorkflow = fs.readFileSync(
    path.join(__dirname, '../workflows/tooling.yml'), 'utf8');
const rerunWorkflow = fs.readFileSync(
    path.join(__dirname, '../workflows/runner-allocation-rerun.yml'), 'utf8');
const releaseWorkflow = fs.readFileSync(
    path.join(__dirname, '../workflows/release.yml'), 'utf8');
const categories = ['backend', 'doctor', 'frontend', 'website', 'docker',
  'github', 'docs', 'labeler', 'muninn_c1'];

function jobBlock(id) {
  const block = workflow.match(
      new RegExp(`^  ${id}:\\n([\\s\\S]*?)(?=^  [\\w-]+:|$(?![\\s\\S]))`, 'm'));
  assert.ok(block, `job ${id}`);
  return block[1];
}

function toolingJobBlock(id) {
  const block = toolingWorkflow.match(
      new RegExp(`^  ${id}:\\n([\\s\\S]*?)(?=^  [\\w-]+:|$(?![\\s\\S]))`, 'm'));
  assert.ok(block, `tooling job ${id}`);
  return block[1];
}

// Extrae el bloque YAML que empieza en la cabecera `header` y continúa con
// líneas más indentadas. Aislar la sección evita que una aserción dependa
// de un valor duplicado en otra parte del archivo.
function yamlBlock(text, header) {
  const lines = text.split('\n');
  const start = lines.findIndex((line) => header.test(line));
  if (start === -1) {
    return null;
  }
  const indent = lines[start].length - lines[start].trimStart().length;
  const block = [lines[start]];
  for (let i = start + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim() === '') {
      block.push(line);
      continue;
    }
    if (line.length - line.trimStart().length <= indent) {
      break;
    }
    block.push(line);
  }
  return block.join('\n');
}

// Devuelve el bloque YAML en la ruta de claves indicada, por ejemplo
// ['coverage', 'status', 'project', 'backend'].
function yamlPath(text, keys) {
  let current = text;
  for (const key of keys) {
    current = yamlBlock(current, new RegExp(`^\\s*${key}:\\s*$`));
    if (current === null) {
      return null;
    }
  }
  return current;
}

// Las actions de terceros se fijan por SHA de commit y Renovate es quien
// actualiza esa revisión. El contrato comprueba la forma del pin y el
// comentario de versión, no la revisión concreta, para que una actualización
// de dependencias no rompa el contrato de CI.
function pinnedAction(action, version) {
  const escaped = action.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp(`uses: ${escaped}@[0-9a-f]{40} # v${version}`);
}

// Extrae los valores capturados de una lista YAML, por ejemplo `- "apps/**"`.
function yamlListItems(block, item) {
  if (block === null) {
    return null;
  }
  return block.split('\n')
      .map((line) => item.exec(line))
      .filter((match) => match !== null)
      .map((match) => match[1]);
}

const gitleaksConfig = fs.readFileSync(
    path.join(__dirname, '../../.gitleaks.toml'), 'utf8');

function gitleaksAllowlistSections(ruleBody) {
  const sections = [];
  let current = null;
  for (const line of ruleBody.split('\n')) {
    if (/^\s*\[\[rules\.allowlists\]\]\s*$/.test(line)) {
      current = [];
      sections.push(current);
      continue;
    }
    if (current) {
      current.push(line);
    }
  }
  return sections.map((section) => section.join('\n'));
}

function gitleaksRules(config) {
  const globalMatch = config.match(/^\[allowlist\][\s\S]*$/m);
  const globalSection = globalMatch ? globalMatch[0] : '';
  const rulesText = globalMatch ? config.slice(0, globalMatch.index) : config;
  const bodies = rulesText.split(/^\[\[rules\]\]\s*$/m).slice(1);
  return {
    globalSection,
    rules: bodies.map((body) => ({
      id: body.match(/^\s*id = "([^"]+)"/m)?.[1],
      allowlists: gitleaksAllowlistSections(body),
    })),
  };
}

function evaluateBooleanExpression(expression) {
  const tokens = [];
  const tokenPattern = /\s*(\|\||&&|==|[()]|true|false|"[^"\\]*(?:\\.[^"\\]*)*"|'[^']*')/gy;
  let offset = 0;
  while (offset < expression.length) {
    tokenPattern.lastIndex = offset;
    const match = tokenPattern.exec(expression);
    assert.ok(match,
        `unexpected token in expression: ${expression.slice(offset)}`);
    tokens.push(match[1]);
    offset = tokenPattern.lastIndex;
  }

  let position = 0;
  const peek = () => tokens[position];
  const consume = (expected) => {
    assert.equal(tokens[position], expected);
    position += 1;
  };
  const literal = () => {
    const token = tokens[position++];
    assert.ok(token !== undefined, 'expected literal');
    if (token === 'true') {
      return true;
    }
    if (token === 'false') {
      return false;
    }
    assert.match(token, /^(?:"(?:[^"\\]|\\.)*"|'[^']*')$/);
    return token[0] === '"' ? JSON.parse(token) : token.slice(1, -1);
  };
  const atom = () => {
    if (peek() === '(') {
      consume('(');
      const value = disjunction();
      consume(')');
      return value;
    }
    const left = literal();
    if (peek() === '==') {
      consume('==');
      return left === literal();
    }
    assert.equal(typeof left, 'boolean', 'expected a comparison');
    return left;
  };
  const conjunction = () => {
    let value = atom();
    while (peek() === '&&') {
      consume('&&');
      const right = atom();
      value = value && right;
    }
    return value;
  };
  const disjunction = () => {
    let value = conjunction();
    while (peek() === '||') {
      consume('||');
      const right = conjunction();
      value = value || right;
    }
    return value;
  };

  const result = disjunction();
  assert.equal(position, tokens.length, 'remaining tokens');
  return result;
}

function condition(id, selected, eventName = 'pull_request') {
  const block = jobBlock(id);
  let expression = block.match(/^    if: (.+)$/m)?.[1];
  if (expression === '|') {
    expression = block.match(
        /^    if: \|\n((?:      .+\n)+)/m)?.[1];
  }
  assert.ok(expression, `condition for ${id}`);
  const resolved = expression.trim()
      .replaceAll('github.event_name', JSON.stringify(eventName))
      .replace(/needs\.changes\.outputs\.(\w+)/g,
          (_, key) => JSON.stringify(selected[key] ?? 'false'))
      .replaceAll('always()', 'true')
      .replace(/needs\.[\w-]+\.result/g, '"success"');
  return evaluateBooleanExpression(resolved);
}

const routeCases = [
  ['pnpm-lock.yaml', ['frontend', 'website']],
  ['pnpm-workspace.yaml', ['frontend', 'website']],
  ['package.json', ['frontend', 'website', 'backend', 'docker', 'doctor']],
  ['apps/website/src/pages/index.astro', ['website']],
  ['docs/assets/brand/logo.svg', ['docs', 'website']],
  ['.github/workflows/website.yml', ['github', 'website']],
  ['.github/actions/website-checks/action.yml', ['github', 'website']],
  ['justfile', ['frontend', 'backend', 'docker', 'doctor']],
  ['apps/rook/build.rs', ['backend']],
  ['apps/rook/tests/api.rs', ['backend']],
  ['apps/rook/examples/demo.rs', ['backend']],
  ['apps/rook/benches/router.rs', ['backend']],
  ['apps/rook/new-directory/data.bin', ['backend']],
  ['.github/scripts/check-huginn-architecture.py', ['backend']],
  ['.agents/agentsync.toml', ['backend']],
  ['.github/scripts/check-workspace-deps.py', ['backend']],
  ['.github/scripts/workspace-deps-baseline.json', ['backend']],
  ['.github/scripts/check-dashboard-conventions.cjs', ['frontend']],
  ['.github/scripts/dashboard-conventions-baseline.json', ['frontend']],
  ['.github/scripts/ci-workspace-deps.test.cjs', ['github']],
  ['.github/scripts/ci-dashboard-conventions.test.cjs', ['github']],
  ['.github/scripts/ci-no-ai-attribution.test.cjs', ['github']],
  ['.github/scripts/no-ai-attribution.cjs', ['github']],
  ['commitlint.config.cjs', ['github']],
  ['.dockerignore', ['docker']],
  ['.semgrepignore', ['github']],
  ['.github/code-scanning/codeql-config.yml', ['github']],
  ['dev/test-configs/rook.toml', ['docker']],
  ['.github/scripts/ci-quality-ruleset.cjs', ['github']],
  ['.github/scripts/ci-quality-ruleset.test.cjs', ['github']],
  ['.github/scripts/ci-workflow.test.cjs', ['github']],
  ['.github/scripts/check-semgrep-path-exceptions.py', ['github']],
  ['.github/scripts/test-semgrep-path-exceptions.py', ['github']],
  ['.github/scripts/exec-args.py', ['backend', 'github']],
  ['.github/scripts/make-shell', ['backend', 'github']],
  ['Makefile', ['backend', 'github']],
  ['scripts/setup-codegraph.sh', ['backend', 'github']],
  ['.github/ci-path-filters.json', ['github', 'muninn_c1']],
  ['dev/muninn/product_tck.py', ['backend', 'muninn_c1']],
  ['dev/muninn/tests/test_product_tck.py', ['backend', 'muninn_c1']],
  ['dev/muninn/c1_runner.py', ['backend', 'muninn_c1']],
  ['dev/muninn/c1_attempt_plan.json', ['backend', 'muninn_c1']],
  ['dev/muninn/api_inventory.py', ['backend']],
  ['dev/muninn/tests/test_api_baseline_profiles.py', ['backend', 'muninn_c1']],
  ['dev/muninn/tests/test_minilm_security_v2_requirements.py', ['backend', 'muninn_c1']],
  ['dev/muninn/security-v2/provenance.json', ['backend', 'muninn_c1']],
  ['dev/muninn/requirements-minilm-cpu.txt', ['backend', 'muninn_c1']],
  ['dev/muninn/requirements-minilm-linux-cpu.txt', ['backend', 'muninn_c1']],
  ['dev/muninn/requirements-minilm-tokenizer.txt', ['backend', 'muninn_c1']],
  ['dev/muninn/requirements-minilm-tokenizer-linux.txt', ['backend', 'muninn_c1']],
  ['crates/muninn/c1-exporter/src/lib.rs', ['backend', 'muninn_c1']],
  ['crates/muninn/application/tests/short_term_flows.rs',
    ['backend', 'muninn_c1']],
  ['apps/muninn/src/main.rs', ['backend', 'muninn_c1']],
  ['third_party/candle-core/src/lib.rs', ['backend', 'muninn_c1']],
  ['dev/muninn/fixtures/artifact-lock.json', ['muninn_c1']],
  ['docs/muninn/specs/tck-baseline.csv', ['docs', 'muninn_c1']],
  ['docs/muninn/reference-tck.md', ['docs']],
  ['.agents/rpi/goal/muninn-functional-parity/attempt68-bundle-verify.jsonl',
    ['docs', 'muninn_c1']],
  ['.github/workflows/ci.yml', ['github', 'muninn_c1']],
  ['apps/rook/src/main.rs', ['backend']],
  ['.github/ci-quality-policy.json', ['github']],
  ['.config/nextest.toml', ['backend']],
  ['.cargo/config.toml', ['backend']],
  // The whole package includes the dashboard: extra backend checks are accepted.
  ['apps/rook/resources/js/app.ts', ['frontend', 'backend']],
  ['apps/huginn/src/main.rs', ['backend']],
  ['crates/rook-core/src/lib.rs', ['backend']],
  ['Dockerfile.dev', ['docker']],
  ['apps/rook/Dockerfile', ['backend', 'docker']],
  ['dev/Dockerfile.runtime', ['docker']],
  ['new/directory/Dockerfile.ci', ['docker']],
  ['dev/e2e/run-api-keys-e2e.sh', ['docker']],
  ['apps/rook/e2e/login.spec.ts', ['frontend', 'docker']],
  ['docs/development.md', ['docs']],
  ['.agents/contexts/dashboard.md', ['docs']],
];

it('classifies the exact merge-group commit range', () => {
  const changes = jobBlock('changes');
  assert.match(changes, /BASE: \$\{\{ github\.event\.merge_group\.base_sha \|\|/);
  assert.match(changes, /HEAD: \$\{\{ github\.event\.merge_group\.head_sha \|\| github\.sha \}\}/);
});

it('covers the whole Rook package without listing directories', () => {
  const filters = JSON.parse(
      fs.readFileSync(path.join(__dirname, '../ci-path-filters.json'), 'utf8'));
  // Dorny uses picomatch with dot:true; this pattern also covers hidden paths.
  // matchesGlob is not used for hidden paths because Node applies different semantics.
  assert.ok(filters.backend.includes('apps/rook/**'));
});

for (const [file, expected] of routeCases) {
  it(`routes ${file} to its checks`, () => {
    const filters = JSON.parse(
        fs.readFileSync(path.join(__dirname, '../ci-path-filters.json'),
            'utf8'));
    assert.deepEqual(Object.keys(filters).sort(), [...categories].sort());
    for (const category of expected) {
      assert.ok(
          filters[category].some((pattern) => path.matchesGlob(file, pattern)),
          `${file} → ${category}`);
    }
    const selected = Object.fromEntries(categories.map((key) => [key, String(
        filters[key].some((pattern) => path.matchesGlob(file, pattern)))]));
    if (file === 'docs/development.md') {
      for (const key of
          ['backend', 'frontend', 'website', 'docker', 'github']) {
        assert.equal(
            selected[key], 'false');
      }
    }
    selected.docs_only = String(file === 'docs/development.md');
    for (const eventName of ['push', 'pull_request', 'merge_group']) {
      for (const id of
          ['doctor', 'build-dashboard', 'fmt', 'markdown', 'test-labeler',
            'clippy', 'check', 'test', 'test-muninn-c1', 'test-frontend',
            'test-website', 'coverage',
            'test-e2e', 'build-targets', 'build-windows', 'rook-image', 'doc', 'audit', 'trivy-fs',
            'semgrep-pr', 'sonar']) {
        const applicable = condition(id, selected, eventName);
        const outcome = evaluateRequiredChecks({
          eventName,
          sonarTokenPresent: true,
          changes: selected,
          results: {[id]: 'skipped'},
        });
        assert.equal(outcome.errors.some(
                (error) => error === `${id}: expected success, got skipped`),
            applicable, `${eventName}: filtros → ${id} → Required`);
      }
    }
    if (selected.frontend === 'true') {
      assert.equal(
          condition('trivy-fs', selected), true);
    }
  });
}

it('uses the filters tested by the detector', () => {
  assert.match(jobBlock('changes'),
      /filters:\s*\.github\/ci-path-filters\.json\s*$/m);
  for (const category of categories) {
    const output = jobBlock('changes').split('\n').find(
        (line) => line.startsWith(`      ${category}:`));
    assert.ok(output?.endsWith(`steps.filter.outputs.${category} }}`));
    assert.ok(jobBlock('required').includes(
        `CHANGES_${category.toUpperCase()}: \${{ needs.changes.outputs.${category} }}`));
  }
});

it('omits Sonar and its coverage producers only for confirmed documentation PRs',
    () => {
      const selected = Object.fromEntries(
          categories.map((key) => [key, 'false']));
      for (const id of
          ['sonar', 'build-dashboard', 'coverage', 'test-frontend']) {
        assert.equal(
            condition(id, {...selected, docs: 'true', docs_only: 'true'}),
            false);
        assert.equal(
            condition(id, {...selected, docs: 'true', docs_only: 'false'}),
            true);
        assert.equal(
            condition(id, {...selected, github: 'true', docs_only: 'true'}),
            true);
      }
      assert.match(jobBlock('changes'),
          /docs_only:.*steps\.affected\.outputs\.mode == 'docs-only'/);
      assert.match(jobBlock('required'),
          /CHANGES_DOCS_ONLY:.*needs\.changes\.outputs\.docs_only/);
    });

it('validates SONAR_TOKEN before running PR actions and has no exceptions',
    () => {
      const sonar = jobBlock('sonar');
      const validation = sonar.match(
          /^        run: \|\n((?:          .*\n)+)/m)?.[1];
      assert.ok(validation);
      assert.ok(sonar.indexOf('run: |') < sonar.indexOf('uses:'),
          'validation before PR actions and code');
      assert.match(validation, /if \[ -z "\$SONAR_TOKEN" \]; then/);
      assert.match(validation, /exit 1/);
      assert.doesNotMatch(sonar, /sonar_exempt|continue-on-error:/);
    });

it('imports Rust, dashboard and website LCOV without running tests in the scanner',
    () => {
      const sonar = jobBlock('sonar');
      assert.match(sonar, /^    timeout-minutes: 15\s*$/m);
      assert.doesNotMatch(sonar, /-Dsonar\.qualitygate\.wait=true/,
          'quality gate wait removed so SonarCloud does not block CI');
      assert.match(sonar, /-Dsonar\.qualitygate\.timeout=300/);
      assert.doesNotMatch(sonar, /vitest|cargo llvm-cov|pnpm install/);
      assert.match(sonar, /needs: \[ changes, coverage, test-frontend \]/);
      assert.match(sonar, /name: coverage-sonar-rust/);
      assert.match(sonar, /name: coverage-frontend/);
      assert.match(sonar, /name: coverage-website/);
      assert.match(jobBlock('test-frontend'), /pnpm run test:coverage/);
      assert.match(jobBlock('test-frontend'), /name: coverage-website/);
      assert.match(sonar,
          /LCOV_SOURCE_ROOT=apps\/website node \.github\/scripts\/ci-lcov\.cjs apps\/website\/coverage\/lcov\.info/);
      assert.match(sonar,
          /ci-lcov\.cjs coverage\/rust-lcov\.info apps\/rook\/coverage\/lcov\.info/);
      const scan = sonar.slice(sonar.indexOf('      - name: SonarQube Scan'));
      assert.doesNotMatch(scan, /^        if:/m);
      assert.doesNotMatch(workflow, /pull_request_target/);
      assert.match(sonar, /permissions:\n      contents: read/);
    });

it('keeps the Rust threshold and includes the Muninn product packages', () => {
  const coverage = jobBlock('coverage');
  assert.match(coverage, /cargo llvm-cov clean --workspace/);
  assert.match(coverage,
      /cargo llvm-cov --workspace --all-features --exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn --exclude huginn --no-report/);
  assert.match(coverage,
      /cargo llvm-cov -p muninn-providers -p muninn --no-report/);
  assert.match(coverage,
      /cargo llvm-cov report --fail-under-lines 82 --lcov --output-path lcov\.info/);
  assert.match(coverage,
      /cargo llvm-cov -p huginn --all-targets --all-features --no-report -- --test-threads=1/);
  assert.match(coverage,
      /cargo llvm-cov report --lcov --output-path coverage\/rust-lcov\.info/);
});

it('includes isolated Neo4j preference atomic tests in the 82% Rust coverage profile',
    () => {
      const coverage = jobBlock('coverage');
      assert.match(coverage,
          /^    container:\n      image: node:24-bookworm\s*$/m);
      assert.match(coverage,
          /neo4j:5\.26-community@sha256:414adfe41c6ff32abb752be37f265c77607c166cab298f65a917fc4f05776218/);
      assert.match(coverage, /tmpfs \/data:rw,noexec,nosuid,size=1g/);
      assert.match(coverage, /tmpfs \/logs:rw,noexec,nosuid,size=256m/);
      assert.doesNotMatch(coverage, /^\s+ports:/m);
      assert.match(coverage,
          /NEO4J_AUTH: neo4j\/\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}/);
      assert.match(coverage, /MUNINN_FIXTURE_URI: bolt:\/\/neo4j:7687/);
      assert.match(coverage,
          /MUNINN_FIXTURE_PASSWORD: \$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}-coverage/);

      const readiness = namedStep('coverage',
          'Wait for Neo4j readiness and verify authentication');
      assert.match(readiness, /curl --silent --show-error --fail-with-body/);
      assert.match(readiness, /neo4j:7474\/db\/neo4j\/tx\/commit/);
      assert.match(readiness, /jq -e '\.errors \| length == 0'/);

      const generate = namedStep('coverage', 'Generate coverage report');
      assert.ok(generate.includes(
          'cargo llvm-cov -p muninn-providers -p muninn --no-report'));
      assert.doesNotMatch(generate, /--workspace[^\\n]*--include-ignored/,
          'do not enable ignored tests workspace-wide');
      assert.match(generate, /cargo llvm-cov report --fail-under-lines 82/);

      assert.doesNotMatch(jobBlock('sonar'), /cargo llvm-cov|include-ignored/);
    });

it('retains Rust LCOV after a failed gate and prints totals before enforcing the threshold',
    () => {
      const coverage = jobBlock('coverage');
      const summary = 'cargo llvm-cov report | tee -a "$GITHUB_STEP_SUMMARY"';
      const gate = 'cargo llvm-cov report --fail-under-lines 82 --lcov --output-path lcov.info';
      assert.ok(coverage.includes(summary),
          'print existing profile totals without rerunning tests');
      assert.ok(coverage.indexOf(summary) < coverage.indexOf(gate));
      const retain = coverage.slice(coverage.indexOf(
              '      - name: Retain Rust coverage report artifact'),
          coverage.indexOf('      - name: Upload coverage to Codecov'));
      assert.match(retain,
          /if: \$\{\{ always\(\) && hashFiles\('lcov\.info'\) != '' \}\}/);
      assert.match(retain,
          /uses: actions\/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7\.0\.2/);
      assert.match(retain, /name: coverage-rust\n/);
      assert.match(retain, /path: lcov\.info\n/);
      assert.match(retain, /retention-days: 7/);
      const generate = coverage.slice(
          coverage.indexOf('      - name: Generate coverage report'),
          coverage.indexOf(
              '      - name: Retain Rust coverage report artifact'));
      assert.doesNotMatch(generate, /continue-on-error|\|\| true|set \+e/);
      assert.equal((generate.match(/cargo llvm-cov --workspace/g) || []).length,
          1);
      const standardProviderRuns = generate.split('\n')
          .filter(line => line.trim() ===
            'cargo llvm-cov -p muninn-providers -p muninn --no-report').length;
      assert.equal(standardProviderRuns, 1);
    });

it('Gitleaks has the full history without persisting credentials', () => {
  const gitleaks = jobBlock('gitleaks-pr');
  assert.match(gitleaks, /fetch-depth: 0\s*\n\s*persist-credentials: false/);
  assert.match(gitleaks,
      /BASE_SHA: \$\{\{ github\.event\.merge_group\.base_sha \|\| github\.event\.pull_request\.base\.sha \}\}/);
  assert.match(gitleaks,
      /HEAD_SHA: \$\{\{ github\.event\.merge_group\.head_sha \|\| github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
  assert.doesNotMatch(gitleaks, /--all -n 50|fetch-depth: 50/);
});

it('Gitleaks scans the event range or all history when the boundary is unknown', () => {
  const gitleaks = jobBlock('gitleaks-pr');
  assert.match(gitleaks,
      /PUSH_BEFORE_SHA: \$\{\{ github\.event\.before \}\}/);
  const scan = gitleaks.match(
      /^      - name: Analyze commit history\n([\s\S]*?)(?=^      - )/m)?.[1];
  const script = scan?.match(
      /^        run: \|\n((?:          .*\n)+)/m)?.[1];
  assert.ok(script);
  assert.doesNotMatch(script, /\bgit (?:fetch|push|pull)\b|curl|wget/);
  assert.match(script, /LOG_OPTS="--all"/);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gitleaks-ci-'));
  try {
    const git = (...args) => execFileSync('git', args,
        {cwd: dir, stdio: 'pipe'})
        .toString().trim();
    git('init', '-q');
    // Never inherit the developer's global signing configuration. A test
    // repository must commit without a passphrase prompt.
    git('-c', 'commit.gpgsign=false', '-c', 'user.name=CI Test',
        '-c', 'user.email=ci@example.invalid',
        'commit', '--allow-empty', '-qm', 'base');
    const base = git('rev-parse', 'HEAD');
    git('-c', 'commit.gpgsign=false', '-c', 'user.name=CI Test',
        '-c', 'user.email=ci@example.invalid',
        'commit', '--allow-empty', '-qm', 'middle');
    git('-c', 'commit.gpgsign=false', '-c', 'user.name=CI Test',
        '-c', 'user.email=ci@example.invalid',
        'commit', '--allow-empty', '-qm', 'head');
    const head = git('rev-parse', 'HEAD');
    const argsFile = path.join(dir, 'gitleaks-args');
    fs.writeFileSync(path.join(dir, 'gitleaks'),
        '#!/bin/sh\nprintf "%s\\n" "$@" > "$GITLEAKS_ARGS_FILE"\n',
        {mode: 0o755});

    const run = (event, before, baseSha = base, headSha = head) => {
      fs.rmSync(argsFile, {force: true});
      const result = spawnSync('bash',
          ['-e', '-o', 'pipefail', '-s'], {
            cwd: dir,
            input: script,
            env: {
              ...process.env,
              PATH: `${dir}:${process.env.PATH}`,
              GITHUB_EVENT_NAME: event,
              PUSH_BEFORE_SHA: before,
              BASE_SHA: baseSha,
              HEAD_SHA: headSha,
              GITLEAKS_ARGS_FILE: argsFile
            },
            encoding: 'utf8',
          });
      return {
        result, args: fs.existsSync(argsFile) ?
            fs.readFileSync(argsFile, 'utf8').trim().split('\n') : null
      };
    };
    const push = run('push', base);
    assert.equal(push.result.status, 0, push.result.stderr);
    assert.ok(push.args.includes(`--log-opts=${base}..${head}`));
    assert.ok(push.args.includes('--redact=100'));
    for (const before of ['0'.repeat(40), '']) {
      const initialPush = run('push', before);
      assert.equal(initialPush.result.status, 0, initialPush.result.stderr);
      assert.ok(initialPush.args.includes('--log-opts=--all'));
    }
    const unavailablePush = run('push', '1'.repeat(40));
    assert.equal(unavailablePush.result.status, 0,
        unavailablePush.result.stderr);
    assert.ok(unavailablePush.args.includes('--log-opts=--all'));
    const scheduled = run('schedule', '');
    assert.equal(scheduled.result.status, 0, scheduled.result.stderr);
    assert.ok(scheduled.args.includes(`--log-opts=${head}^..${head}`));
    const group = run('merge_group', '', base, head);
    assert.equal(group.result.status, 0, group.result.stderr);
    assert.ok(group.args.includes(`--log-opts=${base}..${head}`));
    const pr = run('pull_request', base);
    assert.equal(pr.result.status, 0, pr.result.stderr);
    for (const arg of [`--log-opts=${base}..${head}`, '--redact=100',
      '--config', '.gitleaks.toml', '--report-format', 'sarif',
      '--exit-code', '1']) {
      assert.ok(pr.args.includes(arg), `missing ${arg}`);
    }
    for (const [event, before, baseSha, headSha] of [
      ['merge_group', '', 'missing', head],
      ['merge_group', '', base, 'missing'],
      ['pull_request', base, 'missing', head],
      ['pull_request', base, base, 'missing'],
      ['push', '1'.repeat(40), base, 'missing']
    ]) {
      const invalid = run(event, before, baseSha, headSha);
      assert.notEqual(invalid.result.status, 0);
      assert.equal(invalid.args, null);
    }
  } finally {
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

it('publishes Gitleaks SARIF only for pull request scans', () => {
  const upload = namedStep('gitleaks-pr', 'Upload Gitleaks SARIF');
  assert.match(upload,
      /if: always\(\) && github\.event_name == 'pull_request' && hashFiles\('reports\/gitleaks\/gitleaks-pr\.sarif'\) != ''/);
  assert.match(upload, /category: gitleaks-pr/);
});

it('fails CI if classifier runner outputs cannot be produced', () => {
  const classifier = namedStep('changes', 'Calculate affected crates');
  assert.doesNotMatch(classifier, /continue-on-error:/);
  assert.match(classifier, /ci-affected-crates\.cjs/);
  const bazel = fs.readFileSync(path.join(__dirname, '../workflows/bazel.yml'),
      'utf8');
  const affected = bazel.split(/\n      - /)
      .find((step) => step.includes('ci-affected-crates.cjs'));
  assert.ok(affected);
  assert.match(affected, /^        id: affected$/m);
  assert.doesNotMatch(affected, /continue-on-error:/);
  assert.match(bazel, /steps\.affected\.outputs\.mode/);
});

it('pins the Semgrep toolchain instead of inheriting the runner Python', () => {
  const scan = jobBlock('semgrep-pr');
  assert.match(scan,
      pinnedAction('actions/setup-python', '\\d+\\.\\d+\\.\\d+'));
  assert.match(scan, /python-version: '3\.11'/);
  assert.match(scan,
      /run: python -m pip install semgrep==1\.126\.0 'setuptools<81'/);
  assert.doesNotMatch(scan, /^        run: pip install semgrep/m);

  const deep = fs.readFileSync(
      path.join(__dirname, '../workflows/security-deep.yml'), 'utf8');
  const full = deep.match(
      /^  semgrep-full:\n([\s\S]*?)(?=^  [\w-]+:|$(?![\s\S]))/m)?.[1];
  assert.ok(full, 'job semgrep-full');
  assert.match(full,
      pinnedAction('actions/setup-python', '\\d+\\.\\d+\\.\\d+'));
  assert.match(full, /python-version: '3\.11'/);
  assert.match(full,
      /run: python -m pip install semgrep==1\.126\.0 'setuptools<81'/);
  assert.doesNotMatch(full, /^        run: pip install semgrep/m);
});

it('keeps the Semgrep interpreter aligned across the workflow, the shared ' +
    'step and Renovate', () => {
  const script = fs.readFileSync(
      path.join(__dirname, '../../dev/ci/steps/semgrep.sh'), 'utf8');
  const local = script.match(/--python (\d+\.\d+)/)?.[1];
  assert.ok(local, 'dev/ci/steps/semgrep.sh pins the interpreter');

  const deep = fs.readFileSync(
      path.join(__dirname, '../workflows/security-deep.yml'), 'utf8');
  const full = deep.match(
      /^  semgrep-full:\n([\s\S]*?)(?=^  [\w-]+:|$(?![\s\S]))/m)?.[1];
  assert.ok(full, 'job semgrep-full');
  for (const source of [jobBlock('semgrep-pr'), full]) {
    const version = source.match(/python-version: '(\d+\.\d+)'/)?.[1];
    assert.equal(version, local,
        'the workflow pins the same interpreter as the local recipe');
  }

  const renovate = JSON.parse(fs.readFileSync(
      path.join(__dirname, '../../renovate.json'), 'utf8'));
  const rule = (renovate.packageRules ?? []).find((entry) =>
      entry.matchDatasources?.includes('python-version'));
  assert.ok(rule, 'renovate.json must block python-version updates');
  assert.equal(rule.enabled, false);
});

it('authenticates Semgrep except on the combined queue ref', () => {
  const scan = jobBlock('semgrep-pr');
  for (const name of ['Check exact path exceptions and scanner controls',
    'Run Semgrep SAST scan']) {
    const step = scan.match(
        new RegExp(`^      - name: ${name}\\n([\\s\\S]*?)(?=^      - )`,
            'm'))?.[1];
    assert.ok(step, name);
    assert.match(step,
        /SEMGREP_APP_TOKEN: \$\{\{ github\.event_name != 'merge_group' && secrets\.SEMGREP_APP_TOKEN \|\| '' \}\}/);
  }
});

it('always runs the CI tests and requires their real result', () => {
  const contract = jobBlock('ci-contract');
  assert.match(contract, /^    if: always\(\)\s*$/m);
  assert.doesNotMatch(contract, /^    needs:/m);
  assert.match(contract,
      /run: node --test \.github\/scripts\/ci-\*\.test\.cjs\s*$/m);
  assert.doesNotMatch(contract, /continue-on-error:/);
  assert.match(jobBlock('required'), /^      - ci-contract\s*$/m);
  assert.match(jobBlock('required'),
      /RESULT_CI_CONTRACT: \$\{\{ needs\.ci-contract\.result \}\}/);
  assert.doesNotMatch(jobBlock('required'), /continue-on-error:/);
});

it('combines default providers and app coverage in the same 82% Rust gate',
    () => {
      const coverage = jobBlock('coverage');
      assert.match(coverage, /cargo llvm-cov clean --workspace/);
      assert.match(coverage,
          /cargo llvm-cov --workspace --all-features --exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn/);
      assert.match(coverage,
          /cargo llvm-cov -p muninn-providers -p muninn --no-report/);
      assert.match(coverage, /cargo llvm-cov report[^\n]*--lcov/);
      assert.doesNotMatch(coverage, /cargo llvm-cov report[^\n]*--exclude/);
      assert.match(coverage,
          /cargo llvm-cov report --fail-under-lines 82 --lcov/);
    });

it('runs Muninn with default features in addition to the opt-in C1 gate',
    () => {
      const command = /cargo test --locked -p muninn-providers -p muninn/;
      assert.match(jobBlock('test'), command);
      assert.match(jobBlock('test-multi'), command);
    });

it('keeps Windows test suites in separate steps to preserve exit status', () => {
  const rook = namedStep('test-multi', 'Run Windows tests');
  assert.match(rook, /cargo test --workspace --all-features/);
  assert.doesNotMatch(rook, /cargo test --locked -p muninn-providers -p muninn/);

  const muninn = namedStep('test-multi', 'Run Windows Muninn tests');
  assert.match(muninn, /cargo test --locked -p muninn-providers -p muninn/);
});

it('validates Rook release targets and both native Linux product images on pull requests',
    () => {
      const linux = jobBlock('build-targets');
      const windows = jobBlock('build-windows');
      const container = jobBlock('rook-image');

      for (const block of [linux, windows, container]) {
        assert.match(block, /github\.event_name == 'pull_request'/);
        assert.match(block, /github\.event_name == 'merge_group'/);
        assert.match(block, /needs\.changes\.outputs\.backend == 'true'/);
      }
      assert.match(linux, /runs-on: ubuntu-latest/);
      assert.match(linux,
          /cargo build --locked -p rook --release --target \$\{\{ matrix\.target \}\}/);
      assert.match(windows, /runs-on: windows-latest/);
      assert.match(windows,
          /cargo build --locked -p rook --release --target \$\{\{ matrix\.target \}\}/);
      assert.match(windows, /Verify x86_64 Windows binary starts/);

      assert.match(container, /name: Build and smoke-test Rook container/);
      assert.match(container, /os: ubuntu-22\.04\s+target: x86_64-unknown-linux-gnu/);
      assert.match(container, /os: ubuntu-22\.04-arm\s+target: aarch64-unknown-linux-gnu/);
      assert.match(container, /apps\/rook\/Dockerfile/);
      assert.match(container, /smoke-rook-container\.sh/);
      const smoke = fs.readFileSync(path.join(__dirname, 'smoke-rook-container.sh'), 'utf8');
      assert.match(smoke, /linux\/\$arch/);
      assert.match(smoke, /http:\/\/127\.0\.0\.1:3773\/health/);
      assert.match(smoke, /http:\/\/127\.0\.0\.1:3773\/dashboard\//);
      assert.match(smoke, /http:\/\/127\.0\.0\.1:3773\/api\/ci-unknown/);

      const linuxRelease = yamlBlock(releaseWorkflow,
          /^          - target: x86_64-unknown-linux-gnu$/m);
      assert.match(linuxRelease, /os: ubuntu-22\.04/);

      const required = jobBlock('required');
      for (const id of ['build-targets', 'build-windows', 'rook-image']) {
        assert.match(required, new RegExp(`^      - ${id}$`, 'm'));
        assert.match(required,
            new RegExp(`RESULT_${id.replaceAll('-', '_').toUpperCase()}: \\$\\{\\{ needs\\.${id}\\.result \\}\\}`));
      }
    });

it('runs the Rook regression tests and strict Clippy on the native Windows PR runner',
    () => {
      const windows = jobBlock('build-windows');
      const tests = yamlBlock(windows, /^      - name: Run Rook Windows regression tests$/m);
      const clippy = yamlBlock(windows, /^      - name: Lint the Rook provider integration test on Windows$/m);
      const onlyOnNativePr =
          /if: \(github\.event_name == 'pull_request' \|\| github\.event_name == 'merge_group'\) && matrix\.target == 'x86_64-pc-windows-msvc'/;
      assert.match(tests, onlyOnNativePr);
      assert.match(clippy, onlyOnNativePr);
      assert.match(tests, /cargo test --locked -p rook --test cli_commands --test laravel_providers/);
      assert.match(clippy,
          /cargo clippy --locked -p rook --test laravel_providers --test laravel_gateway -- -D warnings/);
    });

it('filters the C1 job by its own materials, uses cache and cancels stale PR runs only',
    () => {
      const c1 = jobBlock('test-muninn-c1');
      assert.match(c1, /^    runs-on: macos-15$/m);
      assert.match(c1, /needs: \[\s*changes\s*\]/);
      assert.match(c1, /needs\.changes\.outputs\.muninn_c1 == 'true'/);
      assert.match(c1, /timeout-minutes: 45/);
      assert.match(c1, /concurrency:/);
      assert.match(c1,
          /cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/);
      assert.doesNotMatch(c1, /cancel-in-progress: true/);
      assert.match(c1, /Swatinem\/rust-cache@/);
      assert.match(c1,
          /cargo test --locked -p muninn-c1-exporter --features cpu-f32 --target aarch64-apple-darwin/);
      assert.match(c1,
          /cargo test --locked -p muninn-providers -p muninn --features minilm-cpu --target aarch64-apple-darwin/);
      assert.match(c1, /permissions:\n      contents: read/);
      assert.match(c1, /actions\/checkout@[^\n]+\n\s+with:\n\s+fetch-depth: 0(?:[^\n]*)\n\s+persist-credentials: false/);
      assert.match(c1, /python3 -m unittest discover -s dev\/muninn\/tests -p 'test_minilm_security_v2_requirements\.py'/);
      assert.doesNotMatch(c1, /-p 'test_minilm_c0_fixture\.py'/);
      assert.match(jobBlock('changes'),
          /muninn_c1: \$\{\{ steps\.filter\.outputs\.muninn_c1 \}\}/);
    });

it('attests only on protected main after the C1 test and limits permissions to the privileged job',
    () => {
      const attest = jobBlock('attest-muninn-c1');
      assert.match(attest, /needs: \[\s*changes,\s*test-muninn-c1\s*\]/);
      assert.match(attest, /github\.event_name == 'push'/);
      assert.match(attest, /github\.ref == 'refs\/heads\/main'/);
      assert.match(attest, /github\.ref_protected == true/);
      assert.match(attest, /needs\.changes\.outputs\.muninn_c1 == 'true'/);
      assert.match(attest,
          /permissions:\n      contents: read\n      id-token: write\n      attestations: write/);
      const c1Test = jobBlock('test-muninn-c1');
      assert.match(c1Test, /permissions:\n      contents: read/);
      assert.doesNotMatch(c1Test, /id-token: write|attestations: write/);
      assert.doesNotMatch(jobBlock('required'),
          /^      - attest-muninn-c1\s*$/m);
    });

it('requires Huginn Seatbelt enforcement on macOS PRs without filtering tests',
    () => {
      const seatbelt = jobBlock('test-huginn-seatbelt');
      // Seatbelt enforcement does not depend on the CPU architecture, and the
      // arm64 hosted pool repeatedly abandoned queued jobs for lack of capacity.
      assert.match(seatbelt, /^    runs-on: macos-15-intel$/m);
      assert.match(seatbelt, /needs\.changes\.outputs\.backend == 'true'/);
      assert.match(seatbelt, /needs\.changes\.outputs\.github == 'true'/);
      assert.match(seatbelt, /test "\$RUNNER_OS" = "macOS"/);
      assert.match(seatbelt, /sw_vers/);
      assert.match(seatbelt, /test -x \/usr\/bin\/sandbox-exec/);
      assert.match(seatbelt,
          /cargo test -p huginn-runtime 2>&1 \| tee huginn-runtime-tests\.log/);
      for (const requiredTest of [
        'run_shell_can_read_and_write_inside_workspace',
        'run_shell_timeout_terminates_descendant_holding_output_pipes',
        'run_shell_cancellation_terminates_descendant_holding_output_pipes',
        'run_shell_cannot_read_external_marker_after_changing_cwd',
        'run_shell_cannot_read_marker_outside_workspace',
        'run_shell_seatbelt_denies_tcp_connect_after_host_control_succeeds',
        'run_shell_seatbelt_denies_udp_datagram_after_host_control_succeeds',
        'run_shell_seatbelt_denies_unix_socket_connect_after_host_control_succeeds',
      ]) {
        assert.ok(seatbelt.includes(requiredTest),
            `required test ${requiredTest}`);
      }
      assert.doesNotMatch(seatbelt, /--(?:skip|exact|ignored)|-- .*seatbelt/);
      assert.match(jobBlock('required'), /^      - test-huginn-seatbelt\s*$/m);
      assert.match(jobBlock('required'),
          /RESULT_TEST_HUGINN_SEATBELT: \$\{\{ needs\.test-huginn-seatbelt\.result \}\}/);
    });

it('keeps runner allocation retries out of the workflows themselves', () => {
  // A job cancelled because no hosted runner acquired it stays in the PR
  // rollup for the whole run attempt, even when a later job with the same
  // name succeeds. Only a new run attempt supersedes it, so retries happen
  // through the runner allocation re-run workflow instead.
  for (const [name, text] of [['ci', workflow], ['tooling', toolingWorkflow]]) {
    assert.doesNotMatch(text, /ci-runner-allocation-retry|runner-retry-check/,
        `${name} has no in-run allocation retry`);
  }
  assert.doesNotMatch(toolingWorkflow, /macos-latest/,
      'Tooling avoids the arm64 pool: it checks OS portability only');
  assert.doesNotMatch(workflow, /macos-latest/,
      'CI avoids macos-latest: non-ARM64 jobs use macos-15-intel and ARM64 jobs pin macos-15');
  assert.doesNotMatch(workflow, /test-huginn-seatbelt-(?:retry|result)/);
  assert.equal(workflow.match(/^    name: Test Huginn Seatbelt \(macOS\)$/gm).length, 1);
});

it('serializes push CI runs per branch and re-homes non-ARM64 macOS jobs to macos-15-intel',
    () => {
      const concurrency = yamlBlock(workflow, /^concurrency:$/m);
      assert.ok(concurrency, 'workflow-level concurrency block');
      assert.match(concurrency,
          /group: ci-\$\{\{ github\.event_name == 'pull_request' && github\.event\.pull_request\.number \|\| github\.ref \}\}/);
      assert.doesNotMatch(concurrency, /github\.run_id/);
      assert.match(concurrency,
          /cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/);

      const darwin = jobBlock('build-darwin');
      assert.match(darwin, /^    runs-on: macos-15-intel$/m);
      assert.doesNotMatch(darwin, /^    strategy:/m);
      assert.match(darwin, /targets: x86_64-apple-darwin,aarch64-apple-darwin/);
      assert.match(darwin, /Swatinem\/rust-cache@/);
      assert.match(darwin,
          /cargo build -p rook --release --target x86_64-apple-darwin/);
      assert.match(darwin,
          /cargo build -p rook --release --target aarch64-apple-darwin/);

      const multi = jobBlock('test-multi');
      assert.match(multi, /os: \[ macos-15-intel, windows-latest \]/);
      assert.doesNotMatch(multi, /macos-latest/);
    });

it('runs Tooling on every platform from one matrix', () => {
  const matrix = toolingJobBlock('matrix');
  assert.match(matrix, /name: Tooling \/ \$\{\{ matrix\.os \}\}/);
  assert.match(matrix, /os: \[ ubuntu-latest, windows-latest, macos-15-intel \]/);
  for (const check of [
    'just --list',
    'just help',
    'make help',
    'just kill-backend',
    'make kill-backend',
    'python3 -m unittest discover -s dev -p "test_*.py"',
    'python3 .github/scripts/check-repo-invariants.py',
    'node --test .github/scripts/ci-repo-invariants.test.cjs',
  ]) {
    assert.ok(matrix.includes(check), `Tooling matrix runs ${check}`);
  }
  assert.deepEqual(
      [...toolingWorkflow.matchAll(/^  ([\w-]+):$/gm)].map((match) => match[1])
          .filter((id) => !['push', 'pull_request', 'workflow_dispatch',
            'contents', 'group'].includes(id)),
      ['matrix']);
});

it('re-runs CI and Tooling only after a confirmed runner allocation abandonment',
    () => {
      const rerun = rerunWorkflow;
      assert.match(rerun,
          /workflow_run:\n    workflows: \[ "CI", "Tooling & Portability" \]\n    types: \[ completed \]/);
      assert.match(rerun, /^permissions: \{\}$/m);
      assert.match(rerun,
          /if: github\.event\.workflow_run\.conclusion == 'failure'/);
      assert.match(rerun,
          /permissions:\n      actions: write\n      checks: read\n      contents: read/);
      assert.doesNotMatch(rerun, /(?:contents|checks|statuses|pull-requests|id-token): write/);
      // Only trusted default-branch code runs here; never the run's head.
      assert.doesNotMatch(rerun, /head_sha|head_branch|ref:/);
      assert.match(rerun, /persist-credentials: false/);
      assert.match(rerun, /RUN_ID: \$\{\{ github\.event\.workflow_run\.id \}\}/);
      assert.match(rerun,
          /RUN_ATTEMPT: \$\{\{ github\.event\.workflow_run\.run_attempt \}\}/);
      assert.match(rerun, /MAX_ATTEMPTS: '3'/);
      assert.match(rerun, /AGGREGATE_JOBS: CI \/ Required/);
      assert.match(rerun, /run: node \.github\/scripts\/ci-runner-allocation-rerun\.cjs/);
      assert.doesNotMatch(rerun, /\$\{\{[^}]*\}\}[^\n]*\n?\s*run:|run: [^\n]*\$\{\{/);
    });


it('scopes the Gitleaks exception for the GM-05 fixture to its file and value',
    () => {
      const {globalSection, rules} = gitleaksRules(gitleaksConfig);
      const generic = rules.find((rule) => rule.id === 'generic_secret');
      assert.ok(generic, 'generic_secret rule present');

      const scoped = generic.allowlists.filter(
          (section) => section.includes('dev/muninn'));
      assert.ok(scoped.length >= 1,
          'at least one rule allowlist mentions dev/muninn');
      const block = scoped[0];
      assert.ok(block.includes('condition = "AND"'),
          'AND condition to scope the match');
      assert.ok(block.includes('regexTarget = "match"'),
          'the target is the full match');
      assert.ok(
          block.includes(
              `paths = ['''^dev/muninn/tests/test_gm05_build\\.py$''']`),
          'exact path of the GM-05 test',
      );
      assert.ok(
          block.includes(
              `regexes = ['''(?i)^token\\s*=\\s*"synthetic-test-value$''']`),
          'exact value of the synthetic token',
      );
      assert.doesNotMatch(block, /condition = "OR"/);

      for (const rule of
          rules.filter((candidate) => candidate.id !== 'generic_secret')) {
        assert.ok(
            !rule.allowlists.some(
                (section) => section.includes('dev/muninn') || section.includes(
                    'synthetic-test-value')),
            `rule ${rule.id} declares no exceptions for the GM-05 fixture`,
        );
      }

      assert.doesNotMatch(globalSection, /synthetic-test-value/,
          'no global allowlist for the GM-05 synthetic token value');
    });

it('scopes Laravel migration fixtures to exact files and synthetic values',
    () => {
      const {globalSection, rules} = gitleaksRules(gitleaksConfig);
      const fixtures = [
        {
          rule: 'generic_api_key',
          path: String.raw`^apps/rook/e2e/laravel-providers\.spec\.ts$`,
          values: ['synthetic-browser-key-valid', 'synthetic-browser-key-invalid'],
        },
        {
          rule: 'generic_api_key',
          path: String.raw`^apps/rook/dashboard/e2e/laravel-providers\.spec\.ts$`,
          values: ['synthetic-browser-key-valid', 'synthetic-browser-key-invalid'],
        },
        {
          rule: 'generic_api_key',
          path: String.raw`^apps/rook/tests/laravel_gateway\.rs$`,
          values: [
            'synthetic-s04-upstream-key',
            'synthetic-s06-upstream-key',
            'synthetic-playground-key',
          ],
        },
        {
          rule: 'generic_api_key',
          path: String.raw`^dev/rook/capture_gateway\.py$`,
          values: ['rook-parity-provider-key'],
        },
        {
          rule: 'generic_api_key',
          path: String.raw`^dev/rook/test_capture_gateway\.py$`,
          values: ['synthetic-parent-secret'],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/e2e/laravel-s06\.spec\.ts$`,
          values: ['synthetic-csrf-token'],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/dashboard/e2e/laravel-s06\.spec\.ts$`,
          values: ['synthetic-csrf-token'],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/dashboard/src/stores/auth\.spec\.ts$`,
          patterns: [
            String.raw`(?i)^password\s*:\s*['"]test-fixture-password$`,
            String.raw`(?i)^token\s*:\s*['"]rk-setup-token-from-logs$`,
          ],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/dashboard/src/lib/api\.spec\.ts$`,
          patterns: [
            String.raw`(?i)^password\s*:\s*['"]test-fixture-password$`,
            String.raw`(?i)^token\s*:\s*['"]csrf-from-login-body$`,
          ],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/tests/laravel_gateway\.rs$`,
          values: ['Strong-Test-Password-123'],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^apps/rook/tests/laravel_oauth\.rs$`,
          values: [
            'synthetic-s05-client-secret',
            'synthetic-s05-access-token',
            'synthetic-s05-refresh-token',
            'synthetic-s05-refresh-before-refresh',
            'synthetic-s05-access-after-refresh',
            'synthetic-s05-refresh-after-refresh',
          ],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^dev/rook/capture_gateway\.py$`,
          values: ['rook-parity-setup-token', 'Rook-Parity-Admin-2026'],
        },
        {
          rule: 'generic_secret',
          path: String.raw`^dev/rook/test_capture_gateway\.py$`,
          values: ['synthetic-parent-secret'],
        },
      ];

      for (const fixture of fixtures) {
        const rule = rules.find((candidate) => candidate.id === fixture.rule);
        assert.ok(rule, `${fixture.rule} is present`);
        const blocks = rule.allowlists.filter((section) => section.includes(
            `paths = ['''${fixture.path}''']`));
        assert.equal(blocks.length, 1,
            `${fixture.rule} has one exact allowlist for ${fixture.path}`);
        const [block] = blocks;
        assert.match(block, /condition = "AND"/);
        assert.match(block, /regexTarget = "match"/);
        const regexes = block.slice(block.indexOf('regexes = ') +
            'regexes = '.length);
        const configuredPatterns = [...regexes.matchAll(/'''([\s\S]*?)'''/g)]
            .map((match) => match[1])
            .sort();
        const expectedPatterns = fixture.patterns ?? fixture.values.map(
            (value) => `^.*${value}$`);
        assert.deepEqual(
            configuredPatterns,
            expectedPatterns.sort(),
        );
      }

      assert.doesNotMatch(globalSection,
          /synthetic-browser-key|synthetic-s0[456]-|rook-parity-|synthetic-parent-secret|Strong-Test-Password/,
          'migration fixtures are not globally allowlisted');
    });

it('scopes the Seatbelt synthetic markers to their file and values', () => {
  const {globalSection, rules} = gitleaksRules(gitleaksConfig);
  const generic = rules.find((rule) => rule.id === 'generic_secret');
  assert.ok(generic, 'generic_secret rule present');

  const scoped = generic.allowlists.filter(
      (section) => section.includes('crates/huginn/runtime/src/tools'));
  assert.equal(scoped.length, 1, 'one scoped allowlist for tools.rs');
  const block = scoped[0];
  assert.ok(block.includes('condition = "AND"'),
      'AND condition to scope the match');
  assert.ok(block.includes('regexTarget = "match"'),
      'the target is the full match');
  assert.ok(
      block.includes(
          `paths = ['''^crates/huginn/runtime/src/tools\\.rs$''']`),
      'exact path of the tools module',
  );
  assert.ok(
      block.includes(
          `'''(?i)^secret\\s*=\\s*"(other-workspace-secret-value|credential-fixture-secret-not-real|external-fixture-secret|unassigned-temp-fixture-secret|cwd-does-not-expand-permissions|symlink-target-fixture-secret)$'''`),
      'only the synthetic markers of the denial tests',
  );
  assert.doesNotMatch(block, /condition = "OR"/);

  for (const rule of
      rules.filter((candidate) => candidate.id !== 'generic_secret')) {
    assert.ok(
        !rule.allowlists.some(
            (section) => section.includes('crates/huginn/runtime/src/tools')),
        `rule ${rule.id} declares no Seatbelt exceptions`,
    );
  }

  assert.doesNotMatch(globalSection, /crates\/huginn\/runtime\/src\/tools\.rs/,
      'no global allowlist for the Seatbelt fixtures');
});

it('connects every Required dependency to the runner without losing results',
    () => {
      const block = jobBlock('required');
      const needs = block.match(/^    needs:\n((?:      - [\w-]+\n)+)/m)?.[1];
      assert.ok(needs);
      const ids = [...needs.matchAll(/- ([\w-]+)/g)].map((match) => match[1]);
      const runner = fs.readFileSync(
          path.join(__dirname, 'ci-required-run.cjs'), 'utf8');
      for (const id of ids) {
        const key = id.replaceAll('-', '_').toUpperCase();
        assert.ok(block.includes(`RESULT_${key}: \${{ needs.${id}.result }}`),
            id);
        assert.ok(runner.includes(`'${key}'`), id);
      }
    });

function namedStep(id, name) {
  const step = jobBlock(id).match(
      new RegExp(
          `^      - name: ${name}\\n([\\s\\S]*?)(?=^      - |$(?![\\s\\S]))`,
          'm'));
  assert.ok(step, `${id}: step ${name}`);
  return step[1];
}

it('generates and uploads Rust JUnit results without losing doctests', () => {
  const nextestConfigPath = path.join(__dirname, '../../.config/nextest.toml');
  assert.ok(fs.existsSync(nextestConfigPath), 'Nextest CI profile present');
  const nextestConfig = fs.readFileSync(nextestConfigPath, 'utf8');
  assert.match(nextestConfig, /^\[profile\.ci\]$/m);
  assert.match(nextestConfig, /^\[profile\.ci\.junit\]$/m);
  assert.match(nextestConfig, /^path = "junit\.xml"$/m);

  const rust = jobBlock('test');
  assert.match(rust, /tool: nextest@0\.9\.151/);
  assert.match(rust,
      /cargo nextest run --workspace --all-features --profile ci/);
  assert.match(rust, /cargo test --workspace --all-features --doc/);

  const upload = namedStep('test', 'Upload Rust test results to Codecov');
  assert.match(upload, /if: \$\{\{ !cancelled\(\) &&/);
  assert.match(upload,
      /github\.event_name != 'pull_request' \|\| github\.event\.pull_request\.head\.repo\.full_name == github\.repository/);
  assert.match(upload,
      /if: \$\{\{ !cancelled\(\) && github\.actor != 'dependabot\[bot\]' &&/);
  assert.match(upload,
      pinnedAction('codecov/codecov-action', '\\d+'));
  assert.match(upload, /report_type: test_results/);
  assert.match(upload, /files: target\/nextest\/ci\/junit\.xml/);
  assert.match(upload, /flags: backend/);
  assert.match(upload, /fail_ci_if_error: false/);
  assert.match(upload, /token: \$\{\{ secrets\.CODECOV_TOKEN \}\}/);

  const artifact = namedStep('test', 'Retain Rust JUnit report artifact');
  assert.match(artifact,
      /if: \$\{\{ !cancelled\(\) && hashFiles\('target\/nextest\/ci\/junit\.xml'\) != '' \}\}/);
  assert.match(artifact,
      pinnedAction('actions/upload-artifact', '\\d+\\.\\d+\\.\\d+'));
  assert.match(artifact, /path: target\/nextest\/ci\/junit\.xml/);
  assert.match(artifact, /retention-days: 7/);
  assert.match(artifact, /continue-on-error: true/);
});

it('generates and uploads Vitest JUnit results after the frontend job', () => {
  const frontend = jobBlock('test-frontend');
  assert.match(frontend,
      /pnpm exec vitest run --reporter=default --reporter=junit --outputFile\.junit=junit\.xml/);

  const upload = namedStep(
      'test-frontend', 'Upload Frontend test results to Codecov');
  assert.match(upload, /if: \$\{\{ !cancelled\(\) &&/);
  assert.match(upload,
      /github\.event_name != 'pull_request' \|\| github\.event\.pull_request\.head\.repo\.full_name == github\.repository/);
  assert.match(upload,
      /if: \$\{\{ !cancelled\(\) && github\.actor != 'dependabot\[bot\]' &&/);
  assert.match(upload,
      pinnedAction('codecov/codecov-action', '\\d+'));
  assert.match(upload, /report_type: test_results/);
  assert.match(upload, /files: apps\/rook\/junit\.xml/);
  assert.match(upload, /flags: frontend/);
  assert.match(upload, /fail_ci_if_error: false/);
  assert.match(upload, /token: \$\{\{ secrets\.CODECOV_TOKEN \}\}/);

  const artifact = namedStep(
      'test-frontend', 'Retain Frontend JUnit report artifact');
  assert.match(artifact,
      /if: \$\{\{ !cancelled\(\) && hashFiles\('apps\/rook\/junit\.xml'\) != '' \}\}/);
  assert.match(artifact,
      pinnedAction('actions/upload-artifact', '\\d+\\.\\d+\\.\\d+'));
  assert.match(artifact, /path: apps\/rook\/junit\.xml/);
  assert.match(artifact, /retention-days: 7/);
  assert.match(artifact, /continue-on-error: true/);
});

it('enables Bundle Analysis only for frontend changes and scopes the token',
    () => {
      const build = namedStep('build-dashboard', 'Build dashboard');
      assert.match(build,
          /CODECOV_BUNDLE_ANALYSIS: \$\{\{ needs\.changes\.outputs\.frontend_changed == 'true' && github\.actor != 'dependabot\[bot\]' && github\.event_name != 'merge_group' \}\}/);
      assert.match(build,
          /CODECOV_TOKEN: \$\{\{ needs\.changes\.outputs\.frontend_changed == 'true' && github\.actor != 'dependabot\[bot\]' && github\.event_name != 'merge_group' && \(github\.event_name != 'pull_request' \|\| github\.event\.pull_request\.head\.repo\.full_name == github\.repository\) && secrets\.CODECOV_TOKEN \|\| '' \}\}/);

      const viteConfig = fs.readFileSync(
          path.join(__dirname, '../../apps/rook/vite.config.ts'),
          'utf8');
      assert.match(viteConfig,
          /enableBundleAnalysis: process\.env\.CODECOV_BUNDLE_ANALYSIS === "true"/);
      assert.match(viteConfig,
          /uploadToken: process\.env\.CODECOV_TOKEN \|\| undefined/);
      assert.match(viteConfig, /gitService: "github"/);
    });

it('publishes coverage comments early and keeps the carryforward flags', () => {
  const codecovConfig = fs.readFileSync(
      path.join(__dirname, '../../codecov.yml'), 'utf8');
  assert.match(codecovConfig, /^  after_n_builds: 1$/m);
  assert.match(codecovConfig, /^  show_carryforward_flags: true$/m);
  assert.match(codecovConfig, /carryforward: true/);
  assert.match(codecovConfig, /warning_threshold: "5%"/);
  assert.match(codecovConfig, /status: "informational"/);
});

it('define componentes de cobertura por producto con estados informativos',
    () => {
      const codecovConfig = fs.readFileSync(
          path.join(__dirname, '../../codecov.yml'), 'utf8');

      const components = yamlPath(codecovConfig,
          ['component_management', 'individual_components']);
      assert.ok(components, 'bloque individual_components');

      // Cada componente declara las rutas de su producto. Las rutas se validan
      // dentro del bloque del componente: los flags pueden compartir rutas y un
      // match global no detectaría una atribución equivocada.
      const expectedPaths = {
        rook: [
          'apps/rook/src/**',
          'apps/rook/tests/**',
          'crates/domain/**',
          'crates/application/**',
          'crates/infrastructure/**',
          'crates/test-support/**',
        ],
        huginn: [
          'apps/huginn/src/**',
          'apps/huginn/tests/**',
          'crates/huginn/**',
        ],
        dashboard: [
          'apps/rook/resources/**',
        ],
      };

      for (const [componentId, paths] of Object.entries(expectedPaths)) {
        const component = yamlBlock(components,
            new RegExp(`^\\s*- component_id: ${componentId}$`));
        assert.ok(component, `componente ${componentId}`);
        const declared = yamlListItems(component, /^\s*-\s+"(.*)"$/m);
        assert.deepEqual(declared, paths,
            `rutas del componente ${componentId}`);
      }

      // Los estados por componente son informativos: no bloquean el merge.
      const statuses = yamlPath(codecovConfig,
          ['component_management', 'default_rules', 'statuses']);
      assert.ok(statuses, 'bloque statuses de component_management');
      for (const type of ['project', 'patch']) {
        const status = yamlBlock(statuses, new RegExp(`^\\s*- type: ${type}$`));
        assert.ok(status, `status ${type} del componente`);
        assert.match(status, /^\s*informational: true$/m,
            `el status ${type} del componente es informativo`);
      }

      // Los gates de cobertura por producto no cambian. Cada target se valida
      // dentro de su bloque: project y patch declaran umbrales distintos.
      const expectedTargets = {
        'coverage/status/project/backend': '85%',
        'coverage/status/project/frontend': '80%',
        'coverage/status/patch/backend': '85%',
        'coverage/status/patch/frontend': '75%',
      };

      for (const [blockPath, target] of Object.entries(expectedTargets)) {
        const block = yamlPath(codecovConfig, blockPath.split('/'));
        assert.ok(block, `bloque ${blockPath}`);
        assert.match(block, new RegExp(`^\\s*target: ${target}$`, 'm'),
            `target de ${blockPath}`);
      }
    });

it('runs E2E using the locally loaded BuildKit image', () => {
  const e2e = jobBlock('test-e2e');
  assert.match(e2e, /tags: rook:e2e-api-keys\n\s+load: true/);
  assert.match(e2e, /E2E_USE_PREBUILT_IMAGE: "1"/);
  const script = fs.readFileSync(path.resolve(__dirname,
      '../../dev/e2e/run-api-keys-e2e.sh'), 'utf8');
  assert.match(script,
      /if \[ "\$\{E2E_USE_PREBUILT_IMAGE:-0\}" = "1" \]; then[\s\S]+?docker image inspect rook:e2e-api-keys >\/dev\/null\nelse\n[\s\S]+?docker build /);
});

it('uploads E2E failure diagnostics and skips the port 4747 dev server in CI',
    () => {
      const e2e = jobBlock('test-e2e');
      assert.match(e2e,
          /E2E_ARTIFACTS_DIR: \$\{\{ runner\.temp \}\}\/e2e-artifacts/);

      const uploadStep = yamlBlock(e2e,
          /^\s+- name: Upload E2E diagnostics on failure$/);
      assert.ok(uploadStep, 'test-e2e uploads failure diagnostics');
      assert.match(uploadStep, /^\s+if: failure\(\)$/m);
      assert.match(uploadStep,
          pinnedAction('actions/upload-artifact', '\\d+\\.\\d+\\.\\d+'));
      assert.match(uploadStep, /^\s+name: playwright-e2e-diagnostics$/m);
      assert.match(uploadStep,
          /^\s+path: \$\{\{ runner\.temp \}\}\/e2e-artifacts$/m);
      assert.match(uploadStep, /^\s+retention-days: 7$/m);
      assert.match(uploadStep, /^\s+if-no-files-found: warn$/m);

      const uploadIdx = e2e.indexOf('name: Upload E2E diagnostics on failure');
      const cleanupIdx = e2e.indexOf('name: Cleanup');
      assert.ok(uploadIdx !== -1 && cleanupIdx !== -1 && uploadIdx < cleanupIdx,
          'E2E failure diagnostics upload runs before Cleanup');

      const script = fs.readFileSync(path.resolve(__dirname,
          '../../dev/e2e/run-api-keys-e2e.sh'), 'utf8');
      assert.match(script, /COOKIE_JAR="\$\{E2E_TMP_DIR\}\/cookies\.txt"/);
      assert.match(script,
          /docker logs "\$CONTAINER_NAME" > "\$\{E2E_ARTIFACTS_DIR\}\/rook-container\.log"[\s\S]+?docker rm -f "\$CONTAINER_NAME"/);
      assert.match(script,
          /if \[ -z "\$\{CI:-\}" \]; then[\s\S]+?pnpm run dev[\s\S]+?http:\/\/localhost:4747[\s\S]+?else/);

      const playwrightConfig = fs.readFileSync(path.resolve(__dirname,
          '../../apps/rook/playwright.config.ts'), 'utf8');
      assert.match(playwrightConfig,
          /reporter:\s*\[\["list"\],\s*\["html",\s*\{\s*open:\s*"never"\s*\}\]\]/);
      assert.match(playwrightConfig, /trace:\s*"retain-on-failure"/);
      assert.match(playwrightConfig, /screenshot:\s*"only-on-failure"/);
    });

it('gates website quality checks in CI / Required and shares them with Pages deployment',
    () => {
      const websiteJob = jobBlock('test-website');
      assert.match(websiteJob, /^    name: Test \(Website\)$/m);
      assert.match(websiteJob,
          /needs\.changes\.outputs\.website == 'true' \|\| needs\.changes\.outputs\.github == 'true'/);
      assert.match(websiteJob, /uses: \.\/\.github\/actions\/website-checks/);
      assert.match(jobBlock('changes'),
          /website: \$\{\{ \(github\.event_name == 'schedule' \|\| \(github\.event_name == 'push' && github\.ref == 'refs\/heads\/main'\) \|\| steps\.affected\.outputs\.unclassified_paths == 'true'\) && 'true' \|\| steps\.filter\.outputs\.website \}\}/);

      const websiteWorkflow = fs.readFileSync(
          path.join(__dirname, '../workflows/website.yml'), 'utf8');
      assert.doesNotMatch(websiteWorkflow, /^  pull_request:/m,
          'PR checks run through CI / Required, not a duplicate PR trigger');
      assert.match(websiteWorkflow, /^  push:/m);
      assert.match(websiteWorkflow, /^  workflow_dispatch:/m);
      assert.match(websiteWorkflow,
          /uses: \.\/\.github\/actions\/website-checks/);

      const sharedAction = fs.readFileSync(
          path.join(__dirname, '../actions/website-checks/action.yml'), 'utf8');
      for (const command of [
        'pnpm --filter @dallay/cortex-website lint',
        'pnpm exec markdownlint-cli2 README.md apps/website/README.md',
        'pnpm --filter @dallay/cortex-website check',
        'pnpm --filter @dallay/cortex-website build',
        'pnpm --filter @dallay/cortex-website test',
        'python3 apps/website/tests/seo_test.py',
        'pnpm --filter @dallay/cortex-website test:a11y',
        'pnpm --filter @dallay/cortex-website test:performance',
      ]) {
        assert.ok(sharedAction.includes(command),
            `shared website action runs ${command}`);
      }

      const lefthook = fs.readFileSync(
          path.join(__dirname, '../../lefthook.yml'), 'utf8');
      const websiteBiome = yamlBlock(lefthook, /^    website-biome:$/);
      assert.ok(websiteBiome, 'lefthook defines website-biome');
      assert.match(websiteBiome, /root: "apps\/website\/"/);
      assert.match(websiteBiome, /--error-on-warnings/);
    });

it('validates C4 and Rook architecture docs in the markdown job', () => {
  const markdown = jobBlock('markdown');
  assert.match(markdown,
      /run: python3 scripts\/validate_architecture_docs\.py\s*$/m);
  assert.match(markdown,
      /run: python3 -B -m unittest discover -s scripts -p test_validate_architecture_docs\.py\s*$/m);
});

it('pins dtolnay/rust-toolchain to master in release.yml and matches rust-toolchain.toml',
    () => {
      const rustToolchainToml = fs.readFileSync(
          path.join(__dirname, '../../rust-toolchain.toml'), 'utf8');
      const repoChannel = rustToolchainToml.match(
          /^channel\s*=\s*"([^"]+)"\s*$/m)?.[1];
      assert.ok(repoChannel, 'rust-toolchain.toml declares channel');

      const releaseEnv = yamlBlock(releaseWorkflow, /^env:\s*$/m);
      assert.ok(releaseEnv, 'release.yml declares top-level env');
      const workflowToolchain = releaseEnv.match(
          /^\s+RUST_TOOLCHAIN:\s*"?([^"\s]+)"?\s*$/m)?.[1];
      assert.equal(workflowToolchain, repoChannel,
          'release.yml RUST_TOOLCHAIN matches rust-toolchain.toml channel');

      const totalReferences = (
          releaseWorkflow.match(/dtolnay\/rust-toolchain/g) || []).length;
      assert.ok(totalReferences >= 4,
          'release.yml configures Rust toolchain in all Rust release jobs');

      const steps = [...releaseWorkflow.matchAll(
          /^      - [\s\S]*?(?=^      - |^  [\w-]+:|$(?![\s\S]))/gm)]
          .map((match) => match[0])
          .filter((step) => step.includes('dtolnay/rust-toolchain'));
      assert.equal(steps.length, totalReferences,
          'every dtolnay/rust-toolchain reference is parsed as a step');

      for (const step of steps) {
        assert.match(step,
            /^\s+(?:-\s+)?uses:\s+dtolnay\/rust-toolchain@[0-9a-f]{40} # master\s*$/m,
            'dtolnay/rust-toolchain pins a 40-char commit SHA on master');
        assert.doesNotMatch(step,
            /dd44c20b1206a46e25fba8503d5d7c9a33bd355a/,
            'does not pin the fixed 1.86.0 branch commit');
        const withBlock = yamlBlock(step, /^\s+with:\s*$/m);
        assert.ok(withBlock, 'dtolnay/rust-toolchain step has a with block');
        assert.match(withBlock,
            /^\s+toolchain:\s+\$\{\{\s*env\.RUST_TOOLCHAIN\s*\}\}\s*$/m,
            'dtolnay/rust-toolchain step passes env.RUST_TOOLCHAIN');
      }
    });

it('caches Rust artifacts in test-huginn-seatbelt and rook-source-package and installs prebuilt cargo-audit',
    () => {
      const rustCacheRef =
          'Swatinem/rust-cache@c19371144df3bb44fab255c43d04cbc2ab54d1c4';
      const installActionRef =
          'taiki-e/install-action@cfdb7ed4ccc7c7dce37759eae89dc5674b469b39';

      const seatbelt = jobBlock('test-huginn-seatbelt');
      assert.ok(seatbelt.includes(`uses: ${rustCacheRef}`),
          'test-huginn-seatbelt uses pinned Swatinem/rust-cache');
      assert.ok(
          seatbelt.indexOf('uses: dtolnay/rust-toolchain@') <
              seatbelt.indexOf(`uses: ${rustCacheRef}`),
          'test-huginn-seatbelt caches cargo after toolchain setup');

      const rookPackage = jobBlock('rook-source-package');
      assert.ok(rookPackage.includes(`uses: ${rustCacheRef}`),
          'rook-source-package uses pinned Swatinem/rust-cache');
      assert.ok(
          rookPackage.indexOf('uses: dtolnay/rust-toolchain@') <
              rookPackage.indexOf(`uses: ${rustCacheRef}`),
          'rook-source-package caches cargo after toolchain setup');
      assert.match(
          rookPackage,
          /verify_rook_source_package\.sh "\$RUNNER_TEMP\/rook-distribution" --fetch-registry --target-dir "\$GITHUB_WORKSPACE\/target"/);
      assert.match(
          rookPackage,
          /path: target\/package\/dallay-rook-\*\.crate/);

      const audit = jobBlock('audit');
      assert.ok(audit.includes(`uses: ${installActionRef}`),
          'audit installs cargo-audit via pinned taiki-e/install-action');
      assert.match(audit, /tool: cargo-audit@0\.23\.0/);
      assert.doesNotMatch(audit, /cargo install cargo-audit/);
      assert.match(audit, /run: cargo audit\s*$/m);
    });