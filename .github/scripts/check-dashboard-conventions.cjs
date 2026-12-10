#!/usr/bin/env node

// Dashboard conventions that Biome and vue-tsc cannot express.
//
// Rules, all from `.agents/contexts/dashboard.md`:
//   locale-parity     every locale file carries the same keys as `en.json`
//   spec-colocation   Vitest tests are named `*.spec.ts` and sit next to the
//                     module they test
//   design-tokens     no color literal outside `src/style.css` (tokens) and
//                     `src/components/ui` (vendored components)
//
// Baseline: `dashboard-conventions-baseline.json` lists the files that broke a
// rule before it existed. The baseline only shrinks: when a listed file no
// longer breaks the rule, this check fails until the entry is deleted.

'use strict';

const fs = require('node:fs');
const path = require('node:path');
const ts = require('../../apps/rook/dashboard/node_modules/typescript');

let ROOT = path.resolve(__dirname, '../..');
let BASELINE = path.join(__dirname, 'dashboard-conventions-baseline.json');
const CONVENTION = '.agents/contexts/dashboard.md';
const DASHBOARD = 'apps/rook/dashboard';
const SOURCE = path.join(DASHBOARD, 'src');

const SOURCE_EXTENSIONS = new Set(['.vue', '.ts', '.tsx', '.js', '.css']);
const SPEC_PATTERN = /\.(spec|test)\.[cm]?[jt]sx?$/;
const SPEC_NAME = /\.spec\.ts$/;
const TEST_DIRECTORIES = new Set(['__tests__', 'tests']);

