'use strict';

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const {hasRunnerAllocationAbandonment} =
    require('./ci-runner-allocation-retry.cjs');

const script = path.join(__dirname, 'ci-runner-allocation-retry.cjs');
const runnerFailure =
    'The job was not acquired by Runner of type hosted even after multiple attempts';

function response(body, status = 200) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  };
}

function fixture({
  initialResult = 'cancelled',
  jobName = 'Test Huginn Seatbelt (macOS)',
  conclusion = 'cancelled',
  runnerId = 0,
  runnerName = '',
  annotations = [{annotation_level: 'failure', message: runnerFailure}],
  extraJobs = [],
} = {}) {
  const calls = [];
  const job = {
    id: 1234,
    name: jobName,
    run_attempt: 2,
    status: 'completed',
    conclusion,
    runner_id: runnerId,
    runner_name: runnerName,
  };
  const fetchImpl = async (url, options) => {
    calls.push({url, options});
    if (url.endsWith('/actions/runs/42/jobs?filter=latest&per_page=100')) {
      return response({jobs: [...extraJobs, job]});
    }
    if (url.endsWith('/check-runs/1234/annotations?per_page=100')) {
      return response(annotations);
    }
    throw new Error(`Unexpected request: ${url}`);
  };
  return {
    calls,
    detect: () => hasRunnerAllocationAbandonment({
      initialResult,
      jobName,
      repository: 'dallay/cortex',
      runId: '42',
      runAttempt: '2',
      token: 'test-token',
      fetchImpl,
    }),
  };
}

describe('hosted runner allocation retry classifier', () => {
  it('emits the output without writing to an environment-selected path', (t) => {
    const tempDir = fs.mkdtempSync(
        path.join(__dirname, '.runner-retry-output-'));
    t.after(() => fs.rmSync(tempDir, {recursive: true, force: true}));
    const outputPath = path.join(tempDir, 'output');
    const result = spawnSync(process.execPath, [script], {
      encoding: 'utf8',
      env: {
        ...process.env,
        RUNNER_RESULT: 'success',
        RUNNER_JOB_NAME: 'Test Huginn Seatbelt (macOS)',
        GITHUB_OUTPUT: outputPath,
      },
    });

    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, 'retry=false\n');
    assert.equal(fs.existsSync(outputPath), false);
  });

  it('recognizes only an abandoned hosted-runner allocation', async () => {
    const test = fixture();
    assert.equal(await test.detect(), true);
    assert.equal(test.calls.length, 2);
    assert.ok(test.calls.every(
        ({options}) => options.headers.authorization === 'Bearer test-token'));
  });

  it('recognizes a configured tooling macOS job name', async () => {
    const test = fixture({jobName: 'Tooling / macos-latest'});
    assert.equal(await test.detect(), true);
  });

  it('ignores a pending aggregate job that shares the check name', async () => {
    const test = fixture({
      jobName: 'Tooling / macos-latest',
      extraJobs: [{
        id: 5678,
        name: 'Tooling / macos-latest',
        run_attempt: 2,
        status: 'queued',
        conclusion: null,
        runner_id: 0,
        runner_name: '',
      }],
    });
    assert.equal(await test.detect(), true);
  });

  it('does not retry when the completed job name is ambiguous', async () => {
    const test = fixture({
      extraJobs: [{
        id: 5678,
        name: 'Test Huginn Seatbelt (macOS)',
        run_attempt: 2,
        status: 'completed',
        conclusion: 'cancelled',
        runner_id: 0,
        runner_name: '',
      }],
    });
    assert.equal(await test.detect(), false);
  });

  it('does not retry a test failure or a cancellation after runner allocation',
      async () => {
        const failedTest = fixture({initialResult: 'failure'});
        assert.equal(await failedTest.detect(), false);
        assert.equal(failedTest.calls.length, 0);

        const allocatedRunner = fixture({runnerId: 99, runnerName: 'macos-1'});
        assert.equal(await allocatedRunner.detect(), false);
      });

  it('does not retry a cancellation without the runner-allocation annotation',
      async () => {
        const test = fixture({
          annotations: [{
            annotation_level: 'notice',
            message: 'Due to capacity constraints, jobs may queue longer.',
          }],
        });
        assert.equal(await test.detect(), false);
      });

  it('fails closed when the GitHub API request fails', async () => {
    const test = fixture();
    test.calls.length = 0;
    const fetchImpl = async () => response({}, 403);
    await assert.rejects(hasRunnerAllocationAbandonment({
      initialResult: 'cancelled',
      jobName: 'Test Huginn Seatbelt (macOS)',
      repository: 'dallay/cortex',
      runId: '42',
      runAttempt: '2',
      token: 'test-token',
      fetchImpl,
    }), /GitHub API request failed with status 403/);
  });
});