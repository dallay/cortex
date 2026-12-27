#!/usr/bin/env node
'use strict';

const fs = require('node:fs');
const {createHash} = require('node:crypto');
const os = require('node:os');
const path = require('node:path');
const {spawnSync} = require('node:child_process');
const {setTimeout: delay} = require('node:timers/promises');

function errorCode(output) {
  return output.match(/\bE[A-Z0-9]{3,}\b/)?.[0];
}

function runNpm(args) {
  const result = spawnSync('npm', args, {
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
  });
  if (result.error) {
    throw new Error(`cannot start npm ${args[0]} command`);
  }
  return result;
}

function requireSuccess(result, action) {
  if (result.status !== 0) {
    const code = errorCode(`${result.stdout || ''}\n${result.stderr || ''}`);
    throw new Error(`npm ${action} failed${code ? ` (${code})` : ''}`);
  }
}

function parsePackOutput(stdout, expectedName, expectedVersion, directory) {
  let packs;
  try {
    packs = JSON.parse(stdout);
  } catch {
    throw new Error('npm pack returned invalid JSON');
  }
  if (!Array.isArray(packs) || packs.length !== 1) {
    throw new Error('npm pack did not return exactly one package');
  }
  const pack = packs[0];
  if (pack.name !== expectedName || pack.version !== expectedVersion) {
    throw new Error('local npm package name or version does not match the release');
  }
  if (typeof pack.integrity !== 'string' || !pack.integrity.startsWith('sha512-')) {
    throw new Error('npm pack did not return a SHA-512 integrity value');
  }
  if (typeof pack.filename !== 'string' || path.basename(pack.filename) !== pack.filename) {
    throw new Error('npm pack returned an invalid tarball filename');
  }
  const tarball = path.join(directory, pack.filename);
  if (!fs.statSync(tarball).isFile()) {
    throw new Error('npm pack did not create its tarball');
  }
  return {integrity: pack.integrity, tarball};
}

const bundleRecords = new Map([
  ['@dallay/rook', 'rook.json'],
  ['@dallay/rook-darwin-arm64', 'rook-darwin-arm64.json'],
  ['@dallay/rook-darwin-x64', 'rook-darwin-x64.json'],
  ['@dallay/rook-linux-x64', 'rook-linux-x64.json'],
  ['@dallay/rook-windows-x64', 'rook-windows-x64.json'],
]);

function regularBundleFile(directory, wantedName) {
  // Select an exact regular directory entry, not a path supplied by metadata.
  const entry = fs.readdirSync(directory, {withFileTypes: true})
      .find((file) => file.name === wantedName);
  if (!entry?.isFile()) {
    throw new Error('npm bundle is not a regular file in the bundle directory');
  }
  const file = path.resolve(directory, entry.name);
  if (!file.startsWith(directory + path.sep)) {
    throw new Error('npm bundle escapes the bundle directory');
  }
  return file;
}

function readBundle(packageName, packageVersion) {
  const directory = path.resolve('bundles');
  if (!fs.lstatSync(directory).isDirectory()) {
    throw new Error('npm bundle directory must not be a symlink');
  }
  const recordName = bundleRecords.get(packageName);
  if (!recordName) throw new Error('unexpected npm bundle package');
  const [pack, ...others] = JSON.parse(fs.readFileSync(
      regularBundleFile(directory, recordName), 'utf8'));
  const filename = 'dallay-' + recordName.slice(0, -5) + '-' + packageVersion + '.tgz';
  if (!pack || others.length || pack.name !== packageName ||
      pack.version !== packageVersion || pack.filename !== filename ||
      typeof pack.integrity !== 'string' || !pack.integrity.startsWith('sha512-')) {
    throw new Error('invalid validated npm bundle metadata');
  }
  const tarball = regularBundleFile(directory, filename);
  const integrity = 'sha512-' + createHash('sha512').update(fs.readFileSync(tarball)).digest('base64');
  if (integrity !== pack.integrity) {
    throw new Error('validated npm tarball checksum does not match');
  }
  return {tarball, integrity};
}

