# Rook Data Migration Specification

## Purpose

Define the safe migration of persistent Rook state from `apps/rook-old` to the Laravel Rust Rook. This includes database records and any configuration or file-backed state required by enabled features. Renaming or archiving legacy tables is not a functional data migration: records required by enabled features must be available to the new runtime or the cutover must stop with a clear report.

## Requirements

### Requirement: Preserve Operational Data

The migration MUST preserve all persisted state required to operate features enabled in `apps/rook-old`. The migration inventory MUST cover, where present, admin identities and authorization state, API keys and restrictions, provider connections and encrypted credentials, OpenAI Codex account state, combos and aliases, routing configuration, and usage/audit history used by the product. A record MUST NOT be reported as migrated only because its source table was copied or renamed to `legacy_*`.

#### Scenario: Required records remain usable after migration

- GIVEN legacy state containing active admin access, API keys, provider connections, combos, aliases, and usage history
- WHEN the migration completes successfully
- THEN the new Rook can authenticate and use every migrated record required by its enabled features
- AND migrated relationships and restrictions remain intact

#### Scenario: Required record type has no safe mapping

- GIVEN a source record or file-backed state required by an enabled feature has no verified destination mapping
- WHEN the migration preflight runs
- THEN the migration reports the record type and affected count
- AND the migration MUST NOT mark the destination ready for cutover
- AND all source state remains unchanged and available for rollback

### Requirement: Protect Credentials During Migration

Provider credentials, Codex OAuth tokens, API-key material, passwords, and session secrets MUST NOT be written in plaintext to logs, reports, temporary artifacts, or database columns designated for encrypted or hashed values. Credentials that are moved MUST be encrypted or hashed using the destination's verified security contract.

#### Scenario: Credential can be securely transferred

- GIVEN a legacy credential that can be read using the configured source key
- WHEN the migration transfers it to the new Rook
- THEN the destination stores it using its verified encryption or hashing contract
- AND the credential is not exposed in the migration report or logs

#### Scenario: Credential cannot be securely transferred

- GIVEN a required credential that cannot be decrypted or verified with the configured source material
- WHEN the migration preflight or transfer encounters it
- THEN the migration fails closed before cutover
- AND it identifies the affected record without exposing the credential
- AND the source data remains available for recovery

### Requirement: Validate the Source and Preserve a Backup

The migration MUST validate the legacy database and other required state stores, and create a recoverable backup before writing destination data. The migration MUST NOT alter the source data. If source validation or backup verification fails, the migration MUST stop before cutover.

#### Scenario: Backup is verified before migration

- GIVEN readable legacy database, configuration, and required file-backed state
- WHEN migration begins
- THEN a backup is created and verified before destination data is changed
- AND all source state remains unchanged

#### Scenario: Source or backup validation fails

- GIVEN corrupt, incomplete, locked, or otherwise unreadable source state or backup
- WHEN migration preflight runs
- THEN the migration reports failure and MUST NOT enable cutover
- AND the legacy Rook remains available against the unchanged source state

### Requirement: Migration Is Idempotent and Rejects Partial Results

The migration MUST be safe to retry. Repeating a completed migration against the same source MUST NOT create duplicate active records or silently overwrite newer destination state. A failed transfer MUST NOT be presented as a successful complete migration.

#### Scenario: Retry after a completed migration

- GIVEN a source database already migrated to the destination
- WHEN the same migration is run again with the same migration identity
- THEN active destination records are not duplicated
- AND the report identifies the operation as already applied or safely reconciled

#### Scenario: Failure during transfer

- GIVEN a migration fails while transferring a required record set
- WHEN the failure is handled
- THEN the destination is rolled back or marked unusable for cutover
- AND the report identifies the failed stage and affected record counts
- AND the source remains available

### Requirement: Handle Existing Sessions Explicitly

Existing interactive session tokens MUST NOT be accepted by the new Rook unless the session format and security properties are explicitly verified as compatible. If sessions are not migrated, the cutover MUST invalidate them and require users to authenticate again without disabling their accounts or API keys.

#### Scenario: Sessions are not compatible

- GIVEN valid sessions exist in `apps/rook-old` but their token contract is not verified for the new Rook
- WHEN the migration completes
- THEN those sessions are rejected by the new Rook
- AND users can authenticate again using their preserved account state
- AND the migration report states that re-authentication is required

### Requirement: Verify Data and Rollback Before Cutover

Before cutover, the migration MUST verify record counts, required relationships, and representative application behavior against the destination. It MUST provide a tested rollback path to the legacy Rook and source database. Persistent data MUST NOT be reset or overwritten as a routine test step.

#### Scenario: Destination passes integrity and behavior checks

- GIVEN the destination database has completed migration
- WHEN verification checks run
- THEN required counts and relationships match the migration inventory
- AND representative authentication, provider, API-key, combo, and usage workflows succeed
- AND the legacy source remains available for rollback

#### Scenario: Verification detects a mismatch

- GIVEN a record count, relationship, credential check, or representative workflow differs from the expected result
- WHEN verification completes
- THEN cutover is blocked
- AND the mismatch is reported without exposing secrets
- AND the operator can return to the legacy Rook and source database