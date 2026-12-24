'use strict';

// Decides whether a completed workflow run failed only because GitHub could
// not allocate a hosted runner, and if so re-runs its failed jobs. A job
// cancelled for lack of a runner stays in the pull request rollup for the
// whole run attempt; only a new attempt supersedes it. Real failures are
// never re-run: any failed job that is neither an abandoned allocation nor a
// declared aggregate of other jobs leaves the run as it is.

const RUNNER_ALLOCATION_ANNOTATION =
    'The job was not acquired by Runner of type hosted even after multiple attempts';
const API_BASE = 'https://api.github.com';
const FAILED_CONCLUSIONS = new Set([
  'failure', 'cancelled', 'abandoned', 'timed_out', 'startup_failure',
  'action_required',
]);

function requireValue(value, label) {
  if (!value) {
    throw new Error(`Missing ${label}`);
  }
  return value;
}

function repositoryPath(repository) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(requireValue(repository, 'repository'))
      || repository.split('/').some((part) => /^\.+$/.test(part))) {
    throw new Error('Invalid GitHub repository');
  }
  return repository.split('/').map(encodeURIComponent).join('/');
}

function positiveInteger(value, label) {
  if (!/^[1-9]\d*$/.test(requireValue(value, label))) {
    throw new Error(`Invalid ${label}`);
  }
  return Number(value);
}

async function request(url, token, fetchImpl, method = 'GET') {
  const response = await fetchImpl(url, {
    method,
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${token}`,
      'x-github-api-version': '2022-11-28',
    },
  });
  if (!response.ok) {
    throw new Error(`GitHub API request failed with status ${response.status}`);
  }
  return response;
}

async function requestJson(url, token, fetchImpl) {
  return (await request(url, token, fetchImpl)).json();
}

async function isAbandonedAllocation(job, repoPath, token, fetchImpl) {
  if (!['cancelled', 'abandoned'].includes(job.conclusion)
      || (job.runner_id !== 0 && job.runner_id !== null) || job.runner_name) {
    return false;
  }
  const annotations = await requestJson(
      `${API_BASE}/repos/${repoPath}/check-runs/${job.id}/annotations?per_page=100`,
      token, fetchImpl);
  if (!Array.isArray(annotations)) {
    throw new Error('GitHub API response did not contain check annotations');
  }
  return annotations.some((annotation) =>
    annotation.annotation_level === 'failure'
      && annotation.message === RUNNER_ALLOCATION_ANNOTATION);
}

async function decideRerun({
  repository,
  runId,
  runAttempt,
  maxAttempts,
  aggregateJobs,
  token,
  fetchImpl = fetch,
}) {
  const repoPath = repositoryPath(repository);
  const run = positiveInteger(runId, 'workflow run ID');
  const attempt = positiveInteger(runAttempt, 'workflow run attempt');
  const limit = positiveInteger(maxAttempts, 'maximum attempts');
  requireValue(token, 'GitHub token');
  if (attempt >= limit) {
    return {rerun: false, reason: `attempt ${attempt} reached the limit of ${limit}`};
  }

  const jobsResponse = await requestJson(
      `${API_BASE}/repos/${repoPath}/actions/runs/${run}/attempts/${attempt}`
          + '/jobs?per_page=100', token, fetchImpl);
  if (!Array.isArray(jobsResponse.jobs)) {
    throw new Error('GitHub API response did not contain workflow jobs');
  }
  if (jobsResponse.total_count !== jobsResponse.jobs.length) {
    throw new Error('GitHub API returned an incomplete job list');
  }

  const aggregates = new Set(aggregateJobs);
  const failed = jobsResponse.jobs.filter((job) =>
    FAILED_CONCLUSIONS.has(job.conclusion));
  const abandoned = [];
  for (const job of failed) {
    if (await isAbandonedAllocation(job, repoPath, token, fetchImpl)) {
      abandoned.push(job.name);
    } else if (!aggregates.has(job.name)) {
      return {rerun: false, reason: `${job.name} failed for another reason`};
    }
  }
  if (abandoned.length === 0) {
    return {rerun: false, reason: 'no hosted runner allocation was abandoned'};
  }
  return {
    rerun: true,
    reason: `hosted runner allocation abandoned: ${abandoned.join(', ')}`,
  };
}

async function rerunFailedJobs({repository, runId, token, fetchImpl = fetch}) {
  const repoPath = repositoryPath(repository);
  const run = positiveInteger(runId, 'workflow run ID');
  requireValue(token, 'GitHub token');
  await request(`${API_BASE}/repos/${repoPath}/actions/runs/${run}/rerun-failed-jobs`,
      token, fetchImpl, 'POST');
}

async function main() {
  const options = {
    repository: process.env.GITHUB_REPOSITORY,
    runId: process.env.RUN_ID,
    token: process.env.GITHUB_TOKEN,
  };
  requireValue(options.token, 'GitHub token');
  const decision = await decideRerun({
    ...options,
    runAttempt: process.env.RUN_ATTEMPT,
    maxAttempts: process.env.MAX_ATTEMPTS,
    aggregateJobs: (process.env.AGGREGATE_JOBS || '').split('\n')
        .map((name) => name.trim()).filter(Boolean),
  });
  console.log(`Re-run ${decision.rerun ? 'requested' : 'skipped'}: ${decision.reason}.`);
  if (decision.rerun) {
    await rerunFailedJobs(options);
  }
}

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

module.exports = {decideRerun, rerunFailedJobs};
