'use strict';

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
  jobName,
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
  requireValue(jobName, 'workflow job name');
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

  // Another job of this run may share the check name (an aggregate that
  // supersedes the attempt in the commit's latest check runs). Only a
  // completed job can be the attempt being classified; anything ambiguous
  // fails closed by not retrying.
  const matches = jobsResponse.jobs.filter((candidate) =>
    candidate.name === jobName
      && candidate.status === 'completed'
      && Number(candidate.run_attempt) === Number(runAttempt));
  if (matches.length !== 1) {
    return false;
  }
  const [job] = matches;
  if (!['cancelled', 'abandoned'].includes(job.conclusion)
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
  const jobName = process.env.RUNNER_JOB_NAME;
  const retry = await hasRunnerAllocationAbandonment({
    initialResult: process.env.RUNNER_RESULT,
    jobName,
    repository: process.env.GITHUB_REPOSITORY,
    runId: process.env.GITHUB_RUN_ID,
    runAttempt: process.env.GITHUB_RUN_ATTEMPT,
    token: process.env.GITHUB_TOKEN,
  });
  process.stdout.write(`retry=${retry}\n`);
  console.error(retry
      ? `${jobName} retry required: hosted runner allocation was abandoned.`
      : `${jobName} retry not required.`);
}

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

module.exports = {hasRunnerAllocationAbandonment};