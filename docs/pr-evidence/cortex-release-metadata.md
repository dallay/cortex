# Cortex component release metadata regression

The fixtures are the generated release PRs, compared with Cortex main
`af65573841eb549b5ae1d5efa97f404fafffb844`. All work was in disposable checkouts.
The public PRs, tags, and channel settings were not changed.

## Before and after

| Candidate                                                | Before: `cargo metadata --locked`          | After: workspace-only lock update and locked metadata                                 |
|----------------------------------------------------------|--------------------------------------------|---------------------------------------------------------------------------------------|
| [Rook #751](https://github.com/dallay/cortex/pull/751)   | Failed: Rook manifest 0.1.0, lock 0.0.1    | Pass: only Rook moves to 0.1.0                                                        |
| [Huginn #752](https://github.com/dallay/cortex/pull/752) | Failed: lock also advanced Rook and Muninn | Pass: Huginn stays at 0.1.0; the sibling lock entries match their unchanged manifests |
| [Muninn #874](https://github.com/dallay/cortex/pull/874) | Failed: Muninn manifest 0.2.0, lock 0.1.0  | Pass: only Muninn moves to the fixture's proposed 0.2.0                               |

Registry and Git entries (including checksums and dependency references) match
main in all three corrected Cargo lockfiles. The Cargo inventory updates
18 Rook entries, 25 Huginn entries, and four Muninn entries. The mappings
and reviewed exclusions are identical before and after. The synchronization
command finished with strict Bazel lockfile resolution and inventory coverage
of 324 of 330 mapped targets plus six reviewed exclusions on all three
candidates.

Rook's original wrapper and four optional-dependency pins were 0.0.1. Applying
the component-relative JSON updates to the Rook fixture makes the packaging
contract pass and `npm pack --dry-run --ignore-scripts` report
`@dallay/rook@0.1.0`. The updated security policy contract also passes on
both Rook and Huginn release fixtures without reducing support assertions or
security jobs.

This change provides a repeatable candidate preparation command. It does not
change Release Please's shared-lockfile algorithm, automate writes to its
branches, or approve any release version. A locked metadata or inventory
check is not evidence that release images were built or published.