// A color literal, not every `#` character. A hash counts only when it sits in a
// value position (`:`, `(`, `,`, a quote or `[`), so `href="#fade"` and the CSS
// selector `#add-button` stay out. The guard after the hash keeps `#abcdefg` out.
const COLOR_LITERAL =
    /(?:[\s:(,'\[])(#[0-9a-fA-F]{3,4}\b|#[0-9a-fA-F]{6}\b|#[0-9a-fA-F]{8}\b)|\b(?:rgba?|hsla?|oklch|oklab)\s*\(/;

// CSS named colors are literals too, but only inside a declaration value. A
// Tailwind class such as `text-red-500` is not a color literal, so the match
// requires a color-bearing property followed by `:`.
const NAMED_COLORS = new Set(
    ('aliceblue antiquewhite aqua aquamarine azure beige bisque black ' +
        'blanchedalmond blue blueviolet brown burlywood cadetblue chartreuse ' +
        'chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan '
        +
        'darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta ' +
        'darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen '
        +
        'darkslateblue darkslategray darkslategrey darkturquoise darkviolet ' +
        'deeppink deepskyblue dimgray dimgrey dodgerblue firebrick floralwhite '
        +
        'forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green ' +
        'greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender '
        +
        'lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan ' +
        'lightgoldenrodyellow lightgray lightgreen lightgrey lightpink ' +
        'lightsalmon lightseagreen lightskyblue lightslategray lightslategrey '
        +
        'lightsteelblue lightyellow lime limegreen linen magenta maroon ' +
        'mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen '
        +
        'mediumslateblue mediumspringgreen mediumturquoise mediumvioletred ' +
        'midnightblue mintcream mistyrose moccasin navajowhite navy oldlace ' +
        'olive olivedrab orange orangered orchid palegoldenrod palegreen ' +
        'paleturquoise palevioletred papayawhip peachpuff peru pink plum ' +
        'powderblue purple rebeccapurple red rosybrown royalblue saddlebrown ' +
        'salmon sandybrown seagreen seashell sienna silver skyblue slateblue ' +
        'slategray slategrey snow springgreen steelblue tan teal thistle tomato '
        +
        'turquoise violet wheat white whitesmoke yellow yellowgreen').split(
        ' '),
);
const COLOR_PROPERTY =
    /(?:^|[;{\s"'])(?:color|background(?:-color)?|border(?:-(?:top|right|bottom|left))?(?:-color)?|outline(?:-color)?|fill|stroke|box-shadow|text-shadow|caret-color|accent-color|column-rule-color|text-decoration-color)\s*:\s*([^;{}\n]*)/gi;
const IGNORED_VALUE = /(?:url|var)\([^)]*\)/gi;

function namedColor(value) {
  for (const word of
  value.replace(IGNORED_VALUE, ' ').toLowerCase().match(/[a-z]+/g) ?? []) {
    if (NAMED_COLORS.has(word)) {
      return word;
    }
  }
  return null;
}

function walk(directory, accept) {
  const entries = fs.readdirSync(path.join(ROOT, directory),
      {withFileTypes: true});
  const files = [];
  for (const entry of entries) {
    const relative = path.posix.join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...walk(relative, accept));
    } else if (accept(relative)) {
      files.push(relative);
    }
  }
  return files.sort();
}

function readJson(relative) {
  return JSON.parse(fs.readFileSync(path.join(ROOT, relative), 'utf8'));
}

function flatten(value, prefix = '', keys = []) {
  for (const [key, child] of Object.entries(value)) {
    const full = prefix ? `${prefix}.${key}` : key;
    if (child && typeof child === 'object' && !Array.isArray(child)) {
      flatten(child, full, keys);
    } else {
      keys.push(full);
    }
  }
  return keys;
}

function localeParity() {
  const directory = path.join(SOURCE, 'locales');
  const reference = 'en.json';
  const base = new Set(
      flatten(readJson(path.posix.join(directory, reference))));
  const errors = [];
  for (const name of fs.readdirSync(path.join(ROOT, directory)).sort()) {
    if (!name.endsWith('.json') || name === reference) {
      continue;
    }
    const file = path.posix.join(directory, name);
    const keys = new Set(flatten(readJson(file)));
    for (const key of [...base].sort()) {
      if (!keys.has(key)) {
        errors.push(
            `${file}: missing key "${key}" (present in ${reference})\n` +
            `    Use: add the key to ${name} in the same change\n` +
            `    Convention: ${CONVENTION} · rule: locale-parity`,
        );
      }
    }
    for (const key of [...keys].sort()) {
      if (!base.has(key)) {
        errors.push(
            `${file}: key "${key}" does not exist in ${reference}\n` +
            `    Use: remove the key, or add it to ${reference}\n` +
            `    Convention: ${CONVENTION} · rule: locale-parity`,
        );
      }
    }
  }
  return errors;
}

function specColocation() {
  const sources = walk(
      SOURCE,
      (file) => SOURCE_EXTENSIONS.has(path.extname(file)) || SPEC_PATTERN.test(
          file),
  );
  const errors = [];
  for (const file of
      sources.filter((candidate) => SPEC_PATTERN.test(candidate))) {
    const directory = path.posix.dirname(file);
    if (!SPEC_NAME.test(file)) {
      const base = path.posix.basename(file).replace(SPEC_PATTERN, '');
      errors.push(
          `${file}: test file is not named *.spec.ts\n` +
          `    Use: rename it to ${base}.spec.ts\n` +
          `    Convention: ${CONVENTION} · rule: spec-colocation`,
      );
    }
    if (directory.split('/').some((part) => TEST_DIRECTORIES.has(part))) {
      errors.push(
          `${file}: test file lives in a dedicated tests directory\n` +
          '    Use: move it next to the module it tests\n' +
          `    Convention: ${CONVENTION} · rule: spec-colocation`,
      );
    }
  }
  return errors;
}

function parentRelativeDynamicImports() {
  const files = walk(SOURCE,
      (file) => SOURCE_EXTENSIONS.has(path.extname(file)));
  const errors = [];
  for (const file of files) {
    const source = ts.createSourceFile(
        file,
        fs.readFileSync(path.join(ROOT, file), 'utf8'),
        ts.ScriptTarget.Latest,
        true,
    );

    function visit(node) {
      if (
          ts.isCallExpression(node) &&
          node.expression.kind === ts.SyntaxKind.ImportKeyword &&
          node.arguments.length === 1 &&
          (ts.isTemplateExpression(node.arguments[0]) ||
              ts.isNoSubstitutionTemplateLiteral(node.arguments[0])) &&
          /^(?:\.\/)?\.\.(?:\/|$)/.test(
              ts.isTemplateExpression(node.arguments[0])
                  ? node.arguments[0].head.text
                  : node.arguments[0].text,
          )
      ) {
        const {line} = source.getLineAndCharacterOfPosition(
            node.getStart(source));
        errors.push(
            `${file}:${line + 1}: parent-relative dynamic import\\n` +
            '    Use: an @/ alias or a same-directory ./ import\\n' +
            `    Convention: ${CONVENTION} · rule: parent-relative-dynamic-imports`,
        );
      }
      ts.forEachChild(node, visit);
    }

    visit(source);
  }
  return errors;
}

function designTokens() {
  const files = walk(SOURCE,
      (file) => SOURCE_EXTENSIONS.has(path.extname(file)))
      .filter((file) => !file.startsWith(
          path.posix.join(SOURCE, 'components/ui') + '/'))
      .filter((file) => file !== path.posix.join(SOURCE, 'style.css'));
  const errors = [];
  for (const file of files) {
    const lines = fs.readFileSync(path.join(ROOT, file), 'utf8').split('\n');
    lines.forEach((line, index) => {
      const match = line.match(COLOR_LITERAL);
      if (match) {
        errors.push(
            `${file}:${index + 1}: color literal ${JSON.stringify(
                match[1] ?? match[0].trim())}\n` +
            '    Use: a token from src/style.css (bg-background, text-foreground, …)\n'
            +
            `    Convention: ${CONVENTION} · rule: design-tokens`,
        );
      }
      for (const property of line.matchAll(COLOR_PROPERTY)) {
        const named = namedColor(property[1]);
        if (named) {
          errors.push(
              `${file}:${index + 1}: color literal ${JSON.stringify(named)}\n` +
              '    Use: a token from src/style.css (bg-background, text-foreground, …)\n'
              +
              `    Convention: ${CONVENTION} · rule: design-tokens`,
          );
        }
      }
    });
  }
  return errors;
}

const RULES = {
  'locale-parity': localeParity,
  'spec-colocation': specColocation,
  'parent-relative-dynamic-imports': parentRelativeDynamicImports,
  'design-tokens': designTokens,
};

function loadBaseline() {
  const data = JSON.parse(fs.readFileSync(BASELINE, 'utf8'));
  return new Map(
      Object.entries(data.allow).map(([rule, files]) => [rule, new Set(files)]),
  );
}

function parseArgs(argv) {
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (flag === '--root' && value) {
      ROOT = path.resolve(value);
      index += 1;
    } else if (flag === '--baseline' && value) {
      BASELINE = path.resolve(value);
      index += 1;
    } else {
      throw new Error(`Unknown argument: ${flag}`);
    }
  }
}

function check() {
  const baseline = loadBaseline();
  const errors = [];
  for (const [rule, run] of Object.entries(RULES)) {
    const allowed = baseline.get(rule) ?? new Set();
    const violations = run();
    const seen = new Set();
    for (const violation of violations) {
      const file = violation.slice(0, violation.indexOf(':'));
      if (allowed.has(file)) {
        seen.add(file);
        continue;
      }
      errors.push(violation);
    }
    for (const file of [...allowed].sort()) {
      if (!seen.has(file)) {
        errors.push(
            `${path.relative(ROOT,
                BASELINE)}: ${rule} lists ${file}, but it no longer ` +
            'violates the rule\n' +
            '    Delete the entry: the baseline only shrinks.\n' +
            `    Convention: ${CONVENTION} · rule: ${rule}`,
        );
      }
    }
  }
  return errors;
}

const errors = (() => {
  try {
    parseArgs(process.argv.slice(2));
    return check();
  } catch (error) {
    return [`check-dashboard-conventions: ${error.message}`];
  }
})();
if (errors.length > 0) {
  process.stderr.write(`${errors.join('\n\n')}\n\n`);
  process.stderr.write(`${errors.length} dashboard convention violation(s).\n`);
  process.exit(1);
}
process.stdout.write('Dashboard conventions passed.\n');
