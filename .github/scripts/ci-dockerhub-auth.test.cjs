'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {test} = require('node:test');

const scriptPath = path.join(__dirname, 'verify-rook-dockerhub-auth.cjs');
const workflowPath = path.join(__dirname, '../workflows/verify-rook-dockerhub-auth.yml');
const jwt = (access, audience = 'registry.docker.io') =>
  ['header', Buffer.from(JSON.stringify({aud: audience, exp: Math.floor(Date.now() / 1000) + 60, access})).toString('base64url'), 'signature'].join('.');
const grant = (actions, name = 'dallay/rook') => ({type: 'repository', name, actions});
const response = (token, status = 200) => ({ok: status === 200, status, json: async () => ({token})});

async function check(result) {
  const {verify} = require(scriptPath);
  return verify('fixture-user', 'fixture-value', async (url, options) => {
    assert.equal(url.origin, 'https://auth.docker.io');
    assert.equal(url.pathname, '/token');
    assert.equal(url.searchParams.get('service'), 'registry.docker.io');
    assert.equal(url.searchParams.get('scope'), 'repository:dallay/rook:pull,push');
    assert.equal(options.method, 'GET');
    assert.equal(options.redirect, 'error');
    assert.equal(options.headers.Authorization, 'Basic ' + Buffer.from('fixture-user:fixture-value').toString('base64'));
    assert.ok(options.signal instanceof AbortSignal);
    return result;
  });
}

test('requires explicit pull and push grants from the fixed Docker Hub repository', async () => {
  assert.ok(fs.existsSync(scriptPath), 'read-only registry verifier missing');
  await check(response(jwt([grant(['pull', 'push'])])));
  await assert.rejects(check(response(jwt([grant(['pull'])]))), /required registry grants/);
  await assert.rejects(check(response(jwt([grant(['pull', 'push'], 'other/rook')]))), /required registry grants/);
});

test('rejects invalid credentials, token response, audience and expired grants', async () => {
  assert.ok(fs.existsSync(scriptPath), 'read-only registry verifier missing');
  await assert.rejects(check(response('fixture', 401)), /HTTP 401/);
  await assert.rejects(check(response('fixture')), /invalid registry response/);
  await assert.rejects(check(response(jwt([grant(['pull', 'push'])], 'other.example'))), /invalid registry response/);
  const expired = ['header', Buffer.from(JSON.stringify({aud: 'registry.docker.io', exp: 0, access: [grant(['pull', 'push'])]})).toString('base64url'), 'signature'].join('.');
  await assert.rejects(check(response(expired)), /invalid registry response/);
  const {verify} = require(scriptPath);
  await assert.rejects(verify('', '', async () => assert.fail('network called without credentials')), /missing registry credentials/);
  await assert.rejects(verify('fixture-user', 'fixture-value', async () => {
    throw new Error('fixture-value must never appear in logs');
  }), {message: 'registry authentication request failed'});
});

test('only manual trusted main check enters the protected environment and passes secrets to one step', () => {
  assert.ok(fs.existsSync(workflowPath), 'protected manual verification workflow missing');
  const workflow = fs.readFileSync(workflowPath, 'utf8');
  assert.match(workflow, /^on:\s*\n  workflow_dispatch:\s*$/m);
  assert.doesNotMatch(workflow, /^  (?:push|pull_request|pull_request_target|schedule|workflow_run):/m);
  assert.match(workflow, /if: github\.ref == 'refs\/heads\/main'/);
  assert.match(workflow, /environment: release-rook-dockerhub/);
  assert.match(workflow, /permissions:\s*\n  contents: read/);
  assert.match(workflow, /persist-credentials: false/);
  assert.match(workflow, /test "\$GITHUB_REF" = refs\/heads\/main/);
  assert.equal((workflow.match(/secrets\.DOCKERHUB_TOKEN/g) || []).length, 1);
  assert.equal((workflow.match(/secrets\.DOCKERHUB_USERNAME/g) || []).length, 1);
  assert.match(workflow, /node \.github\/scripts\/verify-rook-dockerhub-auth\.cjs/);
  assert.doesNotMatch(workflow, /docker\s+(?:push|build|login)|id-token:\s*write|contents:\s*write/);
});
