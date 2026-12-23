# Cortex Release and Distribution Contract

This document defines how Cortex products are released. Keep three concepts
separate:

1. **Products:** Rook, Huginn, and Muninn.
2. **Architecture:** internal crates organized by responsibility and boundaries.
3. **Distribution:** the channels through which each product is installed.

These do not need to share a lifecycle.

## Product identity

Cortex is the repository and ecosystem. Its current products are:

| Product | Binary   | Primary code  | Tag             | Distribution status                                                             |
|---------|----------|---------------|-----------------|---------------------------------------------------------------------------------|
| Rook    | `rook`   | `apps/rook`   | `rook@vX.Y.Z`   | Active pipeline; public distribution requires preflight                         |
| Huginn  | `huginn` | `apps/huginn` | `huginn@vX.Y.Z` | Release Please active; distribution awaits MVP acceptance and channel preflight |
| Muninn  | `muninn` | `apps/muninn` | `muninn@vX.Y.Z` | Versioned GHCR images and a private MCP pilot                                   |

There is no `cortex@vX.Y.Z` product release. Historical unprefixed Rook tags
are retained and never rewritten. New releases use `rook@vX.Y.Z`.

## Release Please

The repository uses manifest mode:

- `.release-please-manifest.json` and `release-please-config.json` track Rook
  and Huginn alongside Muninn as independently versioned products.
- Activating Huginn in Release Please allows it to generate release PRs and
  product tags. A human controls whether those PRs are reviewed and merged.
- Build, GitHub asset, and distribution jobs consume only Rook's outputs.
  Tracking Huginn in Release Please does not add it to those channels.
- `separate-pull-requests: true` keeps product release PRs separate.
- `always-update: true` synchronizes product metadata.
- `include-component-in-tag: true` and `tag-separator: "@"` make product tags
  explicit.
- The `cargo-workspace` plugin can update actual Rust dependencies. However,
  repository co-location alone must not release an unrelated product.

The production workflow consumes only path-scoped outputs:

- `apps/rook--release_created`
- `apps/rook--version`
- `apps/rook--tag_name`
- `apps/rook--sha`

The workflow also reads Huginn's path-scoped outputs (`apps/huginn--release_created`, `apps/huginn--version`,
`apps/huginn--tag_name`, and `apps/huginn--sha`), but no distribution jobs are
connected to them. Muninn consumes its own `apps/muninn--*` outputs. Root-level
outputs are prohibited.

Every distribution job checks out the exact product tag and verifies that
`HEAD` matches the SHA provided by Release Please. Builds must use that immutable
source revision. Retries for the same tag must either verify and reuse matching
artifacts or fail; they must not silently replace artifacts from another SHA.

Before enabling any public distribution channel, record evidence for:

1. Channel ownership and credentials.
2. Product-specific supported targets and smoke tests.
3. Clean installation, checksum validation, and `<binary> --version`.
4. Artifact-to-tag-to-SHA traceability.
5. Explicit go/no-go authorization for that channel.

## Distribution channels

Each channel has its own gate. `RELEASE_PUBLICATION_ENABLED` protects Rook's
npm and Docker publication jobs. The human decision to merge a Rook release PR
is the go/no-go for creating its GitHub Release; the required channel checks
must be complete before that merge. GitHub Release asset upload, npm, Docker
Hub, GHCR, and crates.io are distinct distribution actions and must not be
inferred from one another.

Container publication jobs use protected GitHub environments independently:

- Rook Docker Hub: `release-rook-dockerhub` (environment secrets
  `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` take precedence over shared copies).
  The login can be a dedicated collaborator; the image destination remains
  fixed to `docker.io/dallay/rook`.
- Rook GHCR: `release-rook-ghcr` (the job-scoped `GITHUB_TOKEN` only).
- Muninn GHCR: `release-muninn-ghcr` (the job-scoped `GITHUB_TOKEN` only).

Configure each environment with required reviewers, prevention of self-review,
no administrator bypass, and only `main` or the corresponding protected release
tag pattern (`rook@v*` or `muninn@v*`). Artifact construction and verification
do not use registry publication credentials or enter these environments. Provision and verify
new environment credentials before removing shared copies during a staged
rotation; creating an environment alone does not isolate a repository secret.

For Docker Hub credential rotation, dispatch **Verify Rook Docker Hub
authentication** on `main` and obtain the environment approval. The check
requests the `dallay/rook` pull and push grants from Docker Hub over HTTPS
without pushing, pulling, or changing registry content. It does not expose
credentials or bearer tokens. Keep shared credentials until the new credential
and the next independently authorized release are verified.

### GitHub Releases — required

A Rook release contains its archives and separate `.sha256` checksum sidecars.
Asset names include the product and target, for example
`rook-1.2.3-x86_64-unknown-linux-gnu.tar.gz`. Each sidecar contains the SHA-256
checksum for its corresponding `.tar.gz` or `.zip` archive; use that sidecar to
verify the downloaded archive. The archives do not contain `SHA256SUMS`. A
release summary records the version, tag, SHA, and distribution job results.

### Cargo — `cargo install --git`

