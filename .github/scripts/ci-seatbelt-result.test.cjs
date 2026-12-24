'use strict';

const {describe, it} = require('node:test');
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const path = require('node:path');

const script = path.join(__dirname, 'ci-seatbelt-result.cjs');

function verdict(env) {
  const {INITIAL_RESULT, RETRY_RESULT, ...inherited} = process.env;
  return spawnSync(process.execPath, [script], {
    encoding: 'utf8',
    env: {...inherited, ...env},
  });
}

describe('Seatbelt verdict check', () => {
  it('passes when the first attempt succeeds', () => {
    const result = verdict({INITIAL_RESULT: 'success', RETRY_RESULT: 'skipped'});
    assert.equal(result.status, 0, result.stderr);
  });

  it('passes when a retry succeeds after an unallocated first attempt', () => {
    const result = verdict({INITIAL_RESULT: 'cancelled', RETRY_RESULT: 'success'});
    assert.equal(result.status, 0, result.stderr);
  });

  it('blocks test failures, failed retries and unexplained cancellations', () => {
    for (const env of [
      {INITIAL_RESULT: 'failure', RETRY_RESULT: 'skipped'},
      {INITIAL_RESULT: 'cancelled', RETRY_RESULT: 'failure'},
      {INITIAL_RESULT: 'cancelled', RETRY_RESULT: 'skipped'},
      {INITIAL_RESULT: 'cancelled', RETRY_RESULT: 'cancelled'},
      {INITIAL_RESULT: 'cancelled'},
      {},
    ]) {
      const result = verdict(env);
      assert.equal(result.status, 1, JSON.stringify(env));
      assert.match(result.stdout, /::error::Huginn Seatbelt verification did not succeed/);
    }
  });
});
