# ADR-0001: Single-product Cargo source distribution

- **Status:** Accepted
- **Date:** 2026-12-22
- **Scope:** Rook crates.io distribution only

## Context

The Rook binary requires a workspace closure of 22 auxiliary crates. Cargo
registry packages cannot depend on path-only crates, and `providers-core`
explicitly disallows independent publication. Publishing the full family would
create 22 additional registry products and maintenance commitments. The
existing release-tag `rook` name is already held by an unrelated registry
package. [ADR-0015](../../huginn/adr/0015-separate-product-releases-from-cargo-publishing.md)
correctly separated product releases from publication of technical crates.

## Decision

Prepare one `dallay-rook` registry source package that installs `rook`.
Project the actual Rook workspace dependency closure into a deterministic
source archive using the reviewed source commit and its lockfile. Maintain
all existing workspace crate boundaries and Bazel mappings; do not make
independent internal crate publications or replace the original development
architecture with a single crate. Build and embed the dashboard from the
frozen pnpm lock and include source assets and migrations.

Require verified Cargo packaging, a locked isolated installation and runtime
smoke before first publication. Registry ownership/authorization remains a
separate operational decision. This supersedes only ADR-0015's proposed
publication of the transitive crate family for the Rook crates.io phase;
other product release, acceptance and distribution rules remain in force.

## Alternatives

- **Publish the full transitive crate family:** rejected because it exposes
  implementation crates as individually versioned registry packages.
- **Collapse the development workspace:** rejected because compiler-enforced
  domain and adapter boundaries are valuable independently of packaging.
- **Download a binary from a Cargo build script:** rejected because it is not
  genuine source distribution, introduces hidden build-time I/O and cannot
  establish source/lockfile provenance.

## Consequences

The release tooling must maintain and test a source projection when workspace
source syntax or dependency inputs evolve. It fails closed on unsupported
inputs. The registry package's internal modules are not independent stable
APIs. A new reviewed release is required whenever runtime code or locked
external versions change; existing tags and published versions remain intact.

See the [source distribution contract](../cargo-publication.md) for executable
commands and the required CI checks.
