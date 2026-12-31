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
      assert.match(build,
          /^concurrency:\n  group: muninn-image-\$\{\{ github\.event_name == 'pull_request' && github\.event\.pull_request\.number \|\| github\.run_id \}\}\n  cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/m);
      assert.match(build,
          /uses: docker\/setup-buildx-action@[0-9a-f]{40} # v4/);
      assert.match(build,
          /uses: docker\/build-push-action@[0-9a-f]{40} # v7/);
      assert.match(build, /platforms: linux\/\$\{\{ matrix\.arch \}\}/);
      assert.match(build, /tags: \$\{\{ env\.IMAGE \}\}/);
      assert.match(build, /load: true/);
      assert.match(build,
          /cache-from: type=gha,scope=muninn-\$\{\{ matrix\.arch \}\}/);
      assert.match(build,
          /cache-to: \$\{\{ \(github\.event_name == 'workflow_call' \|\| \(github\.event_name == 'pull_request' && github\.event\.pull_request\.head\.repo\.full_name == github\.repository\)\) && format\('type=gha,scope=muninn-\{0\},mode=max,ignore-error=true', matrix\.arch\) \|\| '' \}\}/);
      assert.doesNotMatch(build, /packages: write|docker push|secrets\.|--provenance=/);
      assert.ok(build.includes('docker image inspect "$IMAGE"'));
      assert.ok(
          build.includes('docker run --rm --network none "$IMAGE" --version'));
      assert.ok(build.includes('git rev-parse HEAD'));
    });
