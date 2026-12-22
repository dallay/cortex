'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const {spawnSync} = require('node:child_process');
const {test} = require('node:test');

const release = fs.readFileSync(path.join(__dirname, '../workflows/release.yml'), 'utf8');
const ci = fs.readFileSync(path.join(__dirname, '../workflows/ci.yml'), 'utf8');
const publisher = path.join(__dirname, 'publish-rook-docker-images.sh');
function job(workflow, id) {
  return workflow.match(new RegExp(
      '^  ' + id + ':\\n([\\s\\S]*?)(?=^  [a-z-]+:|(?![\\s\\S]))', 'm'))?.[1] || '';
}
const sha = 'a'.repeat(40);
const version = '9.8.7';
const name = 'ghcr.io/dallay/rook';
const arch = ['amd64', 'arm64'];
const config = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 1).repeat(64)]));
const child = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 3).repeat(64)]));
const indexDigest = 'sha256:' + '5'.repeat(64);
function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-index-test-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  const bin = path.join(root, 'bin');
  fs.mkdirSync(bin);
  for (const a of arch) {
    const dir = path.join(root, 'images', 'container-rook-' + a);
    fs.mkdirSync(dir, {recursive: true});
    const tar = path.join(dir, 'rook-' + a + '.tar');
    fs.writeFileSync(tar, a);
    fs.writeFileSync(tar + '.sha256', crypto.createHash('sha256').update(a).digest('hex') + '\n');
  }
  const statePath = path.join(root, 'state.json');
  const log = path.join(root, 'writes.jsonl');
  const state = {images: {}, refs: {}, manifests: {}, archive: {}, failures: {}, writes: []};
  for (const a of arch) {
    state.archive[a] = {Id: config[a], Os: 'linux', Architecture: a,
      Config: {User: 'rook', Labels: {'org.opencontainers.image.revision': sha,
        'org.opencontainers.image.version': version,
        'org.opencontainers.image.source': 'https://github.com/dallay/cortex'}}};
  }
  const manifest = (a) => ({schemaVersion: 2, mediaType: 'application/vnd.oci.image.manifest.v1+json',
    config: {digest: config[a]}, layers: []});
  const index = (digests = child) => ({schemaVersion: 2, mediaType: 'application/vnd.oci.image.index.v1+json',
    manifests: arch.map((a) => ({mediaType: 'application/vnd.oci.image.manifest.v1+json',
      digest: digests[a], platform: {os: 'linux', architecture: a}}))});
  const existing = () => {
    for (const a of arch) state.manifests[child[a]] = manifest(a);
    state.manifests[indexDigest] = index();
    state.refs[name + ':' + version] = indexDigest;
  };
  fs.writeFileSync(path.join(bin, 'docker'), `#!/usr/bin/env node
const fs=require('node:fs');
const s=JSON.parse(fs.readFileSync(process.env.TEST_STATE));
const a=process.argv.slice(2);
const save=()=>fs.writeFileSync(process.env.TEST_STATE,JSON.stringify(s));
const fail=(msg)=>{console.error(msg);process.exit(1);};
const write=(msg)=>fs.appendFileSync(process.env.TEST_WRITES, JSON.stringify(msg)+'\\n');
const flag=(f)=>a[a.indexOf(f)+1];
const digest=(ref)=>ref.includes('@')?ref.split('@').at(-1):s.refs[ref];
if(a[0]==='load'){
  const arch=flag('--input').match(/rook-(amd64|arm64)\\.tar$/)[1];
  s.images['rook:release-validation-'+arch]=s.archive[arch]; save();
}else if(a[0]==='image'&&a[1]==='inspect'){
  const image=a.find(x=>x.startsWith('rook:'));
  if(!s.images[image])fail('no image');
  console.log(JSON.stringify(s.images[image]));
}else if(a[0]==='tag'){
  s.images[a[2]]=s.images[a[1]]; save(); write(a);
}else if(a[0]==='push'){
  const image=s.images[a[1]];
  const d=image.Architecture==='amd64'?'sha256:'+'3'.repeat(64):'sha256:'+'4'.repeat(64);
  s.manifests[d]={schemaVersion:2,mediaType:'application/vnd.oci.image.manifest.v1+json',config:{digest:image.Id},layers:[]};
  s.refs[a[1]]=d; save(); write(a);
}else if(a[0]==='buildx'&&a[1]==='imagetools'&&a[2]==='inspect'){
  const ref=a.find(x=>x.startsWith('ghcr.io/')||x.startsWith('docker.io/'));
  if(s.failures[ref])fail(s.failures[ref]);
  const d=digest(ref);
  if(!s.manifests[d])fail(ref+': not found');
  if(a.includes('--raw')) console.log(JSON.stringify(s.manifests[d]));
  else console.log(d);
}else if(a[0]==='buildx'&&a[1]==='imagetools'&&a[2]==='create'){
  const dest=flag('--tag');const refs=a.slice(a.indexOf('--tag')+2);
  if(refs.length===1){s.refs[dest]=digest(refs[0]);}
  else{
    const manifests=refs.map(ref=>{const d=digest(ref); const c=s.manifests[d].config.digest;
      return {mediaType:'application/vnd.oci.image.manifest.v1+json', digest:d,
        platform:{os:'linux',architecture:c==='sha256:'+'1'.repeat(64)?'amd64':'arm64'}};});
    const d='sha256:'+'5'.repeat(64);
    if(s.corruptIndex)manifests[1].platform.architecture='amd64';
    s.manifests[d]={schemaVersion:2,mediaType:'application/vnd.oci.image.index.v1+json',manifests};
    s.refs[dest]=d;
  }
  save();write(a);
}else fail('Unexpected: '+JSON.stringify(a));
`, {mode: 0o755});
  // The actual alias helper calls git ls-remote; return only synthetic tags.
  fs.writeFileSync(path.join(bin, 'git'), '#!/bin/sh\nprintf "%s\\trefs/tags/rook@v9.8.7\\n" "' + sha + '"\n', {mode:0o755});
  const run = (registry = 'ghcr') => {
    fs.writeFileSync(statePath, JSON.stringify(state));
    return spawnSync('bash', [publisher], {cwd: root, encoding:'utf8',
      env:{...process.env,PATH:bin+path.delimiter+process.env.PATH,
        TEST_STATE:statePath,TEST_WRITES:log,REGISTRY:registry,
        DOCKERHUB_USER:'dallay',VERSION:version,TAG:'rook@v'+version,SHA:sha,
        GITHUB_STEP_SUMMARY:path.join(root,'summary')}});
  };
  return {root,state,run,existing,index,manifest,
    writes:()=>fs.existsSync(log)?fs.readFileSync(log,'utf8').trim().split('\n').map(JSON.parse):[],
    result:()=>JSON.parse(fs.readFileSync(statePath,'utf8'))};
}

