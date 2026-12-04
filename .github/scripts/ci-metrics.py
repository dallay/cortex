"""Measure GitHub Actions using run and job timestamps from the REST API."""

import csv
import json
import math
import os
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from statistics import mean
from urllib.parse import urlencode
from urllib.request import Request, urlopen


def timestamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def duration(start, end):
    return (timestamp(end) - timestamp(start)).total_seconds() if start and end else None


def percentile(values, fraction):
    if not values:
        return ""
    return round(sorted(values)[math.ceil(len(values) * fraction) - 1] / 60, 2)


def average_minutes(values):
    return round(mean(values) / 60, 2) if values else ""


def request(resource, **params):
    repository = os.environ["GITHUB_REPOSITORY"]
    base_url = os.environ.get("GITHUB_API_URL", "https://api.github.com")
    url = f"{base_url}/repos/{repository}/actions/{resource}?{urlencode(params)}"
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {os.environ['GH_TOKEN']}",
    }
    with urlopen(Request(url, headers=headers), timeout=30) as reply:
        return json.load(reply)


def collect(resource, key, *, max_items=None, **params):
    for page in range(1, 1001):
        response = request(resource, per_page=100, page=page, **params)
        if max_items and response["total_count"] > max_items:
            raise RuntimeError(f"GitHub search cap exceeded for {resource}: {params}")
        items = response[key]
        yield from items
        if len(items) < 100:
            return
    raise RuntimeError(f"Pagination did not complete for {resource}")


def route(jobs):
    executed = {job["name"] for job in jobs if job.get("started_at")
                and job["conclusion"] != "skipped"}
    if "CI / Required" not in executed and "Required" not in executed:
        return "unclassified"
    if "Test (Rust)" in executed:
        return "rust"
    if "Test (Frontend)" in executed:
        return "frontend"
    if "Test (E2E)" in executed:
        return "e2e"
    if any("Markdown" in name for name in executed):
        return "markdown"
    return "other"


def fetch_jobs(run):
    return run, list(collect(f"runs/{run['id']}/jobs", "jobs", filter="all"))


def main():
    end = datetime.now(timezone.utc).date()
    start = end - timedelta(days=30)
    runs = {}
    for offset in range(30):
        day = start + timedelta(days=offset)
        for run in collect("runs", "workflow_runs", max_items=1000, created=day.isoformat(),
                           status="completed"):
            if run["name"] != "CI Metrics":
                runs[run["id"]] = run

    groups = defaultdict(list)
    with ThreadPoolExecutor(max_workers=5) as pool:
        for run, jobs in pool.map(fetch_jobs, runs.values()):
            cohort = route(jobs) if run["name"] == "CI" else "all"
            groups[(run["name"], run["event"], cohort)].append((run, jobs))

    columns = ["workflow", "event", "route_by_jobs", "runs", "runs_cancelled",
               "run_mean_min", "run_p50_min", "run_p95_min", "jobs_run", "jobs_failed", "job_failure_pct",
               "jobs_with_queue_timing", "queue_mean_min", "queue_p50_min", "queue_p95_min",
               "runner_min", "bazel_test_steps_passed", "bazel_test_steps_failed"]
    with open("ci-metrics.csv", "w", newline="", encoding="utf-8") as output:
        writer = csv.writer(output)
        writer.writerow(columns)
        for (workflow, event, cohort), records in sorted(groups.items()):
            clock = []
            queue = []
            usage = 0.0
            counts = Counter()
            bazel = Counter()
            for run, jobs in records:
                counts["runs_cancelled"] += run["conclusion"] == "cancelled"
                elapsed = duration(run.get("run_started_at"), run.get("updated_at"))
                if elapsed is not None and run["conclusion"] != "cancelled":
                    clock.append(elapsed)
                for job in jobs:
                    if job["conclusion"] == "skipped":
                        continue
                    elapsed = duration(job.get("started_at"), job.get("completed_at"))
                    if elapsed is not None:
                        usage += elapsed
                    counts["jobs_run"] += 1
                    counts["jobs_failed"] += job["conclusion"] in {"failure", "timed_out", "startup_failure"}
                    waiting = duration(job.get("created_at"), job.get("started_at"))
                    if waiting is not None and waiting >= 0:
                        queue.append(waiting)
                    for step in job.get("steps", []):
                        if step["name"] == "Run Bazel test suite":
                            bazel[step["conclusion"]] += 1
            safe_workflow = "'" + workflow if workflow.lstrip().startswith(("=", "+", "-", "@")) else workflow
            failure_pct = round(100 * counts["jobs_failed"] / counts["jobs_run"], 2) if counts["jobs_run"] else ""
            writer.writerow([safe_workflow, event, cohort, len(records), counts["runs_cancelled"],
                             average_minutes(clock), percentile(clock, .5), percentile(clock, .95), counts["jobs_run"],
                             counts["jobs_failed"], failure_pct, len(queue), average_minutes(queue), percentile(queue, .5),
                             percentile(queue, .95), round(usage / 60, 2),
                             bazel["success"], bazel["failure"]])

    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        summary.write(f"### CI metrics for {start} through {end - timedelta(days=1)} (UTC)\n\n")
        summary.write(f"Collected {len(runs)} completed workflow runs, including their rerun jobs.\n\n")
        summary.write("Runner minutes sum job elapsed time. Queue percentiles use only jobs "
                      "with a creation timestamp. CI cohorts describe jobs executed.\n")


if __name__ == "__main__":
    main()