Rook supports installation directly from the Git repository. The approved
crates.io distribution is the single source package `dallay-rook`, which installs
`rook`. Internal workspace crates remain separate for development and are not
published individually. See [Rook source-distribution readiness](rook/cargo-publication.md)
for the source projection, required packaging/install smoke and registry
ownership gate. CI verification of the archive does not publish to crates.io.

For an already-created release with missing artifacts, follow the
[Rook publication recovery runbook](rook/release-recovery.md). A tag-based
dry run builds real artifacts without writing to public registries.

### npm — required for Rook

The package `@dallay/rook` is a platform-independent wrapper. It declares an
optional dependency on exactly one platform package, whose lifecycle scripts
are disabled. The wrapper resolves the platform package's binary and reports
clear errors if it is unavailable. Platform packages contain the target binary
at `bin/rook` and declare no install scripts.

Every npm package uses the product version. Publication requires an authorized
release, verified provenance and ownership, matching platform artifacts, and a
successful package validation. Retries must not overwrite an already published
version with different contents.

### Docker — required for Rook

For future release tags containing the multi-architecture smoke contract,
Rook builds Linux/amd64 and Linux/arm64 on native runners using the older
glibc baseline required by the digest-pinned Debian Bookworm runtime. The
prepared binary is placed at `docker-context/rook-amd64` or
`docker-context/rook-arm64` respectively. The image runs as a non-root user,
exposes port 3773 and checks `/health`. Each architecture must pass the
same exact-version, health, dashboard and unknown-API smoke tests on a native
modern Docker engine before its checksum-bound image archive is retained.
Release builds retain BuildKit minimum provenance. The Linux ARM64 build is
Docker-only: npm and native binary release assets keep their four targets.

GHCR and Docker Hub each publish a versioned index with exactly the two
verified runnable architecture manifest digests, retaining only their explicitly
linked, verified non-runnable attestations. Both archives and image metadata are
verified before registry writes. Architecture staging tags and canonical
version tags are immutable; existing conflicting images or manifests fail the
release. Floating series and latest aliases copy only the verified complete
index. Historical single-architecture release tags are not rewritten.
The Ubuntu 22.04 build runners provide the current older glibc baseline;
replace that build environment with an equivalent pinned ABI-compatible
builder before the hosted image ends support on 2027-04-17.

### Muninn — GHCR

The release workflow verifies the exact tag and SHA, checks the binary version,
and runs the private Neo4j/MCP smoke on native Linux amd64 and arm64. Publication
uses the tested image archives; it does not rebuild them. It updates no Rook
or Huginn channel and creates no floating `latest` tag. Enable only
`MUNINN_RELEASE_PUBLICATION_ENABLED` before the approved Muninn release PR is merged.

Use the version plus the index digest published in the workflow summary. The
workflow reuses an existing image only if its digest matches the tested
artifact; conflicts and registry errors fail the run rather than overwrite a
version. See the [Muninn application](../apps/muninn/README.md#oci-release-and-private-pilot)
for bootstrap and [private pilot](../deploy/muninn/README.md) for deployment.

### Huginn — future distribution

Huginn distribution requires DALLAY-634 MVP acceptance, stable public
`HUGINN_*` contracts, Ratatui/PTY evidence, and the preflight for each channel.
Huginn must define its own target matrix, binary naming, checksums, npm package,
and container contract. It must not inherit Rook's packaging assumptions.

## Release inputs and validation

`workflow_dispatch` with `dry_run: true` validates the workflow YAML and Release
Please JSON syntax only. It does not run Release Please, create release PRs or
tags, create GitHub Releases, publish registry packages, or push images. Normal
workflow runs consume the active `release-please-config.json` and
`.release-please-manifest.json`.

Run `actionlint .github/workflows/release.yml` and the YAML/JSON syntax checks
when changing workflow or Release Please configuration. Publication jobs must
remain conditioned on explicit release outputs and the channel authorization
gate. A green syntax check is not proof of Release Please path-scoping behavior;
verify release calculations with the actual Release Please tool before claiming
that internal crate changes trigger the intended product.

### Synchronize each generated candidate

Use a separate worktree for each Release Please PR. Independent release
candidates carry different Cargo manifests. Do not copy a lockfile from a
sibling release PR.

Run `python3 dev/bazel/sync_release_candidate.py` from the candidate worktree.
It refreshes the workspace lock without changing external packages, updates
the package versions in the existing inventory mappings without changing
labels or reviewed exclusions, refreshes the Bazel build files and lockfiles,
and validates the result. Review and commit the diff before re-running the
candidate's checks. This command does not push, merge, or publish anything.

## Retries and partial releases

A failed platform build blocks aggregate GitHub assets and the npm wrapper that
depends on all platform packages. Docker publication is independent and may
succeed while npm fails. A retry must inspect registry state first, skip exact
published versions, and never overwrite a conflicting version. Publish missing
channels without rebuilding or mutating an artifact associated with an existing
tag.

## Ownership and setup

Each product must own:

- one manifest entry and one package configuration;
- one changelog, component tag, and release PR;
- path-scoped Release Please outputs;
- product-specific build and distribution jobs;
- channel ownership, credentials, preflight evidence, and retry rules.

A new product must not create a global Cortex version or
change existing component identities. Add it as a separate manifest-mode
component after defining its ownership, path scope, tag, artifacts, distribution
channels, and gates.
