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
const biome = path.join(__dirname,
    '../../apps/rook/dashboard/node_modules/.bin/biome');
const dashboardRoot = path.join(__dirname, '../../apps/rook/dashboard');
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
    fs.writeFileSync(file,
        typeof body === 'string' ? body : JSON.stringify(body));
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
  assert.match(result.stderr,
      /App\.spec\.ts: test file lives in a dedicated tests directory/);
});

it('fails when a test is named *.spec.tsx', () => {
  const root = dashboard({
    'composables/useThing.ts': 'export const thing = 1;\n',
    'composables/useThing.spec.tsx': 'export {};\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /not named \*\.spec\.ts/);
  assert.match(result.stderr, /rename it to useThing\.spec\.ts/);
});

it('fails when a test lives in a tests directory', () => {
  const root = dashboard({
    'composables/useThing.ts': 'export const thing = 1;\n',
    'tests/useThing.spec.ts': 'export {};\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr,
      /useThing\.spec\.ts: test file lives in a dedicated tests directory/);
});

it('fails when a test file uses an extension the source walk used to skip',
    () => {
      const root = dashboard({
        'composables/useThing.ts': 'export const thing = 1;\n',
        'composables/useThing.test.jsx': 'export {};\n',
      });
      const result = run(root);
      assert.equal(result.status, 1);
      assert.match(result.stderr,
          /useThing\.test\.jsx: test file is not named \*\.spec\.ts/);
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

it('fails on parent-relative template-literal dynamic imports but allows same-directory imports',
    () => {
      const root = dashboard({
        'views/HomeView.ts': [
          'const local = import(`./helper`);',
          'const parent = import(`../components/${name}.vue`);',
          'const explicitParent = import(`./../components/${name}.vue`);',
          'const literalParent = import(`./../components/App.vue`);',
        ].join('\n'),
      });
      const result = run(root);
      assert.equal(result.status, 1);
      assert.match(result.stderr,
          /HomeView\.ts:2: parent-relative dynamic import/);
      assert.match(result.stderr,
          /HomeView\.ts:3: parent-relative dynamic import/);
      assert.match(result.stderr,
          /HomeView\.ts:4: parent-relative dynamic import/);
      assert.doesNotMatch(result.stderr, /HomeView\.ts:1:/);
    });

it('Biome rejects parent-relative import spellings but allows same-directory imports',
    () => {
      const cases = [
        ['..', true],
        ['../helper', true],
        ['../deep/helper', true],
        ['./..', true],
        ['./../helper', true],
        ['./../../helper', true],
        ['./../../../helper', true],
        ['./helper', false],
        ['@/helper', false],
      ];
      const probeDirectory = fs.mkdtempSync(
          path.join(dashboardRoot, 'src/.import-rules-'));
      try {
        for (const [specifier, rejected] of cases) {
          const probe = path.join(probeDirectory, 'probe.ts');
          fs.writeFileSync(
              probe,
              `export const value = import(${JSON.stringify(specifier)});\n`,
          );
          const result = spawnSync(
              biome,
              ['lint', '--config-path', dashboardRoot, probe],
              {cwd: dashboardRoot, encoding: 'utf8'},
          );
          assert.equal(result.status === 1, rejected,
              `${specifier}: ${result.stdout}${result.stderr}`);
          if (rejected) {
            assert.match(result.stdout + result.stderr, /noRestrictedImports/);
          }
        }
      } finally {
        fs.rmSync(probeDirectory, {recursive: true, force: true});
      }
    });

it('passes on template anchors and ids that start with a hash', () => {
  const root = dashboard({
    'views/HomeView.vue':
        '<template><a href="#main">Skip</a><h1 id="main">Home</h1></template>\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('passes on a hex-looking anchor fragment and a hex-looking id selector',
    () => {
      const root = dashboard({
        'views/HomeView.vue': '<template><a href="#fade">Go</a></template>\n',
        'views/theme.css': '#fade { margin: 0; }\n#add-button { padding: 0; }\n',
      });
      const result = run(root);
      assert.equal(result.status, 0, result.stderr);
    });

it('fails on a named CSS color in a declaration', () => {
  const root = dashboard({
    'views/HomeView.vue': '<style scoped>\n.a { color: red; }\n</style>\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /HomeView\.vue:2: color literal "red"/);
});

it('fails on a named color inside a shorthand declaration', () => {
  const root = dashboard({
    'views/HomeView.vue': '<template><div style="border: 1px solid tomato" /></template>\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /color literal "tomato"/);
});

it('passes on Tailwind classes that name a color', () => {
  const root = dashboard({
    'views/HomeView.vue':
        '<template><div class="text-red-500 bg-blue-600 border-green-400" /></template>\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('passes on url() and var() values that contain a color word', () => {
  const root = dashboard({
    'views/theme.css':
        '.a { background: url(red.png); color: var(--red-500); }\n' +
        '.b { background: url("white.svg"); }\n',
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stderr);
});

it('passes on keyword values that are not colors', () => {
  const root = dashboard({
    'views/theme.css': '.a { color: inherit; background: none; border: 0; }\n',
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
  const result = run(root,
      {'spec-colocation': [`${SRC}/composables/useThing.spec.ts`]});
  assert.equal(result.status, 1);
  assert.match(result.stderr, /no longer violates the rule/);
  assert.match(result.stderr, /baseline only shrinks/);
});

it('the committed baseline matches the repository', () => {
  const result = spawnSync(process.execPath, [script], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
});
