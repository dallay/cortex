#!/usr/bin/env python3
"""Prepare and commit only generated files for Release Please candidates."""

import argparse
import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

PREFIX = "release-please--branches--main--components--"
COMPONENTS = ("rook", "huginn", "muninn")
BRANCHES = {PREFIX + component for component in COMPONENTS}
OID = re.compile(r"[0-9a-f]{40}")
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][\w.+-]+)?")
GENERATED = {
    "Cargo.lock", "Cargo.Bazel.lock", "MODULE.bazel.lock", "dev/bazel/cargo_inventory.json",
    *(f"apps/{component}/BUILD.bazel" for component in COMPONENTS),
}
ROOT = Path(__file__).resolve().parents[2]
MUTATION = """
mutation($input: CreateCommitOnBranchInput!) {
  createCommitOnBranch(input: $input) { commit { oid url } }
}
"""


def candidates(prs):
    """Use only the PRs returned by this invocation of Release Please."""
    if not isinstance(prs, list):
        raise ValueError("Invalid Release Please output")
    selected = {}
    seen = set()
    for pr in prs:
        number, branch = pr.get("number"), pr.get("headBranchName")
        if type(number) is not int or number < 1 or branch not in BRANCHES or branch in seen or number in selected:
            raise ValueError("Unexpected or duplicate Release Please candidate")
        selected[number] = branch
        seen.add(branch)
    return selected


def verified_head(pr, branch, trusted_base):
    """Refuse forks, stale main snapshots, non-bot PRs, and other branches."""
    if (
        branch not in BRANCHES or pr["headRefName"] != branch or pr["baseRefName"] != "main"
        or pr["baseRefOid"] != trusted_base or pr["isCrossRepository"] or pr["state"] != "OPEN"
        or pr["author"].get("login") != "app/dallay-bot" or pr["author"].get("is_bot") is not True
        or not OID.fullmatch(pr["headRefOid"])
    ):
        raise ValueError(f"{branch}: candidate identity or exact main base did not match")
    return pr["headRefOid"]


def validate_manifest(old, new):
    """Permit only version bumps of packages and existing local dependency ranges."""
    def normalized(text):
        data = tomllib.loads(text)
        package = data.get("package", {})
        version = package.get("version")
        if isinstance(version, str) and VERSION.fullmatch(version):
            package["version"] = "<version>"
        scopes = [data, data.get("workspace", {}), *data.get("target", {}).values()]
        for scope in scopes:
            for field in ("dependencies", "dev-dependencies", "build-dependencies"):
                for entry in scope.get(field, {}).values():
                    if isinstance(entry, dict) and "path" in entry and isinstance(entry.get("version"), str):
                        if VERSION.fullmatch(entry["version"].lstrip("^~=")):
                            entry["version"] = "<version>"
        return data

    if normalized(old) != normalized(new):
        raise ValueError("Release candidate changed a Cargo manifest beyond local versions")


def workflow_repository():
    repository = os.environ["GITHUB_REPOSITORY"]
    if re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9-]{0,38}/[a-zA-Z0-9_.-]{1,100}", repository) is None:
        raise ValueError("Invalid GitHub workflow repository")
    if repository.rsplit("/", 1)[1] in (".", ".."):
        raise ValueError("Invalid GitHub workflow repository")
    return repository


def git_bytes(rev, path):
    if not OID.fullmatch(rev):
        raise ValueError("Expected a complete Git commit OID")
    return subprocess.check_output(("git", "show", f"{rev}:{path}", "--"), cwd=ROOT)


def lookup_pull_request(repository, number):
    if type(number) is not int or number < 1:
        raise ValueError("Expected a positive pull request number")
    return json.loads(subprocess.check_output(
        ("gh", "pr", "view", str(number), "--repo", repository, "--json",
         "author,baseRefName,baseRefOid,headRefName,headRefOid,isCrossRepository,state"), cwd=ROOT,
    ))


def commit_input(repository, branch, head, changes):
    """CAS publication prevents overwriting a regenerated or amended candidate."""
    if branch not in BRANCHES or not OID.fullmatch(head):
        raise ValueError("Unsafe destination for generated release files")
    if not changes:
        return None
    if any(path not in GENERATED for path, _ in changes):
        raise ValueError("The synchronizer changed an unexpected file")
    return {
        "branch": {"repositoryNameWithOwner": repository, "branchName": branch},
        "expectedHeadOid": head,
        "message": {"headline": "fix(release): synchronize workspace metadata"},
        "fileChanges": {"additions": [
            {"path": path, "contents": base64.b64encode(data).decode()} for path, data in changes
        ]},
    }


