# Muninn Parity Gate Specification

## Purpose

Defines the `ci-muninn-parity` CI step, which keeps the generated parity matrix honest and reports progress toward
complete parity with agent-memory 0.9.0.

## Requirements

### Requirement: Task exposure

The gate MUST run as a single shared pipeline step and MUST be reachable under the same public task name from both `just` and
`make`. Neither interface may reimplement it. It MUST run without network access, Docker or Neo4j. Its only inputs are the pinned
reference checkouts, the overlay and the repository tree.

#### Scenario: Same result from both interfaces

- GIVEN a clean tree
- WHEN `just ci-muninn-parity` and `make ci-muninn-parity` run
- THEN both execute the same pipeline step and return the same exit status

#### Scenario: Missing reference checkouts

- GIVEN `$MUNINN_REFERENCE_ROOT` does not contain the pinned checkouts
- WHEN the gate runs
- THEN it fails with a message naming the missing checkout and how to fetch it

### Requirement: Integrity failures

The gate MUST fail when any of these holds:

- the committed matrix differs from the regenerated one;
- any overlay integrity rule is violated;
- a `muninn_location` names a path that does not exist in the repository;
- a `test_id` does not resolve to an existing test.

A `test_id` MUST use one of these forms, and resolution MUST be static:

| Form | Resolves to |
|---|---|
| `cargo:<path>::<fn>` | a `#[test]` or `#[tokio::test]` function in a Rust file |
| `pytest:<nodeid>` | a pytest node |
| `vitest:<file>#<name>` | a named test in a vitest file |
| `tck:<receipt>#<nodeid>` | a node that passed in a committed TCK receipt |

#### Scenario: Missing test function

- GIVEN an entry with `test_id: cargo:crates/muninn/neo4j/tests/bolt.rs::does_not_exist`
- WHEN the gate runs
- THEN it fails naming the entry and the unresolved test id

#### Scenario: Missing location

- GIVEN an entry whose `muninn_location` is `crates/muninn/application/src/removed.rs`
- WHEN the gate runs
- THEN it fails naming the missing path

#### Scenario: TCK node failed in receipt

- GIVEN `test_id: tck:<receipt>#<nodeid>` where that node is recorded as failed
- WHEN the gate runs
- THEN it fails for that entry

#### Scenario: Unknown test-id form

- GIVEN `test_id: junit:Foo`
- WHEN the gate runs
- THEN it fails reporting an unsupported test-id form

### Requirement: Progress report

On every run the gate MUST print totals per `status`, per `reference_mode` and per upstream top-level module. It MUST also
print the measured percentage `(implementado + no_aplica) / total`, and the `no_aplica` count per module.
It SHOULD write the same report as machine-readable JSON to a path passed as an argument.

#### Scenario: Report printed on success

- GIVEN a valid overlay where 300 of 1700 rows are `implementado` and 100 are `no_aplica`
- WHEN the gate runs
- THEN it exits 0 and reports 23.5% measured parity with per-status and per-module totals

### Requirement: Enforcement mode

The gate MUST support two modes:

- **report** (default until E16): open rows (`no_implementado`, `parcial`) MUST NOT fail the gate.
- **enforce**: any open row MUST fail the gate and the failing rows MUST be listed.

Integrity failures MUST fail the gate in both modes. The mode MUST be selected explicitly in the pipeline definition, not
through an environment variable that CI could override.

#### Scenario: Report mode tolerates open rows

- GIVEN a valid overlay with open rows
- WHEN the gate runs in report mode
- THEN it exits 0

#### Scenario: Enforce mode rejects open rows

- GIVEN a valid overlay with 3 `no_implementado` rows
- WHEN the gate runs in enforce mode
- THEN it exits non-zero and lists those 3 row ids

#### Scenario: Integrity error in report mode

- GIVEN an overlay with an unknown row id
- WHEN the gate runs in report mode
- THEN it exits non-zero

### Requirement: No regression of existing evidence checks

Adding the gate MUST NOT change the behavior or exit status of `ci-muninn-evidence`. Existing registries
(`api-test-traceability.json`, `bolt-parity-operation-map.csv`, `tests/parity/coverage.yaml`) MUST remain valid inputs
to their current validators.

#### Scenario: Evidence step unaffected

- GIVEN the gate has been added
- WHEN `ci-muninn-evidence` runs on the same tree
- THEN it passes exactly as before
