'use strict';

// Rule tests for .github/scripts/no-ai-attribution.cjs.
//
// The unit tests prove the rule on its own evidence. The commitlint test proves
// that the rule is wired into the real config; it is skipped when dependencies
// are not installed (the ci-contract job runs without a pnpm install).

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const {aiAttribution} = require('./no-ai-attribution.cjs');

function message(body) {
  const [header, ...rest] = body.split('\n');
  return {header, body: rest.join('\n'), footer: ''};
}

function commitlintAvailable() {
  try {
    return require.resolve('@commitlint/cli/cli.js');
  } catch {
    return null;
  }
}

const commitlintCli = commitlintAvailable();

it('passes a commit without attribution', () => {
  assert.deepEqual(aiAttribution(message('feat: add cache headers')), [true]);
});

it('passes a human co-author', () => {
  const parsed = message(
      'fix: retry budget\n\nCo-authored-by: Yuniel Acosta Pérez <yacosta738@users.noreply.github.com>',
  );
  assert.deepEqual(aiAttribution(parsed), [true]);
});

it('passes a dependency-update bot', () => {
  const parsed = message(
      'chore(deps): bump serde\n\nCo-authored-by: renovate[bot] <29139614+renovate[bot]@users.noreply.github.com>',
  );
  assert.deepEqual(aiAttribution(parsed), [true]);
});

it('rejects an AI co-author trailer', () => {
  const parsed = message(
      'feat: add router\n\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>',
  );
  const [ok, error] = aiAttribution(parsed);
  assert.equal(ok, false);
  assert.match(error, /credits an AI tool as co-author/);
  assert.match(error, /\.agents\/AGENTS\.md/);
});

it('rejects every AI tool that appears in this repository history', () => {
  const trailers = [
    'Co-authored-by: Copilot Autofix powered by AI <62310815+github-advanced-security[bot]@users.noreply.github.com>',
    'Co-authored-by: Junie <junie@jetbrains.com>',
    'Co-authored-by: google-labs-jules[bot] <161369871+google-labs-jules[bot]@users.noreply.github.com>',
    'Co-authored-by: coderabbitai[bot] <136622811+coderabbitai[bot]@users.noreply.github.com>',
    'Co-authored-by: CodeRabbit <noreply@coderabbit.ai>',
    'Co-authored-by: Kerrigan <kerrigan@local>',
  ];
  for (const trailer of trailers) {
    const [ok] = aiAttribution(message(`feat: x\n\n${trailer}`));
    assert.equal(ok, false, trailer);
  }
});

it('passes a human co-author whose name matches an AI tool', () => {
  const trailers = [
    'Co-authored-by: Devin Smith <devin@example.com>',
    'Co-authored-by: Claude Monet <claude@example.com>',
    'Co-authored-by: Jules Verne <jules@example.com>',
  ];
  for (const trailer of trailers) {
    assert.deepEqual(aiAttribution(message(`fix: x\n\n${trailer}`)), [true],
        trailer);
  }
});

it('rejects a decorated generated-with footer', () => {
  const [ok, error] = aiAttribution(
      message('docs: explain retries\n\n🤖 Generated with Claude Code'),
  );
  assert.equal(ok, false);
  assert.match(error, /credits an AI tool as the author/);
});

it('rejects a generated-with footer', () => {
  const [ok, error] = aiAttribution(
      message('docs: explain retries\n\nGenerated with Claude Code'),
  );
  assert.equal(ok, false);
  assert.match(error, /credits an AI tool as the author/);
});

it('passes prose that names an AI product', () => {
  const parsed = message(
      'feat(providers): add OpenAI-compatible adapter\n\n' +
      'The OpenAI arm reuses the shared SSE buffer. Copilot-style streaming\n' +
      'is not affected.',
  );
  assert.deepEqual(aiAttribution(parsed), [true]);
});

it('commitlint rejects an AI trailer through the repository config',
    {skip: !commitlintCli}, () => {
      const root = path.resolve(__dirname, '../..');
      const file = path.join(
          fs.mkdtempSync(path.join(os.tmpdir(), 'commitlint-')), 'msg.txt');
      fs.writeFileSync(file,
          'feat: x\n\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\n');
      const result = spawnSync(
          process.execPath,
          [commitlintCli, '--config', path.join(root, 'commitlint.config.cjs'),
            '--edit', file],
          {cwd: root, encoding: 'utf8'},
      );
      assert.equal(result.status, 1, result.stdout + result.stderr);
      assert.match(result.stdout + result.stderr, /no-ai-attribution/);
    });

it('commitlint accepts a clean commit through the repository config',
    {skip: !commitlintCli}, () => {
      const root = path.resolve(__dirname, '../..');
      const file = path.join(
          fs.mkdtempSync(path.join(os.tmpdir(), 'commitlint-')), 'msg.txt');
      fs.writeFileSync(file,
          'feat: x\n\nCo-authored-by: Jane Doe <jane@example.com>\n');
      const result = spawnSync(
          process.execPath,
          [commitlintCli, '--config', path.join(root, 'commitlint.config.cjs'),
            '--edit', file],
          {cwd: root, encoding: 'utf8'},
      );
      assert.equal(result.status, 0, result.stdout + result.stderr);
    });
