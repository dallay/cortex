#!/usr/bin/env node
// Obtain the input with: curl -fsSL https://models.dev/api.json -o target/models-dev-api.json
'use strict';

import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {dirname, resolve} from 'node:path';
import process from 'node:process';
import {fileURLToPath} from 'node:url';

const SOURCE = 'https://models.dev/api.json';
const PROVIDER_MAPPING = Object.freeze({
  openai: 'openai',
  'chatgpt-siwc': 'openai',
  'ollama-cloud': 'ollama-cloud'
});
const SCRIPT_DIRECTORY = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(SCRIPT_DIRECTORY, '../..');
const DEFAULT_OUTPUT = resolve(
    REPO_ROOT, 'crates/huginn/application/data/model-limits.json');
const USAGE =
    'Usage: node scripts/huginn/generate-model-limits.mjs --input <models.dev-api.json> --generated <YYYY-MM-DD> [--output <path>]';

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function sortEntries(entries) {
  return entries.sort(([left], [right]) =>
      left < right ? -1 : left > right ? 1 : 0);
}

export function buildSnapshot(api, generated) {
  if (typeof generated !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(generated)) {
    throw new TypeError('generated must match YYYY-MM-DD');
  }
  if (!isRecord(api)) {
    throw new TypeError('models.dev API must be an object');
  }

  const providerEntries = [];
  for (const [providerId, modelsDevKey] of sortEntries(
      Object.entries(PROVIDER_MAPPING))) {
    const modelsDevProvider = api[modelsDevKey];
    if (!isRecord(modelsDevProvider) || !isRecord(modelsDevProvider.models)) {
      throw new Error(`missing models.dev provider key: ${modelsDevKey}`);
    }

    const modelEntries = [];
    for (const [modelId, model] of sortEntries(
        Object.entries(modelsDevProvider.models))) {
      const limits = model?.limit;
      if (!isRecord(limits)
          || !Number.isInteger(limits.context) || limits.context <= 0
          || limits.context > 0xffffffff
          || !Number.isInteger(limits.output) || limits.output <= 0
          || limits.output > 0xffffffff) {
        continue;
      }

      const context = Number.isInteger(limits.input) && limits.input > 0
          ? Math.min(limits.context, limits.input)
          : limits.context;
      if (context < 1024 || limits.output >= context) {
        continue;
      }

      modelEntries.push([modelId, {context, output: limits.output}]);
    }
    providerEntries.push([providerId, Object.fromEntries(modelEntries)]);
  }

  return {
    generated,
    providers: Object.fromEntries(providerEntries),
    schema: 1,
    source: SOURCE
  };
}

function parseArguments(args) {
  const options = {};
  for (let index = 0; index < args.length; index += 2) {
    const option = args[index];
    const value = args[index + 1];
    if (!['--input', '--generated', '--output'].includes(option)
        || !value || value.startsWith('--')) {
      throw new Error(USAGE);
    }
    if (Object.hasOwn(options, option)) {
      throw new Error(`duplicate option: ${option}`);
    }
    options[option] = value;
  }

  if (!options['--input'] || !options['--generated']) {
    throw new Error(USAGE);
  }
  return options;
}

function main(args) {
  try {
    const options = parseArguments(args);
    const inputPath = resolve(options['--input']);
    const outputPath = options['--output']
        ? resolve(options['--output'])
        : DEFAULT_OUTPUT;
    const api = JSON.parse(readFileSync(inputPath, 'utf8'));
    const snapshot = buildSnapshot(api, options['--generated']);
    mkdirSync(dirname(outputPath), {recursive: true});
    writeFileSync(outputPath, `${JSON.stringify(snapshot, null, 2)}\n`);
    const modelCount = Object.values(snapshot.providers)
        .reduce((count, models) => count + Object.keys(models).length, 0);
    const providerCount = Object.keys(snapshot.providers).length;
    console.log(
        `wrote ${modelCount} models for ${providerCount} providers to ${outputPath}`);
    return 0;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    return 1;
  }
}

if (process.argv[1]
    && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
