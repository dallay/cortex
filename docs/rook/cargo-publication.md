# Rook source-distribution readiness

Rook's **crates.io distribution is not enabled**. A GitHub release or a
publication on npm or a container registry does not imply publication on
crates.io. See the [release contract](../releasing.md#cargo--cargo-install---git).

Run the read-only preflight from a locked checkout:

```bash
python3 dev/ci/check_rook_cargo_release.py
```

The check reports the dependency-first order of all workspace packages
needed to build Rook, including build dependencies across platforms.
It rejects missing dependency versions, explicit registry restrictions,
missing package metadata, and a source archive without the prebuilt
dashboard. It does not publish, contact a registry, or claim that a
passing file-list check verifies a build. Use `--json` for the same
report in a machine-readable form.

## Decisions before enabling crates.io

- Use `dallay-rook` for the registry package and keep `rook` as the
  executable. The unrelated `rook` crate is not ours. Confirm current
  availability and ownership immediately before an authorized publish.
- Decide which local packages should be public and who maintains each.
  Cargo replaces packaged path dependencies with registry dependencies;
  simply adding versions is insufficient. The current Rook build closure
  contains 22 supporting workspace packages, including `providers-core`,
  which explicitly opts out of publication. Until a separate ownership
  decision is approved, keep that opt-out. Either approve a named package
  family with verified ownership, or refactor the publication boundary
  to avoid exposing implementation crates. Do not make a build script
  fetch binary artifacts or private dependencies as a substitute.
- Package the dashboard built from the same commit using the workspace's
  frozen pnpm lockfile. Verify the archive contains its manifest and
  assets, then compile it on a runner without Node or the Cortex
  checkout. A clean `cargo install --locked` must produce a working
  `rook` executable, with a matching version and an accessible
  dashboard. Check the transitive registry graph, license metadata, and
  publication permissions before adding any publish job.
- Do not move an existing product tag to retrofit Cargo metadata. Use a
  newly reviewed release source once the package contract is ready.
