# Rook source-distribution readiness

Rook's **routine crates.io publication is not enabled**. The one-off
[0.3.0 recovery](release-recovery.md#one-off-recovery-of-rook-030) uses the
original validated archive and a protected Trusted Publishing environment.
A GitHub release or publication on npm or a container registry does not
imply publication on crates.io. See the [release contract](../releasing.md#cargo--cargo-install---git).

## Single-product source distribution

The approved package boundary is `dallay-rook`, with executable `rook`.
The unrelated `rook` registry package is not ours. Keep the existing workspace
crates and their architecture checks; do not publish implementation crates
individually or change `providers-core`'s `publish = false` setting.

The release tooling projects the normal dependency closure into a single
source package. It preserves the original filesystem layout, including
embedded SQL migrations, model catalog and other runtime assets, and rebases
internal Rust paths to modules in the generated distribution. This is a
build artifact, not a second hand-maintained implementation. External
dependencies are resolved from the workspace metadata and Cargo lock, with
incompatible versions, unsupported local features/build scripts and non-crates.io
sources rejected. The generated library is an implementation detail of the CLI,
not a stable standalone API promise.

The legacy command `python3 dev/ci/check_rook_cargo_release.py` remains a
read-only diagnostic for the original multi-crate workspace. Its reports about
unversioned path dependencies and auxiliary publication restrictions are
expected: the workspace itself is not a publishable package. Use the standalone
verification below to exercise the approved publication boundary.

## Build and verify from a clean checkout

Use the release's reviewed Git commit, not a dirty worktree. Build the dashboard
with the workspace's frozen pnpm lockfile:

```bash
pnpm install --filter @dallay/rook-dashboard --frozen-lockfile
pnpm --filter @dallay/rook-dashboard build
staging=$(mktemp -d)
python3 dev/ci/package_rook_source.py --fetch-registry --output "$staging/source"
(
  cd "$staging/source"
  cargo package --locked --offline
)
```

`--fetch-registry` allows a fresh runner to fetch the locked dependency graph;
without it the projection is offline. The generator verifies each registry
package against the original Cargo lock (including checksum) after Cargo
prunes unused workspace packages. It only copies tracked production source and
known generated dashboard assets, rejects symlinks, and never invokes a publish
command. The output must be a new directory outside the checkout.

Extract the `.crate` from `target/package/` under the standalone directory,
then run `cargo install --locked --offline --path <extracted-package> --root
<isolated-install-root>`. The CI job `Verify Rook source package` runs Cargo's
actual package verification and installs from the extracted archive, then runs
`dev/ci/smoke_rook_source_package.py` against the installed binary. The smoke
compares the CLI version, health, dashboard asset bytes and applied SQLite
migrations in a temporary provider-free configuration. No real credentials or
Node runtime are needed by the installed package. The job fails on yanked
registry dependencies as well as any packaging or runtime failure.

## Publication contract

- Confirm `dallay-rook` ownership/availability before an authorized first publish.
- Use a newly reviewed release source if dependencies or runtime code changed;
  never move an existing product tag or overwrite an immutable version.
- Publish only the validated source package, using the release's product version.
  A successful CI archive is not publication. Verify crates.io and a fresh
  registry installation after the publish.
- Do not use a build script to fetch private/internal crate sources or binary
  artifacts, or bypass dependency cooldown, security gates or package verification.
- Do not add a credential to the repository or enable a publishing job before
  the registry authorization and the reviewed release are ready.
