const EXPECTED = [
  {job: 'changes', when: () => true},
  {job: 'ci-contract', when: () => true},
  {job: 'doctor', when: (c) => c.doctor || c.github},
  {
    job: 'build-dashboard',
    when: (c) => c.sonar || c.docker
  },
  {job: 'fmt', when: (c) => c.backend || c.github},
  {job: 'markdown', when: (c) => c.docs || c.github},
  {job: 'test-labeler', when: (c) => c.labeler || c.github},
  {job: 'clippy', when: (c) => c.backend || c.github},
  {job: 'check', when: (c) => c.backend || c.github},
  {job: 'test', when: (c) => c.backend || c.github},
  {job: 'test-huginn-seatbelt', when: (c) => c.backend || c.github},
  {job: 'test-muninn-c1', when: (c) => c.muninnC1},
  {job: 'test-frontend', when: (c) => c.sonar},
  {job: 'coverage', when: (c) => c.sonar},
  {
    job: 'test-e2e',
    when: (c) => c.backend || c.frontend || c.docker || c.github
  },
  {job: 'build-targets', when: (c) => c.backend || c.github},
  {job: 'build-windows', when: (c) => c.backend || c.github},
  {
    job: 'rook-image',
    when: (c) => c.backend || c.docker || c.github
  },
  {job: 'rook-source-package', when: (c) => c.backend || c.frontend || c.github},
  {job: 'doc', when: (c) => c.backend || c.github},
  {job: 'audit', when: (c) => c.backend || c.github},
  {
    job: 'trivy-fs',
    when: (c) => c.backend || c.frontend || c.docker || c.github
  },
  {job: 'gitleaks-pr', when: () => true},
  {job: 'semgrep-pr', when: (c) => c.backend || c.docker || c.github},
  {
    job: 'sonar',
    when: (c) => c.sonar
  },
];

function evaluateRequiredChecks(input) {
  const changes = input.changes || {};
  const errors = [];
  const selected = {};
  for (const key of
      ['backend', 'doctor', 'frontend', 'docker', 'github', 'docs',
        'labeler', 'muninn_c1', 'docs_only']) {
    if (!Object.hasOwn(changes, key) || (changes[key] !== 'true' && changes[key]
        !== 'false')) {
      errors.push(`changes.${key}: expected true or false, got ${String(
          changes[key])}`);
    }
    selected[key] = changes[key] === 'true';
  }
  selected.muninnC1 = selected.muninn_c1;
  selected.sonar = (input.eventName === 'pull_request' && !selected.docs_only)
      || selected.backend || selected.frontend || selected.github;

  for (const {job, when} of EXPECTED) {
    const result = input.results?.[job] || 'missing';
    const expected = when(selected);
    if (expected && result !== 'success') {
      errors.push(`${job}: expected success, got ${result}`);
    } else if (!expected && result !== 'skipped' && result !== 'success') {
      errors.push(
          `${job}: expected success or legitimate skipped, got ${result}`);
    }
  }

  if (selected.sonar && !input.sonarTokenPresent) {
    errors.push('sonar: SONAR_TOKEN is required for this analysis');
  }

  return {ok: errors.length === 0, errors};
}

function resolveSeatbeltResult(initialResult, retryResult) {
  if (initialResult === 'success') {
    return initialResult;
  }
  if (['cancelled', 'abandoned'].includes(initialResult)
      && !['missing', 'skipped'].includes(retryResult)) {
    return retryResult;
  }
  return initialResult;
}

module.exports = {evaluateRequiredChecks, resolveSeatbeltResult};