def prepare_candidate(base, candidate, component, read_env):
    """Run our scripts from trusted main, overlaying only verified Cargo versions."""
    if not OID.fullmatch(base) or not OID.fullmatch(candidate):
        raise ValueError("Expected complete Git commit OIDs")
    if subprocess.check_output(("git", "merge-base", base, candidate), cwd=ROOT).decode().strip() != base:
        raise ValueError("The generated candidate does not descend from this workflow's main")
    changed = subprocess.check_output(
        ("git", "diff", "--name-only", "-z", base, candidate, "--"), cwd=ROOT,
    ).decode().strip("\0").split("\0")
    manifest = f"apps/{component}/Cargo.toml"
    if manifest not in changed:
        raise ValueError("The component manifest did not change")
    with tempfile.TemporaryDirectory(prefix="cortex-release-") as directory:
        tree = Path(directory) / "workspace"
        subprocess.check_output(("git", "worktree", "add", "--quiet", "--detach", str(tree), base),
                                cwd=ROOT, env=read_env)
        try:
            for path in changed:
                if Path(path).name != "Cargo.toml":
                    continue
                target = tree / path
                if not target.is_file() or target.is_symlink() or not target.resolve().is_relative_to(tree.resolve()):
                    raise ValueError(f"Unexpected Cargo manifest: {path}")
                old = target.read_bytes()
                new = git_bytes(candidate, path)
                validate_manifest(old.decode(), new.decode())
                target.write_bytes(new)
            sys.stdout.buffer.write(subprocess.check_output(
                (sys.executable, "-B", "dev/bazel/sync_release_candidate.py"), cwd=tree, env=read_env,
            ))
            changes = []
            for path in sorted(GENERATED):
                data = (tree / path).read_bytes()
                if data != git_bytes(candidate, path):
                    changes.append((path, data))
            return changes
        finally:
            # This is our disposable tree, modified only by the synchronizer.
            subprocess.check_output(("git", "restore", "--worktree", "--", "."), cwd=tree, env=read_env)
            subprocess.check_output(("git", "worktree", "remove", str(tree)), cwd=ROOT, env=read_env)


def candidate_failure(number, branch, stage, error):
    message = " ".join(str(error).split())[:500]
    return {"number": number, "branch": branch, "stage": stage, "message": message}


def prepare(args):
    repository, base = workflow_repository(), os.environ["GITHUB_SHA"]
    if not OID.fullmatch(base) or subprocess.check_output(("git", "rev-parse", "HEAD"), cwd=ROOT).decode().strip() != base:
        raise ValueError("Workflow checkout is not the trusted main snapshot")
    # Build tools need public clone/dependency access, not GitHub write credentials.
    compile_env = {name: value for name, value in os.environ.items()
                   if name not in ("GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN")}
    payloads = []
    failures = []
    selected = candidates(json.loads(os.environ["RELEASE_PRS"]))
    for number, branch in selected.items():
        try:
            pr = lookup_pull_request(repository, number)
            head = verified_head(pr, branch, base)
            subprocess.check_output(
                ("git", "fetch", "--no-tags", "origin", f"refs/heads/{branch}"), cwd=ROOT, env=compile_env,
            )
            if subprocess.check_output(("git", "rev-parse", "FETCH_HEAD"), cwd=ROOT).decode().strip() != head:
                raise ValueError(f"PR #{number} moved while preparing to sync")
            changes = prepare_candidate(base, head, branch.removeprefix(PREFIX), compile_env)
            mutation = commit_input(repository, branch, head, changes)
        except Exception as error:
            failures.append(candidate_failure(number, branch, "prepare", error))
            continue

        if mutation:
            payload = {
                "number": number,
                "branchName": branch,
                "trustedBaseOid": base,
                "expectedHeadOid": head,
                "mutation": mutation,
            }
            payloads.append(payload)
        else:
            print(f"PR #{number}: workspace artifacts already current")
    args.payload.write_text(json.dumps({"candidates": payloads, "failures": failures}))


def publish(args):
    repository = workflow_repository()
    publication = json.loads(args.payload.read_text())
    if (not isinstance(publication, dict) or not isinstance(publication.get("candidates"), list)
            or not isinstance(publication.get("failures"), list)):
        raise ValueError("Invalid release candidate publication payload")

    failures = list(publication["failures"])
    for candidate in publication["candidates"]:
        number = candidate.get("number") if isinstance(candidate, dict) else None
        branch = candidate.get("branchName") if isinstance(candidate, dict) else None
        try:
            if type(number) is not int or number < 1 or branch not in BRANCHES:
                raise ValueError("Invalid release candidate identity")
            trusted_base = candidate.get("trustedBaseOid")
            expected_head = candidate.get("expectedHeadOid")
            mutation = candidate.get("mutation")
            if (not isinstance(trusted_base, str) or not OID.fullmatch(trusted_base)
                    or not isinstance(expected_head, str) or not OID.fullmatch(expected_head)
                    or not isinstance(mutation, dict)):
                raise ValueError("Invalid release candidate publication data")
            target = mutation.get("branch")
            if (not isinstance(target, dict)
                    or target.get("repositoryNameWithOwner") != repository
                    or target.get("branchName") != branch
                    or mutation.get("expectedHeadOid") != expected_head):
                raise ValueError("Unexpected repository or head for release synchronization")

            pr = lookup_pull_request(repository, number)
            current_head = verified_head(pr, branch, trusted_base)
            if current_head != expected_head:
                raise ValueError(f"{branch}: candidate head changed after preparation")

            result = json.loads(subprocess.check_output(
                ("gh", "api", "graphql", "--input", "-"), cwd=ROOT,
                input=json.dumps({"query": MUTATION, "variables": {"input": mutation}}).encode(),
            ))
            print(result["data"]["createCommitOnBranch"]["commit"]["url"])
        except Exception as error:
            failures.append(candidate_failure(number, branch, "publish", error))

    if failures:
        details = "; ".join(
            f"PR #{failure.get('number', '?')} {failure.get('branch', '?')} "
            f"({failure.get('stage', 'unknown')}): {failure.get('message', 'unknown failure')}"
            for failure in failures
        )
        raise RuntimeError(f"Release candidate synchronization failed: {details}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("step", choices=("prepare", "publish"))
    parser.add_argument("payload", type=Path)
    arguments = parser.parse_args()
    (prepare if arguments.step == "prepare" else publish)(arguments)
