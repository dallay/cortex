# Muninn Parity Inventory Specification

## Purpose

Defines how Muninn derives its parity matrix against the pinned `neo4j-labs/agent-memory`
reference and TCK: which upstream surfaces are inventoried, how each row gets its Muninn-side status,
and which guarantees the generated matrix provides. The matrix measures progress toward the
"100% implemented" acceptance criterion. It does not execute upstream code and is not execution
evidence by itself.

## Requirements

### Requirement: Pinned reference sources

The inventory MUST be generated only from Git objects of these pinned commits:

- the agent-memory oracle at the release tag `python-v0.9.0` (`4ea5fb216b3e236e7b7080d126f75b4b50ee8466`);
- the agent-memory-tck normative pin `b6c72c36bb7486881b87053ee1610f2caf972fb6`.

The generator MUST refuse to run when a checkout's `HEAD` differs from its pin or when a tracked file is modified.
Every row's `source_ref` MUST link to the pinned commit.

#### Scenario: Matching pins

- GIVEN both checkouts are at their pinned commits with no modified tracked files
- WHEN the inventory is generated
- THEN every row's `source_ref` contains the pinned commit of its repository
- AND no row references `9d45af55` or `e60b410f`

#### Scenario: Wrong commit

- GIVEN the agent-memory checkout is at `d41556f1` instead of the pin
- WHEN the inventory is generated
- THEN generation fails with a commit-mismatch error and writes no output

#### Scenario: Dirty checkout

- GIVEN a tracked file in the TCK checkout is modified
- WHEN the inventory is generated
- THEN generation fails with a modified-files error

### Requirement: Inventoried surfaces

The inventory MUST include rows for:

- the Python package modules already inventoried;
- `cli`, `integrations`, `judge.py`, `integration.py` and `testing`;
- the public exports of the TypeScript SDK (`typescript/src` entry point and each `typescript/packages/*` entry point);
- the normative TCK `SPEC.md` clauses and tables.

TypeScript rows MUST be derived statically. The generator MUST NOT execute, import or install
upstream code. A declared source path that is missing at the pinned commit MUST fail generation.

#### Scenario: TypeScript exports appear as rows

- GIVEN the pinned TypeScript entry point exports `MemoryClient`
- WHEN the inventory is generated
- THEN the matrix contains one row for that export with a `source_ref` pointing at its declaration

#### Scenario: Missing declared source

- GIVEN `references.json` declares a source path that does not exist at the pinned commit
- WHEN the inventory is generated
- THEN generation fails and names the missing path

### Requirement: Status overlay join

Every matrix row's `status`, `muninn_location`, `test_id` and `gap_reason` MUST come from the status overlay
`docs/muninn/specs/parity-status.json`. The allowed `status` values are `implementado`, `parcial`, `no_aplica`
and `no_implementado`. A row matched by no entry or rule MUST get `no_implementado`. An exact-id entry MUST take precedence
over a rule. A row matched by more than one rule MUST fail generation. Upstream-derived columns (`id`, `capability`,
`source_ref`, `reference_mode`) MUST NOT be affected by the overlay.

#### Scenario: Unlisted row

- GIVEN a row id with no overlay entry and no matching rule
- WHEN the matrix is generated
- THEN that row has status `no_implementado` and empty `muninn_location` and `test_id`

#### Scenario: Exact entry overrides rule

- GIVEN a rule marks all dunder methods `no_aplica`
- AND an exact entry marks `api:…:MemoryClient.__aenter__` as `implementado`
- WHEN the matrix is generated
- THEN that row is `implementado` and other dunder rows are `no_aplica`

#### Scenario: Overlapping rules

- GIVEN two rules both match the same row id
- WHEN the matrix is generated
- THEN generation fails and names the row and both rules

### Requirement: Overlay integrity

The overlay MUST satisfy all of the following:

- Every exact entry MUST reference an existing row id. Unknown ids MUST fail generation.
- Every rule MUST declare a non-empty `reason` and an `expected_count`. Generation MUST fail when the actual match count differs from it.
- `implementado` and `parcial` entries MUST name at least one `muninn_location` and one `test_id`.
- `no_aplica` entries and rules MUST carry a non-empty reason.

#### Scenario: Stale id after repin

- GIVEN an overlay entry for a row id that no longer exists at the pinned oracle
- WHEN the matrix is generated
- THEN generation fails and lists the orphaned id

#### Scenario: Rule count drift

- GIVEN a rule declaring `expected_count: 40` that now matches 43 rows
- WHEN the matrix is generated
- THEN generation fails, reporting expected 40 and actual 43

#### Scenario: Implemented without test

- GIVEN an entry with status `implementado` and no `test_id`
- WHEN the matrix is generated
- THEN generation fails for that entry

### Requirement: Reproducible output

Generation MUST be deterministic: the same pins and overlay MUST produce byte-identical CSV output, with rows ordered by id
and `\n` line endings. A check mode MUST compare the regenerated output with the committed matrix
without writing, and MUST fail on any difference.

#### Scenario: Check mode detects hand edits

- GIVEN the committed matrix has one row's status edited by hand
- WHEN the generator runs in check mode
- THEN it fails reporting that the matrix does not match its sources

#### Scenario: Idempotent regeneration

- GIVEN unchanged pins and overlay
- WHEN the matrix is generated twice
- THEN both outputs are byte-identical

### Requirement: Evidence-backed seeding

When the overlay is seeded from existing registries, a row MUST become `implementado` only if its `test_id` resolves to an existing
Muninn test. A TCK node id MUST count only for rows covered by a committed Muninn TCK receipt in which that node passed.
Rows without such evidence MUST remain `no_implementado` or `parcial`.

#### Scenario: TCK clause with receipt

- GIVEN SPEC clause `SPEC-1.1.1` maps to a TCK node that passed in the 2026-12-19 Muninn receipt
- WHEN the overlay is seeded
- THEN the clause row is `implementado` with that receipt node as `test_id`

#### Scenario: API declaration without test

- GIVEN an upstream API method mapped to a Muninn location but with no resolvable test
- WHEN the overlay is seeded
- THEN the row is not `implementado`
