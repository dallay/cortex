'use strict';

import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {afterEach, describe, it} from 'node:test';
import {validateDocPaths, validateMarkdownFile} from './validate-doc-paths.mjs';

const roots = [];

function fixture(tree) {
  const root = mkdtempSync(join(tmpdir(), 'validate-doc-paths-'));
  roots.push(root);
  for (const [path, content] of Object.entries(tree)) {
    const target = join(root, path);
    mkdirSync(join(target, '..'), {recursive: true});
    writeFileSync(target, content);
  }
  return root;
}

afterEach(() => {
  for (const root of roots.splice(0)) {
    rmSync(root, {recursive: true, force: true});
  }
});

describe('validateDocPaths', () => {
  it('accepts valid relative links, shields.io filename badges, and apps/rook paths', () => {
    const root = fixture({
      'README.md': [
        '[![Vue](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/vue/main?filename=apps%2Frook%2Fpackage.json)](https://vuejs.org)',
        'See [Dashboard](apps/rook/resources/js/README.md#testing) and `apps/rook/resources/js/views/LoginView.spec.ts`.',
      ].join('\n'),
      'apps/rook/package.json': '{"name": "@dallay/rook-dashboard"}\n',
      'apps/rook/resources/js/README.md': '# Dashboard\n\nSee [Root](../../../../README.md).\n',
      'apps/rook/resources/js/views/LoginView.spec.ts': '// test\n',
    });

    const {errors} = validateDocPaths(null, root);
    assert.deepEqual(errors, []);
  });

  it('rejects broken relative markdown links', () => {
    const root = fixture({
      'apps/rook/README.md': 'See [Dashboard](dashboard/README.md).\n',
    });

    const errors = validateMarkdownFile(join(root, 'apps/rook/README.md'), root);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /broken relative link "dashboard\/README\.md"/);
  });

  it('rejects relative links that escape the repository root', () => {
    const root = fixture({
      'README.md': 'See [Outside](../outside.md).\n',
    });

    const errors = validateMarkdownFile(join(root, 'README.md'), root);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /escapes repository root/);
  });

  it('rejects missing shields.io filename badge targets', () => {
    const root = fixture({
      'README.md': '[![Vue](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/vue/main?filename=apps%2Frook%2Fdashboard%2Fpackage.json)](https://vuejs.org)\n',
    });

    const errors = validateMarkdownFile(join(root, 'README.md'), root);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /missing shields\.io filename target "apps\/rook\/dashboard\/package\.json"/);
  });

  it('rejects nonexistent backticked apps/rook paths', () => {
    const root = fixture({
      'README.md': 'Old path `apps/rook/dashboard/src/views/LoginView.vue`.\n',
    });

    const errors = validateMarkdownFile(join(root, 'README.md'), root);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /missing repo path "apps\/rook\/dashboard\/src\/views\/LoginView\.vue"/);
  });

  it('ignores external URLs, anchors, fenced code blocks, module shorthands, and glob placeholders', () => {
    const root = fixture({
      'README.md': [
        '[Web](https://example.com/missing)',
        '[Section](#overview)',
        'Module shorthand: `apps/rook/config` and `apps/rook/di`.',
        'Glob: `apps/rook/resources/js/views/*.vue` and placeholder `apps/rook/src/<module>.rs`.',
        '```markdown',
        '[Ignored](does/not/exist.md)',
        'Old path `apps/rook/dashboard/package.json` inside fenced block.',
        '```',
      ].join('\n'),
    });

    const errors = validateMarkdownFile(join(root, 'README.md'), root);
    assert.deepEqual(errors, []);
  });

  it('passes against the repository documentation', () => {
    const {errors, files} = validateDocPaths();
    assert.ok(files.length >= 4, 'expected at least 4 documentation files');
    assert.deepEqual(errors, []);
  });
});
