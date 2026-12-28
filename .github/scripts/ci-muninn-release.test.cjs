'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {test} = require('node:test');

const read = (file) =>
    fs.readFileSync(path.join(__dirname, '../..', file), 'utf8');

test('Muninn has its own Rust version, tag and changelog', () => {
  const config = JSON.parse(read('release-please-config.json'));
  const manifest = JSON.parse(read('.release-please-manifest.json'));
  const cargo = read('apps/muninn/Cargo.toml');
  const component = config.packages['apps/muninn'];

  assert.equal(component?.component, 'muninn');
  assert.equal(component['release-type'], 'rust');
  assert.equal(component['include-component-in-tag'], true);
  assert.equal(component['tag-separator'], '@');
  assert.equal(manifest['apps/muninn'],
      cargo.match(/^version = "([^"]+)"$/m)?.[1]);
  assert.match(read('apps/muninn/' + component['changelog-path']),
      /^# Changelog/m);
});

test('Muninn builds its exact release and only publishes the tested artifacts',
    () => {
      const release = read('.github/workflows/release.yml');
      for (const output of ['release_created', 'version', 'tag_name', 'sha']) {
        assert.ok(release.includes('apps/muninn--' + output));
      }
      assert.ok(release.includes('uses: ./.github/workflows/muninn-image.yml'));
      const publisher = release.slice(
          release.indexOf('  publish-muninn-image:'));
      assert.ok(publisher.includes(
          'needs: [ release-please, build-muninn-release ]'));
      assert.ok(publisher.includes(
          "vars.MUNINN_RELEASE_PUBLICATION_ENABLED == 'true'"));
      assert.doesNotMatch(publisher, /value=latest|docker buildx build/);
      assert.match(publisher,
          /permissions:\n      contents: read\n      packages: write\n      id-token: write\n      attestations: write/);
      assert.match(publisher, /id: publish/);
      assert.match(publisher, /printf 'image=%s\\n' "\$target"/);
      assert.match(publisher, /printf 'digest=%s\\n' "\$digest"/);
      assert.match(publisher, /uses: actions\/attest-build-provenance@[0-9a-f]{40} # v4/);
      assert.match(publisher, /subject-name: \$\{\{ steps\.publish\.outputs\.image \}\}/);
      assert.match(publisher, /subject-digest: \$\{\{ steps\.publish\.outputs\.digest \}\}/);
      assert.match(publisher, /push-to-registry: true/);

      const build = read('.github/workflows/muninn-image.yml');
      assert.match(build, /pull_request:/);
      assert.match(build, /workflow_call:/);
      assert.doesNotMatch(build, /packages: write|docker push|secrets\./);
      assert.match(build, /docker build --provenance=mode=min /);
      assert.ok(
          build.includes('docker run --rm --network none "$IMAGE" --version'));
      assert.ok(build.includes('git rev-parse HEAD'));
    });
