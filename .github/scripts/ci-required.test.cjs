'use strict';

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const {evaluateRequiredChecks} = require('./ci-required.cjs');

const categories = ['backend', 'doctor', 'frontend', 'website', 'docker',
  'github', 'docs', 'labeler', 'muninn_c1', 'docs_only'];
const noChanges = Object.fromEntries(categories.map((key) => [key, 'false']));

const successResults = {
  changes: 'success',
  'ci-contract': 'success',
  'build-dashboard': 'success',
  fmt: 'success',
  markdown: 'success',
  'test-labeler': 'success',
  clippy: 'success',
  check: 'success',
  test: 'success',
  'test-huginn-seatbelt': 'success',
  'test-frontend': 'success',
  'test-website': 'success',
  'test-e2e': 'success',
  'build-targets': 'success',
  'build-windows': 'success',
  'rook-image': 'success',
  'rook-source-package': 'success',
  doc: 'success',
  audit: 'success',
  'trivy-fs': 'success',
  'gitleaks-pr': 'success',
  'semgrep-pr': 'success',
  sonar: 'success',
  coverage: 'success',
  'test-muninn-c1': 'success',
  doctor: 'success',
};

function input(changes, results = successResults) {
  return {
    eventName: 'pull_request',
    actor: 'developer',
    fork: false,
    sonarTokenPresent: true,
    changes: {...noChanges, ...changes},
    results,
  };
}

describe('required coverage checks', () => {
  it('requires Rust coverage for backend changes', () => {
    const result = evaluateRequiredChecks(input({backend: 'true'}));
    assert.equal(result.ok, true);
  });

  it('fails the gate when applicable Rust coverage fails', () => {
    const result = evaluateRequiredChecks(
        input({backend: 'true'}, {...successResults, coverage: 'failure'}));
    assert.equal(result.ok, false);
    assert.ok(
        result.errors.includes('coverage: expected success, got failure'));
  });

  it('requires frontend coverage for frontend changes', () => {
    const result = evaluateRequiredChecks(input({frontend: 'true'}));
    assert.equal(result.ok, true);
  });

  it('fails the gate when applicable frontend coverage is missing', () => {
    const result = evaluateRequiredChecks(input({frontend: 'true'},
        {...successResults, 'test-frontend': 'skipped'}));
    assert.equal(result.ok, false);
    assert.ok(result.errors.includes(
        'test-frontend: expected success, got skipped'));
  });

  it('accepts coverage jobs as skipped for documentation-only changes', () => {
    const result = evaluateRequiredChecks(
        input({docs: 'true', docs_only: 'true'}, {
          ...successResults,
          coverage: 'skipped',
          'test-frontend': 'skipped'
        }));
    assert.equal(result.ok, true);
  });

  it('requires both reports for workflow changes that can affect either coverage job',
      () => {
        const result = evaluateRequiredChecks(input({github: 'true'}));
        assert.equal(result.ok, true);
      });
});

describe('required product platform checks', () => {
  it('requires Linux AMD64, Windows MSVC, and both native Linux container smoke tests on backend PRs',
      () => {
        const result = evaluateRequiredChecks(input({backend: 'true'}, {
          ...successResults,
          'build-targets': 'failure',
          'build-windows': 'skipped',
          'rook-image': 'missing',
        }));
        assert.equal(result.ok, false);
        assert.ok(result.errors.includes(
            'build-targets: expected success, got failure'));
        assert.ok(result.errors.includes(
            'build-windows: expected success, got skipped'));
        assert.ok(result.errors.includes(
            'rook-image: expected success, got missing'));
      });

  it('requires the complete native image matrix and dashboard for Docker-only pushes',
      () => {
        for (const job of ['rook-image', 'build-dashboard']) {
          const result = evaluateRequiredChecks({
            ...input({docker: 'true'}, {...successResults, [job]: 'skipped'}),
            eventName: 'push',
          });
          assert.equal(result.ok, false);
          assert.ok(result.errors.includes(job + ': expected success, got skipped'));
        }
      });

  it('accepts platform checks as skipped only when no relevant code changed',
      () => {
        const results = {
          ...successResults,
          'build-targets': 'skipped',
          'build-windows': 'skipped',
          'rook-image': 'skipped',
        };
        assert.equal(evaluateRequiredChecks(input({}, results)).ok, true);
      });
});

