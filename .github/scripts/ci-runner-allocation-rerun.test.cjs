'use strict';

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const path = require('node:path');
const {decideRerun, rerunFailedJobs} =
    require('./ci-runner-allocation-rerun.cjs');

const script = path.join(__dirname, 'ci-runner-allocation-rerun.cjs');
const runnerFailure =
    'The job was not acquired by Runner of type hosted even after multiple attempts';
const capacityNotice =
    'Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.';

function response(body, status = 200) {
  return {ok: status >= 200 && status < 300, status, json: async () => body};
}

function job(id, name, overrides = {}) {
  return {
    id,
    name,
    status: 'completed',
    conclusion: 'success',
    runner_id: 1000 + id,
    runner_name: `GitHub Actions ${id}`,
    ...overrides,
  };
}

function abandoned(id, name) {
  return job(id, name, {conclusion: 'cancelled', runner_id: 0, runner_name: ''});
}

function fixture({jobs, annotations = {}, totalCount, runAttempt = '1'}) {
  const calls = [];
  const fetchImpl = async (url, options = {}) => {
    calls.push({url, options});
    if (url.endsWith('/actions/runs/42/attempts/1/jobs?per_page=100')
        || url.endsWith('/actions/runs/42/attempts/2/jobs?per_page=100')) {
      return response({total_count: totalCount ?? jobs.length, jobs});
    }
    const annotationMatch = url.match(/\/check-runs\/(\d+)\/annotations\?per_page=100$/);
    if (annotationMatch) {
      return response(annotations[annotationMatch[1]] ?? []);
    }
    throw new Error(`Unexpected request: ${url}`);
  };
  return {
    calls,
    decide: (overrides = {}) => decideRerun({
      repository: 'dallay/cortex',
      runId: '42',
      runAttempt,
      maxAttempts: '3',
      aggregateJobs: ['CI / Required'],
      token: 'test-token',
      fetchImpl,
      ...overrides,
    }),
  };
}

const allocationFailure = [
  {annotation_level: 'failure', message: runnerFailure},
  {annotation_level: 'notice', message: capacityNotice},
];

describe('runner allocation re-run decision', () => {
  it('re-runs when the only failures are an abandoned allocation and its aggregate',
      async () => {
        const test = fixture({
          jobs: [
            job(1, 'Check'),
            abandoned(2, 'Test (Muninn C1 opt-in)'),
            job(3, 'Attest (Muninn C1)', {conclusion: 'skipped', runner_id: 0, runner_name: ''}),
            job(4, 'CI / Required', {conclusion: 'failure'}),
          ],
          annotations: {2: allocationFailure},
        });
        assert.deepEqual(await test.decide(), {
          rerun: true,
          reason: 'hosted runner allocation abandoned: Test (Muninn C1 opt-in)',
        });
        assert.ok(test.calls.every(
            ({options}) => options.headers.authorization === 'Bearer test-token'));
      });

  it('does not re-run a run that contains a real failure', async () => {
    const test = fixture({
      jobs: [
        abandoned(2, 'Test (Muninn C1 opt-in)'),
        job(5, 'Test (Rust)', {conclusion: 'failure'}),
        job(4, 'CI / Required', {conclusion: 'failure'}),
      ],
      annotations: {2: allocationFailure},
    });
    assert.equal((await test.decide()).rerun, false);
  });

  it('does not re-run when only the aggregate failed', async () => {
    const test = fixture({
      jobs: [job(1, 'Check'), job(4, 'CI / Required', {conclusion: 'failure'})],
    });
    assert.equal((await test.decide()).rerun, false);
  });

  it('does not re-run a cancellation without the allocation annotation', async () => {
    const test = fixture({
      jobs: [abandoned(2, 'Tooling / macos-15-intel')],
      annotations: {2: [{annotation_level: 'notice', message: capacityNotice}]},
    });
    assert.equal((await test.decide()).rerun, false);
  });

  it('does not re-run a cancellation after a runner was assigned', async () => {
    const test = fixture({
      jobs: [job(2, 'Tooling / macos-15-intel', {conclusion: 'cancelled'})],
      annotations: {2: allocationFailure},
    });
    assert.equal((await test.decide()).rerun, false);
  });

  it('accepts a missing runner reported as null', async () => {
    const test = fixture({
      jobs: [job(2, 'Tooling / macos-15-intel',
          {conclusion: 'cancelled', runner_id: null, runner_name: null})],
      annotations: {2: allocationFailure},
    });
    assert.equal((await test.decide()).rerun, true);
  });

  it('stops after the configured number of attempts', async () => {
    const test = fixture({
      jobs: [abandoned(2, 'Test (Muninn C1 opt-in)')],
      annotations: {2: allocationFailure},
    });
    assert.equal((await test.decide({runAttempt: '3'})).rerun, false);
    assert.equal(test.calls.length, 0);
  });

  it('fails closed when the job list is incomplete', async () => {
    const test = fixture({
      jobs: [abandoned(2, 'Test (Muninn C1 opt-in)')],
      annotations: {2: allocationFailure},
      totalCount: 150,
    });
    await assert.rejects(test.decide(), /incomplete/);
  });

  it('fails closed when the GitHub API request fails', async () => {
    await assert.rejects(decideRerun({
      repository: 'dallay/cortex',
      runId: '42',
      runAttempt: '1',
      maxAttempts: '3',
      aggregateJobs: [],
      token: 'test-token',
      fetchImpl: async () => response({}, 403),
    }), /GitHub API request failed with status 403/);
  });

  it('rejects malformed run coordinates', async () => {
    for (const overrides of [
      {repository: 'dallay/cortex/../x'},
      {runId: '42;rm'},
      {runAttempt: 'one'},
      {maxAttempts: '0'},
    ]) {
      await assert.rejects(fixture({jobs: []}).decide(overrides),
          /Invalid|Missing/, JSON.stringify(overrides));
    }
  });
});

describe('runner allocation re-run request', () => {
  it('re-runs only the failed jobs of the run', async () => {
    const calls = [];
    await rerunFailedJobs({
      repository: 'dallay/cortex',
      runId: '42',
      token: 'test-token',
      fetchImpl: async (url, options) => {
        calls.push({url, options});
        return {ok: true, status: 201, json: async () => ({})};
      },
    });
    assert.equal(calls.length, 1);
    assert.match(calls[0].url,
        /^https:\/\/api\.github\.com\/repos\/dallay\/cortex\/actions\/runs\/42\/rerun-failed-jobs$/);
    assert.equal(calls[0].options.method, 'POST');
  });
});

describe('runner allocation re-run command', () => {
  it('fails without a token instead of guessing', () => {
    const {GITHUB_TOKEN, ...env} = process.env;
    const result = spawnSync(process.execPath, [script], {
      encoding: 'utf8',
      env: {...env, GITHUB_REPOSITORY: 'dallay/cortex', RUN_ID: '42',
        RUN_ATTEMPT: '1', MAX_ATTEMPTS: '3', AGGREGATE_JOBS: 'CI / Required'},
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Missing GitHub token/);
  });
});
