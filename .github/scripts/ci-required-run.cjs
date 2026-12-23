const {evaluateRequiredChecks, resolveSeatbeltResult} = require('./ci-required.cjs');

const resultKeys = {
  changes: 'CHANGES',
  'ci-contract': 'CI_CONTRACT',
  doctor: 'DOCTOR',
  'build-dashboard': 'BUILD_DASHBOARD',
  fmt: 'FMT',
  markdown: 'MARKDOWN',
  'test-labeler': 'TEST_LABELER',
  clippy: 'CLIPPY',
  check: 'CHECK',
  test: 'TEST',
  'test-huginn-seatbelt': 'TEST_HUGINN_SEATBELT',
  'test-huginn-seatbelt-retry': 'TEST_HUGINN_SEATBELT_RETRY',
  'test-muninn-c1': 'TEST_MUNINN_C1',
  'test-frontend': 'TEST_FRONTEND',
  coverage: 'COVERAGE',
  'test-e2e': 'TEST_E2E',
  'build-targets': 'BUILD_TARGETS',
  'build-windows': 'BUILD_WINDOWS',
  'rook-image-amd64': 'ROOK_IMAGE_AMD64',
  'rook-source-package': 'ROOK_SOURCE_PACKAGE',
  doc: 'DOC',
  audit: 'AUDIT',
  'trivy-fs': 'TRIVY_FS',
  'gitleaks-pr': 'GITLEAKS_PR',
  'semgrep-pr': 'SEMGREP_PR',
  sonar: 'SONAR',
};
const outputKeys = {
  backend: 'CHANGES_BACKEND',
  doctor: 'CHANGES_DOCTOR',
  frontend: 'CHANGES_FRONTEND',
  docker: 'CHANGES_DOCKER',
  github: 'CHANGES_GITHUB',
  docs: 'CHANGES_DOCS',
  docs_only: 'CHANGES_DOCS_ONLY',
  labeler: 'CHANGES_LABELER',
  muninn_c1: 'CHANGES_MUNINN_C1',
};

const results = Object.fromEntries(Object.entries(resultKeys).map(
    ([job, envKey]) => [job, process.env[`RESULT_${envKey}`] || 'missing']));
results['test-huginn-seatbelt'] = resolveSeatbeltResult(
    results['test-huginn-seatbelt'], results['test-huginn-seatbelt-retry']);
const changes = Object.fromEntries(Object.entries(outputKeys).map(
    ([key, envKey]) => [key, process.env[envKey]]));
const outcome = evaluateRequiredChecks({
  eventName: process.env.EVENT_NAME,
  sonarTokenPresent: process.env.SONAR_TOKEN_PRESENT === 'true',
  changes,
  results,
});

for (const [job, result] of Object.entries(results)) {
  console.log(
      `${job}: ${result}`);
}

if (!outcome.ok) {
  for (const error of outcome.errors) {
    console.error(`::error::${error}`);
  }
  process.exitCode = 1;
} else {
  console.log(
      'CI / Required passed: every applicable check succeeded; all skipped jobs are justified.');
}
