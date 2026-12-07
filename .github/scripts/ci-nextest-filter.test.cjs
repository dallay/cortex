'use strict';

const assert = require('node:assert/strict');
const {test} = require('node:test');
const {nextestFilter} = require('./ci-nextest-filter.cjs');

const selected = {
  AFFECTED_RUST: 'true',
  AFFECTED_MODE: 'packages',
  AFFECTED_PACKAGES: '["rook-core","rook","rook"]',
};

test(
    'selects exact packages while preserving workspace compilation and features',
    () => {
      assert.equal(nextestFilter(selected),
          'package(=rook-core) | package(=rook)');
    });

test('runs the full suite for unapproved, malformed or specialized selections',
    () => {
      for (const change of [
        {AFFECTED_RUST: 'false'}, {AFFECTED_MODE: 'workspace'},
        {AFFECTED_PACKAGES: ''}, {AFFECTED_PACKAGES: '[]'},
        {AFFECTED_PACKAGES: '["rook","muninn"]'},
        {AFFECTED_PACKAGES: '["a) | all("]'},
      ]) {
        assert.equal(nextestFilter({...selected, ...change}), '');
      }
    });
