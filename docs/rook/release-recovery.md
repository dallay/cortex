# Rook publication recovery

Resolve the published `rook@vX.Y.Z` release separately from Release Please.
Rerunning release creation does not recover downstream jobs after a partial run.

```mermaid
flowchart LR
    A["Release published or manual tag"] --> B["Verify published tag, version and main ancestor"]
    B --> C["Build and smoke-test exact native binaries"]
    C --> D["Verify 5 npm tarballs and native Linux amd64 + arm64 images"]
    C --> E["Upload missing GitHub release assets"]
    D --> F["Registry opt-in"]
    F --> G["Publish platform npm packages, then wrapper"]
    F --> H["Publish exact two-platform index to GHCR and Docker Hub"]
```

## One-off recovery of Rook 0.3.0

The original release run `52095988116` verified the native binaries, five npm
archives, both container architectures and the single Cargo source archive,
but registry publication failed. Rebuilding at the same tag may produce
new bytes that conflict with already-published immutable versions.

1. Merge the reviewed recovery workflow on canonical `main`. Dispatch
   **Release** with `release_tag=rook@v0.3.0`, `recover_rook_030=true`,
   and `dry_run=true`. No registry publication runs in this mode.
2. The recovery job accepts only the original release commit, run attempt,
   successful build/validation job IDs, and four unexpired artifact IDs with
   pinned SHA-256 archive digests. It restores the original bytes without
   executing package contents, rebuilding binaries or changing release assets.
   If any provenance or checksum check fails, stop; do not rebuild or overwrite.
3. After the read-only run passes and publication is explicitly approved,
   dispatch the same inputs with `dry_run=false`. The existing opt-in,
   trusted npm publishing workflow, per-registry queue and protected Docker
   environments still apply. The existing publishers verify and reuse exact
   matching versions, then publish only missing packages/images; conflicts
   fail closed. Verify the base package, both native registry indexes and all
   associated child digests before announcing completion.
4. `dallay-rook` is already registered to the project owner. The recovery
   additionally uses the existing protected `release-rook-crates` environment
   and the official crates.io OIDC action (no static token). The dry run
   validates the original Cargo upload payload offline. The live job uploads
   the original `.crate` bytes through the documented registry API, only if
   the exact version is absent. It verifies the public checksum after the
   write, and fails closed on a conflict or uncertain result. Verify that
   the trusted publisher authorizes `dallay/cortex`, `release.yml`, and
   `release-rook-crates` before the live run. This does not enable Cargo
   publication for other releases. See [the Cargo contract](cargo-publication.md).

The recovery is deliberately pinned to this one original run; it is not a
mechanism for selecting arbitrary artifacts. Remove the one-off input and job
in a reviewed follow-up after the recovery completes.

## Recover a stranded version

1. Confirm the GitHub release is stable, the tag resolves to the intended
   commit, and the commit is already on `main`. Do not delete or move the tag.
2. Run the **Release** workflow on `main` with that exact `release_tag` and
   `dry_run=true`. The rehearsal builds the four native targets, validates
   their version, packs all five npm tarballs, and smoke-tests both native Linux containers.
   It does not publish to any registry or upload GitHub Release assets.
3. Before a live run, confirm the repository or organization provides
   `RELEASE_PUBLICATION_ENABLED=true`. Configure approved npm trusted
   publishing for the exact workflow/package, or a scoped bootstrap
   `NPM_TOKEN`; Docker Hub requires its scoped username and token.
   GHCR uses the job's package-write token. Confirm that the GHCR package
   is public before announcing public availability.
4. Dispatch the same workflow on `main` with the same tag and
   `dry_run=false`. Confirm the individual publishing jobs ran, not merely
   that the workflow finished. Verify the four public npm platform packages
   and wrapper, Docker Hub and GHCR index and both child manifest digests
   (including their associated attestation links),
   and GitHub assets and checksums.
5. If only some writes succeed, rerun failed jobs in the same execution so
   the tested artifacts are reused. Existing versions are not overwritten;
   if an integrity check reports different content, stop and investigate.
   Docker publication is serialized per registry. After entering the queue,
   the publisher reads current canonical tags and advances aliases only for
   the newest applicable stable tag.

The multi-architecture workflow supports future tags containing its smoke
contract. It must not be used to replace historical single-architecture
version tags. For recovery of a historical release, retain its original
workflow and tested artifacts. Rerunning failed multi-architecture jobs
reuses verified staging tags only if the corresponding tested image config
matches; incomplete or conflicting indexes fail closed.

Cargo publication is a separate product decision; see
[the release contract](../releasing.md#cargo--cargo-install---git).
