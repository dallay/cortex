#!/usr/bin/env python3
"""Reuse verified GitHub release assets and upload only missing files."""

import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath
from urllib.parse import quote


def fail(message):
    raise RuntimeError(message)


def run(command):
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        detail = result.stderr.strip() or result.stdout.strip()
        fail(f"command failed ({result.returncode}): {' '.join(command)}: {detail}")
    return result.stdout


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as artifact:
        for chunk in iter(lambda: artifact.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def checksum_digest(path, archive_name):
    contents = path.read_text(encoding="utf-8").strip()
    match = re.fullmatch(r"([0-9a-fA-F]{64})(?:[ \t]+\*?([^\r\n]+))?", contents)
    if not match:
        fail(f"invalid SHA-256 sidecar: {path.name}")
    filename = match.group(2)
    if filename and Path(filename.strip()).name != archive_name:
        fail(f"checksum sidecar names a different archive: {path.name}")
    return match.group(1).lower()


def verify_checksum(archive, sidecar, archive_name):
    expected = checksum_digest(sidecar, archive_name)
    actual = digest(archive)
    if expected != actual:
        fail(f"checksum conflict for release asset {archive_name}")


def safe_member_name(name):
    member = PurePosixPath(name)
    if member.is_absolute() or ".." in member.parts or not member.parts:
        fail(f"unsafe path in release archive: {name}")
    return member.as_posix()


def fingerprint(stream):
    checksum = hashlib.sha256()
    size = 0
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        checksum.update(chunk)
        size += len(chunk)
    return size, checksum.hexdigest()


def archive_payload(path):
    payload = {}
    if path.name.endswith(".tar.gz"):
        try:
            with tarfile.open(path, "r:gz") as archive:
                for member in archive.getmembers():
                    name = safe_member_name(member.name)
                    if member.isdir():
                        continue
                    if not member.isfile() or name in payload:
                        fail(f"unsupported or duplicate entry in {path.name}: {name}")
                    stream = archive.extractfile(member)
                    if stream is None:
                        fail(f"cannot read archive entry {name} in {path.name}")
                    with stream:
                        payload[name] = (member.mode & 0o777, fingerprint(stream))
        except (tarfile.TarError, OSError) as error:
            fail(f"cannot read release archive {path.name}: {error}")
    elif path.name.endswith(".zip"):
        try:
            with zipfile.ZipFile(path) as archive:
                for member in archive.infolist():
                    name = safe_member_name(member.filename)
                    if member.is_dir():
                        continue
                    kind = stat.S_IFMT(member.external_attr >> 16)
                    if kind not in (0, stat.S_IFREG) or name in payload:
                        fail(f"unsupported or duplicate entry in {path.name}: {name}")
                    with archive.open(member) as stream:
                        mode = member.external_attr >> 16 & 0o777
                        payload[name] = (mode, fingerprint(stream))
        except (zipfile.BadZipFile, OSError) as error:
            fail(f"cannot read release archive {path.name}: {error}")
    else:
        fail(f"unsupported release archive: {path.name}")
    if not payload:
        fail(f"release archive contains no files: {path.name}")
    return payload


def verify_payload(expected, existing):
    try:
        expected_payload = archive_payload(expected)
        existing_payload = archive_payload(existing)
    except RuntimeError as error:
        fail(f"release asset conflict for {expected.name}: {error}")
    if expected_payload != existing_payload:
        fail(f"release asset conflict: existing {expected.name} has different contents")


def valid_github_repository(repository):
    owner, separator, name = repository.partition("/")
    if (not separator or not owner or not name or owner in {".", ".."}
            or name in {".", ".."} or "/" in name
            or len(owner) > 39 or len(name) > 100):
        return False
    return all(
        character.isascii() and (character.isalnum() or character in "_.-")
        for component in (owner, name)
        for character in component
    )


def release_asset_names(repository, tag):
    endpoint = f"repos/{repository}/releases/tags/{quote(tag, safe='')}"
    release = json.loads(run(["gh", "api", endpoint]))
    assets = release.get("assets")
    if not isinstance(assets, list):
        fail("GitHub release response has no asset list")
    return {
        asset["name"] if isinstance(asset, dict) else str(asset)
        for asset in assets
    }


def download_asset(repository, tag, name, directory):
    run([
        "gh", "release", "download", tag,
        "--repo", repository,
        "--dir", str(directory),
        "--pattern", name,
    ])
    downloaded = directory / name
    if not downloaded.is_file():
        fail(f"GitHub did not download the requested asset: {name}")
    return downloaded


def reconcile(repository, tag, artifact_directory):
    archives = sorted(
        path for path in artifact_directory.iterdir()
        if path.is_file() and (path.name.endswith(".tar.gz") or path.name.endswith(".zip"))
    )
    if not archives or any(not path.name.startswith("rook-") for path in archives):
        fail("expected Rook release archives were not found")

    for archive in archives:
        sidecar = Path(f"{archive}.sha256")
        if not sidecar.is_file():
            fail(f"checksum sidecar is missing for {archive.name}")
        verify_checksum(archive, sidecar, archive.name)

    remote_names = release_asset_names(repository, tag)
    missing = []
    with tempfile.TemporaryDirectory(prefix="rook-release-assets-") as temporary:
        download_directory = Path(temporary)
        for archive in archives:
            sidecar = Path(f"{archive}.sha256")
            archive_exists = archive.name in remote_names
            sidecar_exists = sidecar.name in remote_names

            if not archive_exists and not sidecar_exists:
                missing.extend([archive, sidecar])
                continue

            if archive_exists:
                existing_archive = download_asset(
                    repository, tag, archive.name, download_directory
                )
                verify_payload(archive, existing_archive)
                if sidecar_exists:
                    existing_sidecar = download_asset(
                        repository, tag, sidecar.name, download_directory
                    )
                    verify_checksum(existing_archive, existing_sidecar, archive.name)
                else:
                    sidecar.write_text(
                        f"{digest(existing_archive)}  {archive.name}\n",
                        encoding="utf-8",
                    )
                    missing.append(sidecar)
            else:
                existing_sidecar = download_asset(
                    repository, tag, sidecar.name, download_directory
                )
                verify_checksum(archive, existing_sidecar, archive.name)
                missing.append(archive)

    if missing:
        run([
            "gh", "release", "upload", tag,
            *[str(path) for path in missing],
            "--repo", repository,
        ])


def main():
    repository = os.environ.get("GITHUB_REPOSITORY", "")
    tag = os.environ.get("RELEASE_TAG", "")
    artifact_directory = Path("artifacts")
    if not valid_github_repository(repository):
        fail("GITHUB_REPOSITORY is invalid")
    if not re.fullmatch(r"rook@v\d+\.\d+\.\d+", tag):
        fail("RELEASE_TAG is not a stable Rook release tag")
    if not artifact_directory.is_dir():
        fail("artifact directory does not exist")
    reconcile(repository, tag, artifact_directory)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, json.JSONDecodeError) as error:
        print(f"release asset reconciliation failed: {error}", file=sys.stderr)
        sys.exit(1)