test('PR and release test native amd64 + arm64 and publication waits for both smoke tests', () => {
  for (const body of [job(ci,'rook-image'),job(release,'validate-docker')]) {
    assert.match(body,/arch: amd64[\s\S]*?os: ubuntu-22\.04[\s\S]*?arch: arm64[\s\S]*?os: ubuntu-22\.04-arm/);
    assert.match(body,/smoke-rook-container\.sh/);
    assert.doesNotMatch(body,/continue-on-error: true/);
  }
  assert.match(job(ci,'required'),/^      - rook-image$/m);
  assert.match(job(release,'publish-docker'),/needs: \[ release-please, validate-docker, publication-config \]/);
  assert.match(job(release,'publish-docker'),/publish-rook-docker-images\.sh/);
  assert.doesNotMatch(job(release,'build-binaries'),/aarch64-unknown-linux-gnu/);
  assert.match(job(release,'publish-npm-platform'),/package: \[ rook-darwin-arm64, rook-darwin-x64, rook-linux-x64, rook-windows-x64 \]/);
});

test('missing ARM64 artifact and invalid ARM64 metadata fail before any registry write', (t) => {
  const f = fixture(t);
  fs.rmSync(path.join(f.root,'images/container-rook-arm64/rook-arm64.tar'));
  let out = f.run();
  assert.notEqual(out.status,0);
  assert.match(out.stderr,/arm64/);
  assert.deepEqual(f.writes(),[]);
  fs.writeFileSync(path.join(f.root,'images/container-rook-arm64/rook-arm64.tar'),'arm64');
  f.state.archive.arm64.Architecture='amd64';
  out=f.run();
  assert.notEqual(out.status,0);
  assert.match(out.stderr,/arm64/);
  assert.deepEqual(f.writes(),[]);
});

