#!/usr/bin/env python3
"""Publish the original, independently validated Rook 0.3.0 source archive.

The Cargo Registry Web API accepts metadata and the original .crate bytes.
Using it avoids repackaging the immutable release on a different runner.
"""

import hashlib
import io
import json
import os
from pathlib import Path
import struct
import sys
import tarfile
import time
import tomllib
from urllib.error import HTTPError, URLError
from urllib.request import HTTPRedirectHandler, Request, build_opener

NAME = "dallay-rook"
VERSION = "0.3.0"
SHA256 = "b641edae8f5ce46c0eeae487761324cb16b529df58e993e627bb93d76cf0bba3"
REPO = "dallay/cortex"
ARCHIVE = Path("crate/dallay-rook-0.3.0.crate")
RECOVERED_ARCHIVE = Path("recovered-rook-030/rook-cargo-source-0.3.0/dallay-rook-0.3.0.crate")
VERSION_URL = f"https://crates.io/api/v1/crates/{NAME}/{VERSION}"
PUBLISH_URL = "https://crates.io/api/v1/crates/new"
USER_AGENT = "dallay-cortex-rook-release-recovery/1.0 (https://github.com/dallay/cortex)"


class NoRedirect(HTTPRedirectHandler):
    """Never transfer the temporary publication credential to another URL."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = build_opener(NoRedirect())


def require(condition, message):
    if not condition:
        raise ValueError(message)


def metadata_and_payload(archive):
    require(hashlib.sha256(archive).hexdigest() == SHA256, "Original crate SHA-256 mismatch")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
        prefix = f"{NAME}-{VERSION}/"
        def read(name):
            member = tar.getmember(prefix + name)
            require(member.isfile(), "Required crate metadata is not a regular file")
            return tar.extractfile(member).read().decode("utf-8")
        manifest = tomllib.loads(read("Cargo.toml"))
        package = manifest["package"]
        require(package["name"] == NAME and package["version"] == VERSION and
                package["repository"] == f"https://github.com/{REPO}", "Unexpected package identity")
        require(package.get("readme") == "README.md" and package.get("license-file") == "LICENSE",
                "Unexpected original documentation or license")
        deps = []
        def dependencies(entries, target=None):
            for name, value in entries.items():
                require(isinstance(value, dict) and set(value) == {"version", "features", "default-features"}
                        and value["version"].startswith("="), "Unexpected original dependency shape")
                deps.append({"name": name, "version_req": value["version"], "features": value["features"],
                             "optional": False, "default_features": value["default-features"],
                             "target": target, "kind": "normal", "registry": None,
                             "explicit_name_in_toml": None})
        require(not any(k in manifest for k in ("workspace", "dev-dependencies", "build-dependencies", "features")),
                "Unexpected dependency or feature section")
        dependencies(manifest["dependencies"])
        for target, tables in manifest.get("target", {}).items():
            require(set(tables) == {"dependencies"}, "Unexpected target dependency section")
            dependencies(tables["dependencies"], target)
        require(len(deps) == 45, "Unexpected number of original dependency entries")
        meta = {"name": NAME, "vers": VERSION, "deps": deps, "features": {}, "authors": package.get("authors", []),
                "description": package["description"], "documentation": package.get("documentation"),
                "homepage": package.get("homepage"), "readme": read("README.md"), "readme_file": "README.md",
                "keywords": package.get("keywords", []), "categories": package.get("categories", []),
                "license": package.get("license"), "license_file": "LICENSE", "repository": package["repository"],
                "badges": {}, "links": package.get("links"), "rust_version": package["rust-version"]}
    data = json.dumps(meta, separators=(",", ":")).encode("utf-8")
    return struct.pack("<I", len(data)) + data + struct.pack("<I", len(archive)) + archive


def request_json(url, *, method="GET", body=None, token=None):
    headers = {"Accept": "application/json", "User-Agent": USER_AGENT}
    if body is not None:
        headers["Content-Type"] = "application/octet-stream"
    if token is not None:
        require(url == PUBLISH_URL and method == "PUT", "Invalid credential destination")
        headers["Authorization"] = token
    try:
        with OPENER.open(Request(url, data=body, headers=headers, method=method), timeout=30) as response:
            data = json.load(response)
            require(not data.get("errors"), "Registry reported an error")
            return data
    except HTTPError as error:
        if method == "GET" and url == VERSION_URL and error.code == 404:
            return None
        # Never log the body or request headers, which may contain secrets.
        raise ValueError(f"Registry {method} failed (HTTP {error.code})") from None
    except (URLError, TimeoutError) as error:
        raise ValueError(f"Registry {method} failed ({type(error).__name__})") from None


def observe():
    result = request_json(VERSION_URL)
    if result is None:
        return False
    version = result["version"]
    require(version["num"] == VERSION and version["checksum"] == SHA256 and not version["yanked"],
            "Existing crate version differs or is yanked; refusing publication")
    return True


def verified_payload(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size == 1470066,
            "Missing or invalid exact recovered source archive")
    return metadata_and_payload(path.read_bytes())


def main():
    require(os.environ.get("GITHUB_REPOSITORY") == REPO and os.environ.get("GITHUB_REF") == "refs/heads/main"
            and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch", "Publication is restricted to canonical main")
    payload = verified_payload(ARCHIVE)
    if observe():
        print(f"Reusing matching {NAME}@{VERSION}")
        return
    token = os.environ.get("CARGO_REGISTRY_TOKEN")
    require(token, "Trusted Publishing token is missing")
    # Exactly one write. If the result is uncertain, a subsequent authorized run
    # must inspect the version before any new request, never retry the PUT here.
    request_json(PUBLISH_URL, method="PUT", body=payload, token=token)
    for wait in (0, 1, 2, 4, 8, 16, 30):
        if wait:
            time.sleep(wait)
        if observe():
            print(f"Verified {NAME}@{VERSION} SHA-256 {SHA256}")
            return
    raise ValueError("Registry accepted the upload but the original checksum is not yet visible; verify before retrying")


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--verify-only"]:
            verified_payload(RECOVERED_ARCHIVE)
            print(f"Verified original Cargo publication payload: {NAME}@{VERSION}, SHA-256 {SHA256}")
        elif not sys.argv[1:]:
            main()
        else:
            raise ValueError("Unsupported arguments")
    except (ValueError, KeyError, OSError, tarfile.TarError) as error:
        sys.exit(f"Rook crate recovery failed: {error}")
