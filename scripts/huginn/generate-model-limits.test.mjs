import assert from 'node:assert/strict';
import {describe, it} from 'node:test';
import {buildSnapshot} from './generate-model-limits.mjs';

const GENERATED = '2026-12-04';

function apiWithOpenAi(models = {}) {
  return {
    openai: {models},
    'ollama-cloud': {models: {}}
  };
}

describe('buildSnapshot', () => {
  it('caps context at input when input is smaller than context', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'example-model': {limit: {context: 32_000, input: 24_000, output: 4_000}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers.openai['example-model'], {
      context: 24_000,
      output: 4_000
    });
  });

  it('keeps context when input is absent', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'example-model': {limit: {context: 32_000, output: 4_000}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers.openai['example-model'], {
      context: 32_000,
      output: 4_000
    });
  });

  it('skips models with zero or missing output', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'zero-output': {limit: {context: 32_000, output: 0}},
      'missing-output': {limit: {context: 32_000}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers.openai, {});
  });

  it('skips models whose output limit is equal to or above context', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'equal-output': {limit: {context: 8_192, output: 8_192}},
      'larger-output': {limit: {context: 8_192, output: 8_193}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers.openai, {});
  });

  it('skips models whose resulting context is below 1024', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'small-model': {limit: {context: 512, output: 128}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers.openai, {});
  });

  it('gives chatgpt-siwc and openai identical model maps', () => {
    const snapshot = buildSnapshot(apiWithOpenAi({
      'example-model': {limit: {context: 32_000, output: 4_000}}
    }), GENERATED);

    assert.deepEqual(snapshot.providers['chatgpt-siwc'],
        snapshot.providers.openai);
  });

  it('reports the missing models.dev provider key', () => {
    assert.throws(
        () => buildSnapshot({openai: {models: {}}}, GENERATED),
        /ollama-cloud/);
  });

  it('produces identical JSON for differently ordered input', () => {
    const first = {
      openai: {
        models: {
          'z-model': {limit: {context: 32_000, output: 4_000}},
          'a-model': {limit: {context: 16_000, output: 2_000}}
        }
      },
      'ollama-cloud': {models: {}}
    };
    const second = {
      'ollama-cloud': {models: {}},
      openai: {
        models: {
          'a-model': {limit: {context: 16_000, output: 2_000}},
          'z-model': {limit: {context: 32_000, output: 4_000}}
        }
      }
    };

    assert.equal(
        JSON.stringify(buildSnapshot(first, GENERATED)),
        JSON.stringify(buildSnapshot(second, GENERATED)));
  });
});
