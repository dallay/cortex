'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');
const {test} = require('node:test');

test('LCOV accepts checkout and package paths and rejects missing evidence',
    (t) => {
      const checkout = fs.mkdtempSync(path.join(os.tmpdir(), 'ci-lcov-'));
      t.after(() => fs.rmSync(checkout, {recursive: true, force: true}));
      const source = path.join(checkout, 'dashboard', 'src', 'page.ts');
      fs.mkdirSync(path.dirname(source), {recursive: true});
      fs.writeFileSync(source, '');
      const report = path.join(checkout, 'lcov.info');
      const validate = () => spawnSync(process.execPath, [
        path.join(__dirname, 'ci-lcov.cjs'), report,
      ], {cwd: checkout, env: {...process.env, LCOV_SOURCE_ROOT: 'dashboard'}});

      fs.writeFileSync(report,
          `SF:${source}\nDA:1,1\nend_of_record\nSF:src/page.ts\nend_of_record\n`);
      assert.equal(validate().status, 0);
      assert.equal((fs.readFileSync(report, 'utf8').match(
          /^SF:dashboard\/src\/page\.ts$/gm) || []).length, 2);

      for (const invalid of ['', 'SF:missing.ts\n']) {
        fs.writeFileSync(report, invalid);
        assert.equal(validate().status, 1);
      }
      fs.unlinkSync(report);
      assert.equal(validate().status, 1);
    });