describe('required Muninn C1 check', () => {
  it('requires the C1 macOS gate when a C1 input changes', () => {
    const result = evaluateRequiredChecks(input({muninn_c1: 'true'}));
    assert.equal(result.ok, true);
  });

  it('fails the required gate when the applicable C1 job fails or skips',
      () => {
        for (const status of ['failure', 'skipped', undefined]) {
          const results = {...successResults, 'test-muninn-c1': status};
          if (status === undefined) {
            delete results['test-muninn-c1'];
          }
          const result = evaluateRequiredChecks(
              input({muninn_c1: 'true'}, results));
          assert.equal(result.ok, false);
          assert.ok(result.errors.includes(
              `test-muninn-c1: expected success, got ${status || 'missing'}`));
        }
      });

  it('accepts a skipped C1 job only when the C1 path filter is false', () => {
    const result = evaluateRequiredChecks(input(
        {muninn_c1: 'false'},
        {...successResults, 'test-muninn-c1': 'skipped'},
    ));
    assert.equal(result.ok, true);
  });
});

describe('required source distribution', () => {
  it('blocks a failed source package on Rook-affecting changes', () => {
    for (const change of ['backend', 'frontend', 'github']) {
      const result = evaluateRequiredChecks(input({[change]: 'true'},
          {...successResults, 'rook-source-package': 'failure'}));
      assert.equal(result.ok, false);
      assert.ok(result.errors.includes('rook-source-package: expected success, got failure'));
    }
  });

  it('allows the source smoke to skip for confirmed documentation-only work', () => {
    const result = evaluateRequiredChecks(input({docs: 'true', docs_only: 'true'},
        {...successResults, 'rook-source-package': 'skipped'}));
    assert.equal(result.ok, true);
  });
});

describe('applicable results', () => {
  const allChanges = Object.fromEntries(categories.map((key) => [key, 'true']));
  for (const job of Object.keys(successResults)) {
    for (const status of
        ['failure', 'cancelled', 'missing', 'skipped', 'neutral', undefined]) {
      it(`blocks ${job}: ${String(status)}`, () => {
        const results = {...successResults, [job]: status};
        if (status === undefined) {
          delete results[job];
        }
        const outcome = evaluateRequiredChecks(input(allChanges, results));
        assert.equal(outcome.ok, false);
        assert.ok(outcome.errors.includes(
            `${job}: expected success, got ${status || 'missing'}`));
      });
    }
  }
});

describe('Sonar required in PRs with changes beyond documentation', () => {
  for (const changes of [{docs: 'true'}, {}]) {
    for (const identity of
        [{actor: 'developer', fork: false}, {actor: 'developer', fork: true},
          {actor: 'dependabot[bot]', fork: false}]) {
      for (const job of ['sonar', 'build-dashboard']) {
        it(`blocks omitted ${job}: ${JSON.stringify({changes, ...identity})}`,
            () => {
              const candidate = {
                ...input(changes,
                    {...successResults, [job]: 'skipped'}), ...identity
              };
              const outcome = evaluateRequiredChecks(candidate);
              assert.equal(outcome.ok, false);
              assert.ok(outcome.errors.includes(
                  `${job}: expected success, got skipped`));
            });
      }
      it(`blocks missing token: ${JSON.stringify({changes, ...identity})}`,
          () => {
            const candidate = {
              ...input(changes), ...identity,
              sonarTokenPresent: false
            };
            const outcome = evaluateRequiredChecks(candidate);
            assert.equal(outcome.ok, false);
            assert.ok(outcome.errors.includes(
                'sonar: SONAR_TOKEN is required for this analysis'));
          });
    }
  }

  it('allows Sonar and dashboard skips on a confirmed documentation PR', () => {
    const candidate = input({docs: 'true', docs_only: 'true'}, {
      ...successResults, sonar: 'skipped', 'build-dashboard': 'skipped',
      coverage: 'skipped', 'test-frontend': 'skipped',
    });
    candidate.sonarTokenPresent = false;
    assert.equal(evaluateRequiredChecks(candidate).ok, true);
  });

  it('allows Sonar and dashboard skips on a documentation push', () => {
    const candidate = input({docs: 'true'},
        {...successResults, sonar: 'skipped', 'build-dashboard': 'skipped'});
    candidate.eventName = 'push';
    candidate.sonarTokenPresent = false;
    assert.equal(evaluateRequiredChecks(candidate).ok, true);
  });
});