function registryIntegrity(packageName, version) {
  const result = runNpm([
    'view', `${packageName}@${version}`, 'dist.integrity', '--json',
    '--prefer-online', '--fetch-retries=0', '--fetch-timeout=10000',
  ]);
  if (result.status !== 0) {
    const output = `${result.stdout || ''}\n${result.stderr || ''}`;
    if (/\bE404\b/.test(output)) {
      return null;
    }
    const code = errorCode(output);
    throw new Error(`npm registry lookup failed${code ? ` (${code})` : ''}`);
  }
  let integrity;
  try {
    integrity = JSON.parse(result.stdout.trim());
  } catch {
    throw new Error('npm registry returned invalid integrity data');
  }
  if (typeof integrity !== 'string' || !integrity.startsWith('sha512-')) {
    throw new Error('published npm version has no SHA-512 integrity value');
  }
  return integrity;
}

async function publishTarball(packageName, packageVersion, {integrity, tarball}) {
  const existing = registryIntegrity(packageName, packageVersion);
  if (existing !== null) {
    if (existing !== integrity) {
      throw new Error(`published npm version has conflicting integrity: ${packageName}@${packageVersion}`);
    }
    console.log(`Reusing matching npm package ${packageName}@${packageVersion}`);
    return;
  }
  const published = runNpm([
    'publish', tarball, '--provenance', '--access', 'public', '--ignore-scripts',
  ]);
  requireSuccess(published, 'publish');
  if (process.env.PACKAGE_BUNDLE_DIRECTORY) {
    // A successful publish may precede visibility at the registry read endpoint.
    // Retry only explicit absence; mismatched integrity and other errors fail closed.
    for (const wait of [0, 1000, 2000, 4000, 8000, 16000]) {
      if (wait) await delay(wait);
      const observed = registryIntegrity(packageName, packageVersion);
      if (observed === integrity) return;
      if (observed !== null) {
        throw new Error(`published npm version has conflicting integrity: ${packageName}@${packageVersion}`);
      }
    }
    throw new Error('npm registry did not return the published tarball integrity');
  }
}

async function publishPackage() {
  const packageName = process.env.PACKAGE_NAME || '';
  const packageVersion = process.env.PACKAGE_VERSION || '';
  const packageDirectory = process.cwd();
  if (!/^@dallay\/[a-z0-9-]+$/.test(packageName) ||
      !/^\d+\.\d+\.\d+$/.test(packageVersion)) {
    throw new Error('package name or stable release version is invalid');
  }
  if (process.env.PACKAGE_BUNDLE_DIRECTORY) {
    if (process.env.PACKAGE_BUNDLE_DIRECTORY !== 'bundles') {
      throw new Error('only the fixed npm bundle directory is supported');
    }
    await publishTarball(packageName, packageVersion, readBundle(packageName, packageVersion));
    return;
  }
  const localPackage = JSON.parse(
      fs.readFileSync(path.join(packageDirectory, 'package.json'), 'utf8'));
  if (localPackage.name !== packageName || localPackage.version !== packageVersion) {
    throw new Error('local npm package name or version does not match the release');
  }

  const temporaryDirectory = fs.mkdtempSync(path.join(os.tmpdir(), 'rook-npm-release-'));
  try {
    const packed = runNpm([
      'pack', '--json', '--pack-destination', temporaryDirectory, packageDirectory,
    ]);
    requireSuccess(packed, 'pack');
    await publishTarball(packageName, packageVersion,
        parsePackOutput(packed.stdout, packageName, packageVersion, temporaryDirectory));
  } finally {
    fs.rmSync(temporaryDirectory, {recursive: true, force: true});
  }
}

publishPackage().catch((error) => {
  console.error(`npm package release failed: ${error.message}`);
  process.exitCode = 1;
});