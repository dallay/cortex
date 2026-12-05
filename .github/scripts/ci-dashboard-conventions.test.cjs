'use strict';

// Rule tests for .github/scripts/check-dashboard-conventions.cjs.
//
// Each test builds a throwaway dashboard tree so the rule is proven on its own
// evidence: one fixture breaks the rule and must fail, one satisfies it and must
// pass.

const {it} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');

const script = path.join(__dirname, 'check-dashboard-conventions.cjs');
const SRC = 'apps/rook/dashboard/src';

function dashboard(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'dashboard-conventions-'));
  const defaults = {
    'locales/en.json': {save: 'Save'},
    'locales/es.json': {save: 'Guardar'},
  };
  for (const [name, body] of Object.entries({...defaults, ...files})) {
    const file = path.join(root, SRC, name);
    fs.mkdirSync(path.dirname(file), {recursive: true});
    fs.writeFileSync(file, typeof body === 'string' ? body : JSON.stringify(body));
  }
  fs.mkdirSync(path.join(root, SRC), {recursive: true});
  return root;
}

function run(root, allow = {}) {
  const baseline = path.join(root, 'baseline.json');
  fs.writeFileSync(baseline, JSON.stringify({allow}));
  return spawnSync(
      process.execPath,
      [script, '--root', root, '--baseline', baseline],
      {encoding: 'utf8'},
  );
}

it('passes when every locale carries the same nested keys', () => {
  const root = dashboard({
    'locales/en.json': {nav: {home: 'Home'}, save: 'Save'},
    'locales/es.json': {nav: {home: 'Inicio'}, save: 'Guardar'},
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Dashboard conventions passed/);
});

it('fails when a locale is missing a key', () => {
  const root = dashboard({
    'locales/en.json': {nav: {home: 'Home'}, save: 'Save'},
    'locales/es.json': {nav: {home: 'Inicio'}},
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /es\.json: missing key "save"/);
  assert.match(result.stderr, /\.agents\/contexts\/dashboard\.md/);
});

it('fails when a locale has a key that the reference lacks', () => {
  const root = dashboard({
    'locales/en.json': {save: 'Save'},
    'locales/es.json': {save: 'Guardar', extra: 'Extra'},
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /es\.json: key "extra" does not exist/);
});

it('passes when a test is named *.spec.ts and sits next to its module', () => {
  const root = dashboard({
    'composables/useThing.ts': 'export const thing = 1;\n',
    'composables/useThing.spec.ts': 'export {};\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('fails when a test lives in a dedicated tests directory', () => {
  const root = dashboard({
    'App.vue': '<template><div /></template>\n',
    '__tests__/App.spec.ts': 'export {};\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /App\.spec\.ts: test file lives in a dedicated tests directory/);
});

it('fails when a test is not named *.spec.ts', () => {
  const root = dashboard({
    'composables/useThing.ts': 'export const thing = 1;\n',
    'composables/useThing.test.ts': 'export {};\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /not named \*\.spec\.ts/);
  assert.match(result.stderr, /rename it to useThing\.spec\.ts/);
});

it('fails on a hex color in a component', () => {
  const root = dashboard({
    'views/HomeView.vue': '<style scoped>\n.a { color: #fff; }\n</style>\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /HomeView\.vue:2: color literal "#fff"/);
  assert.match(result.stderr, /src\/style\.css/);
});

it('fails on a Tailwind arbitrary color and a color function', () => {
  const root = dashboard({
    'views/HomeView.vue':
        '<template><div class="bg-[#ff0000]" /></template>\n' +
        '<script setup lang="ts">\nconst tint = "rgba(0, 0, 0, 0.5)";\n</script>\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /color literal "#ff0000"/);
  assert.match(result.stderr, /color literal "rgba\(/);
});

it('passes in the token file and in vendored components', () => {
  const root = dashboard({
    'style.css': ':root { --primary: #123456; }\n',
    'components/ui/button/Button.vue': '<style>.b { color: hsl(0 0% 0%); }</style>\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('passes on template anchors and ids that start with a hash', () => {
  const root = dashboard({
    'views/HomeView.vue':
        '<template><a href="#main">Skip</a><h1 id="main">Home</h1></template>\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('a baseline entry silences only the file it names', () => {
  const root = dashboard({
    '__tests__/Legacy.spec.ts': 'export {};\n',
    '__tests__/New.spec.ts': 'export {};\n',
  });
  const result = run(root, {
    'spec-colocation': [`${SRC}/__tests__/Legacy.spec.ts`],
  });
  assert.equal(result.status, 1);
  assert.doesNotMatch(result.stderr, /Legacy\.spec\.ts/);
  assert.match(result.stderr, /New\.spec\.ts/);
});

it('fails when a baseline entry no longer violates the rule', () => {
  const root = dashboard({
    'composables/useThing.spec.ts': 'export {};\n',
  });
  const result = run(root, {'spec-colocation': [`${SRC}/composables/useThing.spec.ts`]});
  assert.equal(result.status, 1);
  assert.match(result.stderr, /no longer violates the rule/);
  assert.match(result.stderr, /baseline only shrinks/);
});

it('the committed baseline matches the repository', () => {
  const result = spawnSync(process.execPath, [script], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
});