describe('category contract', () => {
  for (const category of categories) {
    for (const value of
        [undefined, '', true, false, 'TRUE', 'False', '0', null]) {
      it(`blocks ${category} with value ${String(value)} (${typeof value})`,
          () => {
            const candidate = input({[category]: value});
            if (value === undefined) {
              delete candidate.changes[category];
            }
            const result = evaluateRequiredChecks(candidate);
            assert.equal(result.ok, false);
            assert.ok(result.errors.some(
                (error) => error.startsWith(`changes.${category}:`)));
          });
    }
  }

  it('does not convert missing environment entries to false', () => {
    const env = {
      PATH: process.env.PATH,
      EVENT_NAME: 'push',
      SONAR_TOKEN_PRESENT: 'true',
      RESULT_CHANGES: 'success',
      RESULT_CI_CONTRACT: 'success',
      RESULT_DOCTOR: 'success',
      RESULT_BUILD_DASHBOARD: 'success',
      RESULT_FMT: 'success',
      RESULT_MARKDOWN: 'success',
      RESULT_TEST_LABELER: 'success',
      RESULT_CLIPPY: 'success',
      RESULT_CHECK: 'success',
      RESULT_TEST: 'success',
      RESULT_TEST_FRONTEND: 'success',
      RESULT_TEST_WEBSITE: 'success',
      RESULT_COVERAGE: 'success',
      RESULT_TEST_E2E: 'success',
      RESULT_DOC: 'success',
      RESULT_AUDIT: 'success',
      RESULT_TRIVY_FS: 'success',
      RESULT_GITLEAKS_PR: 'success',
      RESULT_SEMGREP_PR: 'success',
      RESULT_SONAR: 'success',
    };
    const child = spawnSync(process.execPath,
        [require.resolve('./ci-required-run.cjs')], {env, encoding: 'utf8'});
    assert.equal(child.status, 1);
    for (const category of categories) {
      assert.match(child.stderr,
          new RegExp(`changes\\.${category}:`));
    }
  });
});

describe('doctor test check', () => {
  it('requires the doctor test when doctor inputs change', () => {
    const result = evaluateRequiredChecks(
        input({doctor: 'true'}, {...successResults, doctor: 'success'}));
    assert.equal(result.ok, true);
  });

  it('fails the gate when the doctor test is skipped for doctor changes',
      () => {
        const result = evaluateRequiredChecks(
            input({doctor: 'true'}, {...successResults, doctor: 'skipped'}));
        assert.equal(result.ok, false);
        assert.ok(
            result.errors.includes('doctor: expected success, got skipped'));
      });

  it('allows the doctor test to skip for documentation-only changes', () => {
    const result = evaluateRequiredChecks(
        input({docs: 'true'}, {...successResults, doctor: 'skipped'}));
    assert.equal(result.ok, true);
  });
});

describe('required website quality check', () => {
  it('requires test-website when website or github inputs change', () => {
    for (const change of ['website', 'github']) {
      assert.equal(evaluateRequiredChecks(input({[change]: 'true'})).ok, true);
      for (const status of ['failure', 'skipped', undefined]) {
        const results = {...successResults, 'test-website': status};
        if (status === undefined) {
          delete results['test-website'];
        }
        const outcome = evaluateRequiredChecks(
            input({[change]: 'true'}, results));
        assert.equal(outcome.ok, false);
        assert.ok(outcome.errors.includes(
            `test-website: expected success, got ${status || 'missing'}`));
      }
    }
  });

  it('allows test-website to skip when neither website nor github changed',
      () => {
        for (const changes of [
          {docs: 'true', docs_only: 'true'},
          {backend: 'true'},
        ]) {
          const outcome = evaluateRequiredChecks(
              input(changes, {...successResults, 'test-website': 'skipped'}));
          assert.equal(outcome.ok, true);
        }
      });
});
