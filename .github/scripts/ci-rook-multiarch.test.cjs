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
const smoke = fs.readFileSync(path.join(__dirname, 'smoke-rook-container.sh'), 'utf8');
function job(workflow, id) {
  return workflow.match(new RegExp(
      '^  ' + id + ':\\n([\\s\\S]*?)(?=^  [a-z0-9-]+:|(?![\\s\\S]))', 'm'))?.[1] || '';
}
const sha = 'a'.repeat(40);
const version = '9.8.7';
const name = 'ghcr.io/dallay/rook';
const arch = ['amd64', 'arm64'];
const config = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 1).repeat(64)]));
const child = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 3).repeat(64)]));
const indexDigest = 'sha256:' + '5'.repeat(64);
const stageIndex = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 6).repeat(64)]));
const attestation = Object.fromEntries(arch.map((a, i) => [a, 'sha256:' + String(i + 8).repeat(64)]));
function attestedDescriptor(a) {
  return {mediaType: 'application/vnd.oci.image.manifest.v1+json',
    digest: attestation[a], platform: {os: 'unknown', architecture: 'unknown'},
    annotations: {'vnd.docker.reference.type': 'attestation-manifest',
      'vnd.docker.reference.digest': child[a]}};
}
function attestedManifest() {
  return {schemaVersion:2, mediaType:'application/vnd.oci.image.manifest.v1+json',
    config:{mediaType:'application/vnd.oci.image.config.v1+json',
      digest:'sha256:'+'b'.repeat(64),size:167},
    layers:[{mediaType:'application/vnd.in-toto+json',digest:'sha256:'+'c'.repeat(64),size:12,
      annotations:{'in-toto.io/predicate-type':'https://slsa.dev/provenance/v1'}}]};
}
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
      RootFS: {Type:'layers', Layers:['sha256:'+'d'.repeat(64),'sha256:'+'e'.repeat(64)]},
      Config: {User: 'rook', Labels: {'org.opencontainers.image.revision': sha,
        'org.opencontainers.image.version': version,
        'org.opencontainers.image.source': 'https://github.com/dallay/cortex'}}};
  }
  const manifest = (a) => ({schemaVersion: 2, mediaType: 'application/vnd.oci.image.manifest.v1+json',
    config: {digest: config[a]}, layers: [{digest:'sha256:'+'f'.repeat(64)},{digest:'sha256:'+'0'.repeat(64)}]});
  const index = (digests = child) => ({schemaVersion: 2, mediaType: 'application/vnd.oci.image.index.v1+json',
    manifests: arch.map((a) => ({mediaType: 'application/vnd.oci.image.manifest.v1+json',
      digest: digests[a], platform: {os: 'linux', architecture: a}}))});
  const existing = () => {
    for (const a of arch) {
      state.manifests[child[a]] = manifest(a);
      state.refs[name + ':' + version + '-' + a] = child[a];
    }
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
  s.manifests[d]={schemaVersion:2,mediaType:'application/vnd.oci.image.manifest.v1+json',config:{digest:image.Id},layers:[{digest:'sha256:'+'f'.repeat(64)},{digest:'sha256:'+'0'.repeat(64)}]};
  if(s.provenance) {
    const n=image.Architecture==='amd64'?0:1;
    const i='sha256:'+String(n+6).repeat(64), ad='sha256:'+String(n+8).repeat(64);
    s.manifests[ad]=${JSON.stringify(attestedManifest())};
    s.manifests[i]={schemaVersion:2,mediaType:'application/vnd.oci.image.index.v1+json',manifests:[
      {mediaType:'application/vnd.oci.image.manifest.v1+json',digest:d,platform:{os:'linux',architecture:image.Architecture}},
      {mediaType:'application/vnd.oci.image.manifest.v1+json',digest:ad,platform:{os:'unknown',architecture:'unknown'},
        annotations:{'vnd.docker.reference.type':'attestation-manifest','vnd.docker.reference.digest':d}}]};
    s.refs[a[1]]=i;
  } else s.refs[a[1]]=d;
  save(); write(a);
}else if(a[0]==='buildx'&&a[1]==='imagetools'&&a[2]==='inspect'){
  const ref=a.find(x=>x.startsWith('ghcr.io/')||x.startsWith('docker.io/'));
  if(s.failures[ref])fail(s.failures[ref]);
  const d=digest(ref);
  if(!s.manifests[d])fail(ref+': not found');
  if(a.includes('--raw')) process.stdout.write(JSON.stringify(s.manifests[d])+(s.trailingLf?.includes(d)?'\\n':''));
  else console.log(d);
}else if(a[0]==='buildx'&&a[1]==='imagetools'&&a[2]==='create'){
  const dest=flag('--tag');const refs=a.slice(a.indexOf('--tag')+2);
  if(refs.length===1){s.refs[dest]=digest(refs[0]);}
  else{
    let manifests=refs.flatMap(ref=>{const d=digest(ref); const m=s.manifests[d];
      if(m.manifests)return m.manifests;
      const c=m.config.digest;
      return [{mediaType:'application/vnd.oci.image.manifest.v1+json', digest:d,
        platform:{os:'linux',architecture:c==='sha256:'+'1'.repeat(64)?'amd64':'arm64'}}];});
    const d='sha256:'+'5'.repeat(64);
    if(s.corruptIndex)manifests[1].platform.architecture='amd64';
    if(s.dropAttestation)manifests=manifests.filter(m=>m.platform.os!=='unknown');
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
        DOCKERHUB_USER:'different-ci-login',VERSION:version,TAG:'rook@v'+version,SHA:sha,
        GITHUB_STEP_SUMMARY:path.join(root,'summary')}});
  };
  return {root,state,run,existing,index,manifest,
    writes:()=>fs.existsSync(log)?fs.readFileSync(log,'utf8').trim().split('\n').map(JSON.parse):[],
    result:()=>JSON.parse(fs.readFileSync(statePath,'utf8'))};
}

