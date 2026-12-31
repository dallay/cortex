#!/usr/bin/env node
// Offline validation for documentation file references across root and Rook docs.
//
// Validates deterministic local filesystem references without making network calls:
//   1. Relative markdown links resolve to existing files or directories inside the repo.
//   2. Shields.io badge `filename=` query parameters resolve to existing repo files.
//   3. Inline backticked `apps/rook/...` paths resolve to existing repo files or directories.
'use strict';

import {existsSync, readdirSync, readFileSync, statSync} from 'node:fs';
import {dirname, isAbsolute, join, relative, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

const DEFAULT_DOC_FILES = [
  'README.md',
  'apps/rook/README.md',
  'apps/rook/resources/js/README.md',
  'docs/development/dashboard.md',
];

const DEFAULT_DOC_DIRS = [
  'docs/rook',
];

const LINK_PATTERN = /!?\[[^\]]*\]\(\s*(<[^>]+>|(?:[^()\s]|\([^()\s]*\))+)(?:\s+"[^"]*")?\s*\)/g;
const SHIELDS_URL_PATTERN = /https:\/\/img\.shields\.io\/[^\s)"'>]+/g;
const INLINE_CODE_PATTERN = /`([^`\n]+)`/g;
const FENCE_PATTERN = /^\s*(`{3,}|~{3,})/;
const EXPLICIT_ROOK_PATH_PATTERN = /^apps\/rook\/(?:(?:src|resources|dashboard|e2e|tests|public)(?:\/|$)|.*\/$|.*\.[a-z0-9]+$)/i;

function findMarkdownFiles(dir) {
  if (!existsSync(dir) || !statSync(dir).isDirectory()) {
    return [];
  }
  const found = [];
  for (const entry of readdirSync(dir, {withFileTypes: true})) {
    if (entry.name.startsWith('.')) {
      continue;
    }
    const fullPath = join(dir, entry.name);
    if (entry.isDirectory()) {
      found.push(...findMarkdownFiles(fullPath));
    } else if (entry.isFile() && entry.name.endsWith('.md')) {
      found.push(fullPath);
    }
  }
  return found.sort();
}

export function collectDefaultDocFiles(repoRoot = REPO_ROOT) {
  const root = resolve(repoRoot);
  const files = new Set();
  for (const rel of DEFAULT_DOC_FILES) {
    const fullPath = resolve(root, rel);
    if (existsSync(fullPath)) {
      files.add(fullPath);
    }
  }
  for (const dir of DEFAULT_DOC_DIRS) {
    for (const fullPath of findMarkdownFiles(resolve(root, dir))) {
      files.add(fullPath);
    }
  }
  return [...files].sort();
}

function isWithinRepo(repoRoot, targetPath) {
  const rel = relative(repoRoot, targetPath);
  return rel === '' || (!rel.startsWith('..') && !isAbsolute(rel));
}

function stripFencedCodeBlocks(text) {
  const lines = text.split(/\r?\n/);
  const result = [];
  let activeFence = null;

  for (const line of lines) {
    const match = line.match(FENCE_PATTERN);
    if (match) {
      const marker = match[1];
      if (!activeFence) {
        activeFence = {char: marker[0], length: marker.length};
        result.push('');
        continue;
      }
      if (marker[0] === activeFence.char && marker.length >= activeFence.length
          && line.trim() === marker) {
        activeFence = null;
        result.push('');
        continue;
      }
    }
    result.push(activeFence ? '' : line);
  }
  return result;
}

export function validateMarkdownFile(filePath, repoRoot = REPO_ROOT) {
  const root = resolve(repoRoot);
  const absFile = resolve(filePath);
  const where = relative(root, absFile);
  const errors = [];

  if (!existsSync(absFile)) {
    errors.push(`${where}: documentation file does not exist`);
    return errors;
  }

  const text = readFileSync(absFile, 'utf8');
  const lines = stripFencedCodeBlocks(text);

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (!line) {
      continue;
    }
    const lineNumber = index + 1;

    // 1. Validate relative markdown links.
    for (const match of line.matchAll(LINK_PATTERN)) {
      const rawTarget = match[1].replace(/^<|>$/g, '');
      if (/^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(rawTarget)) {
        continue;
      }
      const cleaned = rawTarget.split('#')[0].split('?')[0];
      if (!cleaned || /[*{}<>]/.test(cleaned)) {
        continue;
      }
      if (isAbsolute(cleaned)) {
        errors.push(
            `${where}:${lineNumber}: absolute local link "${rawTarget}" is not portable`);
        continue;
      }
      const resolved = resolve(dirname(absFile), cleaned);
      if (!isWithinRepo(root, resolved)) {
        errors.push(
            `${where}:${lineNumber}: relative link "${rawTarget}" escapes repository root`);
        continue;
      }
      if (!existsSync(resolved)) {
        errors.push(
            `${where}:${lineNumber}: broken relative link "${rawTarget}"`);
      }
    }

    // 2. Validate shields.io `filename=` query parameters.
    for (const match of line.matchAll(SHIELDS_URL_PATTERN)) {
      let parsed;
      try {
        parsed = new URL(match[0]);
      } catch {
        continue;
      }
      if (!parsed.searchParams.has('filename')) {
        continue;
      }
      const filename = parsed.searchParams.get('filename') ?? '';
      if (!filename || isAbsolute(filename)) {
        errors.push(
            `${where}:${lineNumber}: invalid shields.io filename parameter "${filename}"`);
        continue;
      }
      const resolved = resolve(root, filename);
      if (!isWithinRepo(root, resolved) || !existsSync(resolved)) {
        errors.push(
            `${where}:${lineNumber}: missing shields.io filename target "${filename}"`);
      }
    }

    // 3. Validate explicit backticked `apps/rook/...` repo paths.
    for (const match of line.matchAll(INLINE_CODE_PATTERN)) {
      const token = match[1].trim();
      if (!/^apps\/rook\/[^\s]+$/.test(token)) {
        continue;
      }
      const candidate = token.replace(/(?::\d+(?:-\d+)?|#L\d+(?:-L?\d+)?)$/, '');
      if (!EXPLICIT_ROOK_PATH_PATTERN.test(candidate)) {
        continue;
      }
      if (/[*{}<>$]/.test(candidate) || candidate.includes('...')) {
        continue;
      }
      const resolved = resolve(root, candidate);
      if (!isWithinRepo(root, resolved) || !existsSync(resolved)) {
        errors.push(
            `${where}:${lineNumber}: missing repo path "${token}"`);
      }
    }
  }

  return errors;
}

export function validateDocPaths(files = null, repoRoot = REPO_ROOT) {
  const root = resolve(repoRoot);
  const targets = files
      ? files.map((file) => resolve(root, file))
      : collectDefaultDocFiles(root);
  const errors = [];
  for (const file of targets) {
    errors.push(...validateMarkdownFile(file, root));
  }
  return {errors, files: targets};
}

export function main(args = process.argv.slice(2), repoRoot = REPO_ROOT) {
  const {errors, files} = validateDocPaths(args.length > 0 ? args : null, repoRoot);
  if (errors.length > 0) {
    for (const error of errors) {
      console.error(`validate-doc-paths: ${error}`);
    }
    console.error(
        `\nvalidate-doc-paths: ${errors.length} error(s) across ${files.length} file(s)`);
    return 1;
  }
  console.log(
      `validate-doc-paths: all ${files.length} documentation file(s) passed path validation`);
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(
    import.meta.url)) {
  process.exitCode = main();
}
