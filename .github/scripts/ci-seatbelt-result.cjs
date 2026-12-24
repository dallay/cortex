'use strict';

// Reports the Huginn Seatbelt verdict as a check that shares the initial
// attempt's name, so a successful retry supersedes a cancelled allocation.
const {resolveSeatbeltResult} = require('./ci-required.cjs');

const initialResult = process.env.INITIAL_RESULT || 'missing';
const retryResult = process.env.RETRY_RESULT || 'missing';
const result = resolveSeatbeltResult(initialResult, retryResult);

if (result === 'success') {
  console.log(`Huginn Seatbelt verified (initial: ${initialResult}, retry: ${retryResult}).`);
} else {
  console.log('::error::Huginn Seatbelt verification did not succeed '
      + `(initial: ${initialResult}, retry: ${retryResult})`);
  process.exitCode = 1;
}