test('PR and release test native amd64 + arm64 and publication waits for both smoke tests', () => {
  const ciImage=job(ci,'rook-image');
  assert.match(ciImage,/arch: amd64[\s\S]*?os: ubuntu-22\.04[\s\S]*?arch: arm64[\s\S]*?os: ubuntu-22\.04-arm/);
  const validation=job(release,'validate-docker');
  assert.match(validation,/arch: amd64[\s\S]*?os: ubuntu-26\.04[\s\S]*?arch: arm64[\s\S]*?os: ubuntu-26\.04-arm/);
  assert.match(validation,/needs: \[ release-please, build-binaries, build-docker-arm64 \]/);
  assert.match(validation,/--provenance=mode=min/);
  assert.match(validation,/name: docker-rook-linux-arm64/);
  const arm=job(release,'build-docker-arm64');
  assert.match(arm,/runs-on: ubuntu-22\.04-arm/);
  assert.match(arm,/cargo build --locked --release --target aarch64-unknown-linux-gnu -p rook/);
  assert.match(arm,/name: docker-rook-linux-arm64/);
  for (const body of [ciImage,validation]) {
    assert.match(body,/smoke-rook-container\.sh/);
    assert.doesNotMatch(body,/continue-on-error: true/);
  }
  assert.match(job(ci,'required'),/^      - rook-image$/m);
  assert.match(job(release,'publish-docker'),/needs: \[ release-please, validate-docker, publication-config, recover-rook-artifacts \]/);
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

test('preserves both BuildKit provenance-bearing staging indexes and their exact attestation links', (t) => {
  const f=fixture(t);f.state.provenance=true;
  const out=f.run();assert.equal(out.status,0,out.stderr);
  const created=f.writes().find(w=>w.includes(name+':'+version)&&w.includes('create'));
  assert.deepEqual(created.slice(-2).sort(),arch.map(a=>name+'@'+stageIndex[a]).sort());
  const manifests=f.result().manifests[indexDigest].manifests;
  assert.equal(manifests.length,4);
  for(const a of arch){
    assert.ok(manifests.some(m=>m.digest===child[a]&&m.platform.architecture===a));
    assert.deepEqual(manifests.find(m=>m.digest===attestation[a]),attestedDescriptor(a));
  }
  assert.equal(f.result().refs[name+':latest'],indexDigest);
});

test('rejects unknown, unassociated, or executable attestation descriptors before any write', (t) => {
  for(const corruption of ['unknown','unassociated','image-layer','subject']){
    const f=fixture(t);f.existing();
    const d=attestedDescriptor('amd64');
    const manifest=attestedManifest();
    if(corruption==='unknown')delete d.annotations;
    if(corruption==='unassociated')d.annotations['vnd.docker.reference.digest']='sha256:'+'d'.repeat(64);
    if(corruption==='image-layer')manifest.layers[0].mediaType='application/vnd.oci.image.layer.v1.tar+gzip';
    if(corruption==='subject')manifest.subject={digest:'sha256:'+'d'.repeat(64)};
    f.state.manifests[indexDigest].manifests.push(d);
    f.state.manifests[d.digest]=manifest;
    const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/index|attestation|platform/i);
    assert.deepEqual(f.writes(),[]);
  }
});

test('rejects a newly created index that has lost verified stage attestations before aliases', (t) => {
  const f=fixture(t);f.state.provenance=true;f.state.dropAttestation=true;
  const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/attestation|digest|index/i);
  assert.ok(!f.writes().some(w=>w.includes(name+':latest')||w.includes(name+':9.8')));
  Object.assign(f.state,f.result());
  const before=f.writes();
  const retry=f.run();assert.notEqual(retry.status,0);assert.match(retry.stderr,/attestation|digest|index/i);
  assert.deepEqual(f.writes(),before);
});

