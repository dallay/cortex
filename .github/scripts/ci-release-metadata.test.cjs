'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {test} = require('node:test');

const root = path.resolve(__dirname, '../..');
const read = (file) => JSON.parse(
    fs.readFileSync(path.join(root, file), 'utf8'));
const productPath = 'apps/rook';
const npmPath = 'npm/rook/package.json';
const dashboardPath = 'package.json';
const platforms = ['darwin-arm64', 'darwin-x64', 'linux-x64', 'windows-x64'];

// Release Please resolves these paths relative to the configured package.
test('Rook release updates the wrapper, platform packages and pins', () => {
  const component = read('release-please-config.json').packages[productPath];
  const version = read('.release-please-manifest.json')[productPath];
  const wrapper = read(path.posix.join(productPath, npmPath));
  const updates = new Set(component['extra-files'].map((entry) => {
    assert.equal(entry.type, 'json');
    assert.ok(fs.existsSync(path.join(root, productPath, entry.path)),
        entry.path);
    return entry.path + ':' + entry.jsonpath;
  }));
  assert.equal(wrapper.version, version);
  assert.ok(updates.has(npmPath + ':$.version'));
  assert.ok(updates.has(dashboardPath + ':$.version'));
  assert.equal(read(path.posix.join(productPath, dashboardPath)).version, version);
  assert.deepEqual(Object.keys(wrapper.optionalDependencies).sort(),
      platforms.map((platform) => '@dallay/rook-' + platform));
  for (const platform of platforms) {
    const packageFile = 'npm/rook-' + platform + '/package.json';
    const name = '@dallay/rook-' + platform;
    assert.ok(updates.has(packageFile + ':$.version'));
    assert.ok(updates.has(npmPath + ":$.optionalDependencies['" + name + "']"));
    assert.deepEqual([read(productPath + '/' + packageFile).version,
      wrapper.optionalDependencies[name]], [version, version]);
  }
});