test('old single-architecture immutable version is rejected with zero writes', (t) => {
  const f=fixture(t);
  f.state.manifests[child.amd64]=f.manifest('amd64');
  f.state.refs[name+':'+version]=child.amd64;
  const out=f.run();
  assert.notEqual(out.status,0);
  assert.match(out.stderr,/index|manifest|platform/i);
  assert.deepEqual(f.writes(),[]);
});

test('authorization failures and conflicting architecture staging tags never trigger a write', (t) => {
  const f=fixture(t);
  f.state.failures[name+':'+version]='unauthorized: manifest not found';
  let out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/unauthorized/i);assert.deepEqual(f.writes(),[]);
  delete f.state.failures[name+':'+version];
  f.state.manifests[child.arm64]=f.manifest('amd64');
  f.state.refs[name+':'+version+'-arm64']=child.arm64;
  out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/different.*contents|config/i);assert.deepEqual(f.writes(),[]);
});

test('new canonical version uses the two verified digest references, and aliases copy only the index', (t) => {
  const f=fixture(t);
  const out=f.run();
  assert.equal(out.status,0,out.stderr);
  const writes=f.writes();
  assert.deepEqual(writes.filter(w=>w[0]==='push').map(w=>w[1]).sort(),
    [name+':'+version+'-amd64',name+':'+version+'-arm64']);
  const create=writes.find(w=>w.includes(name+':'+version)&&w.includes('create'));
  assert.ok(create);
  assert.deepEqual(create.slice(-2).sort(),arch.map(a=>name+'@'+child[a]).sort());
  for(const alias of ['9.8','latest']){
    const copy=writes.find(w=>w.includes(name+':'+alias)&&w.includes('create'));
    assert.equal(copy.at(-1),name+'@'+indexDigest);
    assert.equal(f.result().refs[name+':'+alias],indexDigest);
  }
});

test('idempotent existing version verifies both children, never overwrites version and only updates aliases', (t) => {
  const f=fixture(t);f.existing();
  const out=f.run();assert.equal(out.status,0,out.stderr);
  assert.ok(!f.writes().some(w=>w.includes(name+':'+version)||w[0]==='push'));
  assert.ok(f.writes().some(w=>w.includes(name+':latest')));
});

test('wrong platform in existing or newly created index prevents alias publication', (t) => {
  const existing=fixture(t);existing.existing();
  existing.state.manifests[indexDigest].manifests[1].platform.architecture='amd64';
  let out=existing.run();assert.notEqual(out.status,0);assert.match(out.stderr,/index|platform/i);assert.deepEqual(existing.writes(),[]);
  const fresh=fixture(t);fresh.state.corruptIndex=true;
  out=fresh.run();assert.notEqual(out.status,0);assert.match(out.stderr,/index|platform/i);
  assert.ok(!fresh.writes().some(w=>w.includes(name+':latest')||w.includes(name+':9.8')));
});

test('corrupted ARM64 checksum fails before any registry write', (t) => {
  const f=fixture(t);
  fs.writeFileSync(path.join(f.root,'images/container-rook-arm64/rook-arm64.tar'),'changed');
  const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/arm64.*checksum mismatch/i);
  assert.deepEqual(f.writes(),[]);
});

test('rejects a mislabeled CPU variant in an existing version without aliases or mutation', (t) => {
  const f=fixture(t);f.existing();
  f.state.manifests[indexDigest].manifests[1].platform.variant='v7';
  const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/index|platform/i);
  assert.deepEqual(f.writes(),[]);
});

test('Docker Hub uses the same validated two-platform index and immutable references', (t) => {
  const f=fixture(t);
  const out=f.run('dockerhub');
  assert.equal(out.status,0,out.stderr);
  const repository='docker.io/dallay/rook';
  const writes=f.writes();
  assert.deepEqual(writes.filter(w=>w[0]==='push').map(w=>w[1]).sort(),
    [repository+':'+version+'-amd64',repository+':'+version+'-arm64']);
  assert.equal(f.result().refs[repository+':latest'],indexDigest);
});
