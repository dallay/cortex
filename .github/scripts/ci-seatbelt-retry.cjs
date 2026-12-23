'use strict';

const {appendFileSync} = require('node:fs');

const SEATBELT_JOB_NAME = 'Test Huginn Seatbelt (macOS)';
const RUNNER_ALLOCATION_ANNOTATION =
    'The job was not acquired by Runner of type hosted even after multiple attempts';
const API_BASE = 'https://api.github.com';

function requireValue(value, label) {
  if (!value) {
    throw new Error(`Missing ${label}`);
  }
  return value;
}

async function requestJson(url, token, fetchImpl) {
  const response = await fetchImpl(url, {
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${token}`,
      'x-github-api-version': '2022-11-28',
    },
  });
  if (!response.ok) {
    throw new Error(`GitHub API request failed with status ${response.status}`);
  }
  return response.json();
}

async function hasRunnerAllocationAbandonment({
  initialResult,
  repository,
  runId,
  runAttempt,
  token,
  fetchImpl = fetch,
}) {
  if (!['cancelled', 'abandoned'].includes(initialResult)) {
    return false;
  }

  requireValue(token, 'GitHub token');
  if (!/^[\w.-]+\/[\w.-]+$/.test(requireValue(repository, 'repository'))
      || !/^\d+$/.test(requireValue(runId, 'workflow run ID'))
      || !/^\d+$/.test(requireValue(runAttempt, 'workflow run attempt'))) {
    throw new Error('Invalid GitHub workflow run coordinates');
  }

  const repoPath = repository.split('/').map(encodeURIComponent).join('/');
  const jobsUrl = `${API_BASE}/repos/${repoPath}/actions/runs/${runId}`
      + '/jobs?filter=latest&per_page=100';
  const jobsResponse = await requestJson(jobsUrl, token, fetchImpl);
  if (!Array.isArray(jobsResponse.jobs)) {
    throw new Error('GitHub API response did not contain workflow jobs');
  }

  const job = jobsResponse.jobs.find((candidate) =>
    candidate.name === SEATBELT_JOB_NAME
      && Number(candidate.run_attempt) === Number(runAttempt));
  if (!job || !['cancelled', 'abandoned'].includes(job.conclusion)
      || job.runner_id !== 0 || job.runner_name) {
    return false;
  }

  const annotationUrl = `${API_BASE}/repos/${repoPath}/check-runs/${job.id}`
      + '/annotations?per_page=100';
  const annotations = await requestJson(annotationUrl, token, fetchImpl);
  if (!Array.isArray(annotations)) {
    throw new Error('GitHub API response did not contain check annotations');
  }

  return annotations.some((annotation) =>
    annotation.annotation_level === 'failure'
      && annotation.message === RUNNER_ALLOCATION_ANNOTATION);
}

async function main() {
  const retry = await hasRunnerAllocationAbandonment({
    initialResult: process.env.SEATBELT_RESULT,
    repository: process.env.GITHUB_REPOSITORY,
    runId: process.env.GITHUB_RUN_ID,
    runAttempt: process.env.GITHUB_RUN_ATTEMPT,
    token: process.env.GITHUB_TOKEN,
  });
  appendFileSync(requireValue(process.env.GITHUB_OUTPUT, 'GITHUB_OUTPUT'),
      `retry=${retry}\n`);
  console.log(retry
      ? 'Seatbelt retry required: hosted runner allocation was abandoned.'
      : 'Seatbelt retry not required.');
}

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

module.exports = {hasRunnerAllocationAbandonment};