test('rejects existing canonical index if a staging source is missing', (t) => {
  const f=fixture(t);f.existing();
  delete f.state.refs[name+':'+version+'-arm64'];
  const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/stage|index/i);
  assert.deepEqual(f.writes(),[]);
});

test('rejects a matching config digest with empty or truncated runnable layers', (t) => {
  for (const count of [0,1]) {
    const f=fixture(t);f.existing();
    f.state.manifests[child.arm64].layers.length=count;
    const out=f.run();assert.notEqual(out.status,0);assert.match(out.stderr,/layer|contents/i);
    assert.deepEqual(f.writes(),[]);
  }
});

test('all smoke HTTP checks have bounded connect and total request timeouts', () => {
  const requests=[...smoke.matchAll(/docker exec "[^"]+" curl[\s\S]*?http:\/\/127\.0\.0\.1:3773\/[^)]+/g)];
  assert.equal(requests.length,3);
  for(const [request] of requests){
    assert.match(request,/--connect-timeout [1-9]\d*/);
    assert.match(request,/--max-time [1-9]\d*/);
  }
});

test('reuses an existing immutable two-platform index with legacy and OCI-artifact attestations', (t) => {
  const f=fixture(t);f.existing();
  for(const a of arch){
    const d=attestedDescriptor(a);
    const m=attestedManifest();
    if(a==='arm64'){
      m.artifactType='application/vnd.docker.attestation.manifest.v1+json';
      m.config.mediaType='application/vnd.oci.empty.v1+json';
      m.subject={digest:child[a]};
    }
    f.state.manifests[d.digest]=m;
    f.state.manifests[indexDigest].manifests.push(d);
    f.state.manifests[stageIndex[a]]={schemaVersion:2,mediaType:'application/vnd.oci.image.index.v1+json',
      manifests:[f.state.manifests[indexDigest].manifests.find(m=>m.digest===child[a]),d]};
    f.state.refs[name+':'+version+'-'+a]=stageIndex[a];
  }
  const out=f.run();assert.equal(out.status,0,out.stderr);
  assert.ok(!f.writes().some(w=>w.includes(name+':'+version)||w[0]==='push'));
  assert.equal(f.result().refs[name+':latest'],indexDigest);
});

// Docker's containerd store returns the platform manifest digest as its inspect ID,
// not the image configuration digest. Model immutable raw registry bytes.
test('containerd platform manifest identity reuses both verified stages without republishing', (t) => {
  const f=fixture(t);
  for (const a of arch) {
    const manifest=f.manifest(a);
    const digest='sha256:'+crypto.createHash('sha256').update(JSON.stringify(manifest)).digest('hex');
    f.state.archive[a].Id=digest;
    f.state.manifests[digest]=manifest;
    f.state.refs[name+':'+version+'-'+a]=digest;
  }
  const out=f.run();
  assert.equal(out.status,0,out.stderr);
  assert.ok(!f.writes().some(w=>w[0]==='push'));
  assert.equal(f.result().refs[name+':latest'],indexDigest);
});

test('containerd identity does not accept altered bytes under a claimed manifest digest', (t) => {
  const f=fixture(t);
  for (const a of arch) {
    const manifest=f.manifest(a);
    const digest='sha256:'+crypto.createHash('sha256').update(JSON.stringify(manifest)).digest('hex');
    f.state.archive[a].Id=digest;
    f.state.manifests[digest]=manifest;
    f.state.refs[name+':'+version+'-'+a]=digest;
    if(a==='amd64') manifest.config.digest=config.arm64;
  }
  const out=f.run();
  assert.notEqual(out.status,0);
  assert.match(out.stderr,/digest|contents/);
  assert.deepEqual(f.writes(),[]);
});

// Real raw registry documents may legally include a terminal LF. The digest
// covers those bytes, not a string normalized by shell command substitution.
test('containerd manifest identity preserves a trailing LF when hashing registry bytes', (t) => {
  const f=fixture(t);
  f.state.trailingLf=[];
  for (const a of arch) {
    const manifest=f.manifest(a);
    const digest='sha256:'+crypto.createHash('sha256').update(JSON.stringify(manifest)+'\n').digest('hex');
    f.state.archive[a].Id=digest;
    f.state.manifests[digest]=manifest;
    f.state.refs[name+':'+version+'-'+a]=digest;
    f.state.trailingLf.push(digest);
  }
  const out=f.run();
  assert.equal(out.status,0,out.stderr);
  assert.ok(!f.writes().some(w=>w[0]==='push'));
  assert.equal(f.result().refs[name+':latest'],indexDigest);
});
