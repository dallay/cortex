#!/usr/bin/env python3
"""Recover only the checksum-pinned artifacts of the original Rook 0.3.0 run."""

import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import zipfile

REPO = "dallay/cortex"
RUN = 52095988116
SHA = "0e8331f24e96f3b4e11892790020f2792f4a3186"
TAG = "rook@v0.3.0"
RUN_META = {
    "id": RUN, "run_attempt": 1, "workflow_id": 286030248,
    "path": ".github/workflows/release.yml", "event": "release",
    "status": "completed", "conclusion": "failure", "head_sha": SHA,
    "head_branch": TAG,
}
# Pin the exact successful build/validation jobs, rather than trusting a job name
# from a different run. The release itself failed only during registry publication.
REQUIRED_JOBS = {
    161085580021: "Resolve release context",
    161085676864: "Validate Rook Cargo source archive",
    161085676896: "Build native ARM64 Rook binary for Docker",
    161085676944: "Build Rook (x86_64-apple-darwin)",
    161085676975: "Build Rook (x86_64-unknown-linux-gnu)",
    161085676981: "Build Rook (aarch64-apple-darwin)",
    161085676995: "Build Rook (x86_64-pc-windows-msvc)",
    161092405239: "Verify the Rook container without publishing (Linux arm64)",
    161092405290: "Verify the Rook container without publishing (Linux amd64)",
    161092405293: "Validate Rook npm packages",
    161092405276: "Upload Rook release assets",
}
PACKAGES = ("rook", "rook-darwin-arm64", "rook-darwin-x64", "rook-linux-x64", "rook-windows-x64")
ARTIFACTS = {
    "npm-rook-bundles": (17971523318, 64774447,
        "ef5ab56b5009c9e780586916d136a2478a9e4e67e60b2b73a716c4c4ed967a07",
        {f"{name}.json" for name in PACKAGES} | {f"dallay-{name}-0.3.0.tgz" for name in PACKAGES}),
    "container-rook-amd64": (17971053624, 51133080,
        "5b136a206772e68ab485a34b0643bdb39f699394749588bcd6c4e068c9eee4ba",
        {"rook-amd64.tar", "rook-amd64.tar.sha256"}),
    "container-rook-arm64": (17970634245, 69210437,
        "67380d7a6f66cd288174314d212040a1ad258286931b09a053b707db16a6ebdd",
        {"rook-arm64.tar", "rook-arm64.tar.sha256"}),
    "rook-cargo-source-0.3.0": (17971092286, 1469965,
        "51b4f37a9481f140acbd7cf7c34ca9999aec431ce19bf8b4e3d629e950a8a3ef",
        {"dallay-rook-0.3.0.crate"}),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate_run(run, jobs, artifacts):
    require(all(run.get(k) == v for k, v in RUN_META.items()), "Original release run identity changed")
    require(run.get("repository", {}).get("full_name") == REPO and
            run.get("head_repository", {}).get("full_name") == REPO, "Wrong original repository")
    for job_id, name in REQUIRED_JOBS.items():
        matches = [j for j in jobs if j.get("id") == job_id]
        require(len(matches) == 1 and matches[0].get("name") == name and
                matches[0].get("conclusion") == "success", f"Original job not successful: {name}")
    for name, (artifact_id, size, digest, _) in ARTIFACTS.items():
        matches = [a for a in artifacts if a.get("name") == name or a.get("id") == artifact_id]
        require(len(matches) == 1 and all(matches[0].get(k) == v for k, v in {
            "id": artifact_id, "name": name, "size_in_bytes": size,
            "digest": f"sha256:{digest}", "expired": False,
        }.items()), f"Original artifact metadata mismatch or expiration: {name}")


def extract_verified(archive, directory, digest, size, expected_names):
    require(archive.stat().st_size == size, "Original artifact size mismatch")
    with archive.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == digest, "Original artifact checksum mismatch")
    with zipfile.ZipFile(archive) as zipped:
        entries = zipped.infolist()
        require(len(entries) == len(expected_names) and {e.filename for e in entries} == expected_names,
                "Unexpected original artifact entries")
        for entry in entries:
            require(not entry.is_dir() and stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFREG),
                    "Original artifact entry is not a regular file")
        directory.mkdir(mode=0o700)
        for entry in entries:
            # Never extract an archive-controlled path. The exact flat name set was checked above.
            (directory / entry.filename).write_bytes(zipped.read(entry))


def gh(endpoint, *, output=None):
    result = subprocess.run(["gh", "api", "--method", "GET", f"repos/{REPO}/{endpoint}"],
                            stdout=output if output is not None else subprocess.PIPE,
                            check=True, timeout=120)
    if output is None:
        return json.loads(result.stdout)
    return None


def main():
    require(os.environ.get("GITHUB_REPOSITORY") == REPO and os.environ.get("GITHUB_REF") == "refs/heads/main"
            and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch", "Recovery requires canonical main dispatch")
    require(os.environ.get("RECOVERY_SHA") == SHA and os.environ.get("RECOVERY_TAG") == TAG,
            "Recovery only supports the original stable Rook 0.3.0 release")
    run = gh(f"actions/runs/{RUN}")
    jobs = gh(f"actions/runs/{RUN}/attempts/1/jobs?per_page=100")
    artifacts = gh(f"actions/runs/{RUN}/artifacts?per_page=100")
    require(jobs["total_count"] == len(jobs["jobs"]) and artifacts["total_count"] == len(artifacts["artifacts"]),
            "Incomplete original run inventory")
    validate_run(run, jobs["jobs"], artifacts["artifacts"])
    output = Path("recovered-rook-030")
    output.mkdir(mode=0o700)
    for name, (artifact_id, size, digest, entries) in ARTIFACTS.items():
        archive = output / f"{name}.zip"
        with archive.open("xb") as stream:
            gh(f"actions/artifacts/{artifact_id}/zip", output=stream)
        extract_verified(archive, output / name, digest, size, entries)
        archive.unlink()
        print(f"Verified original artifact {name} (ID {artifact_id}, SHA-256 {digest})")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        sys.exit(f"Rook 0.3.0 recovery failed: {error}")
