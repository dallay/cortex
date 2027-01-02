# Historical Gitleaks alert triage

## Scope and authorization

Issue #821, under epic #816, closes the Gitleaks follow-up that PR #814 left
open. PR #814 remediated the four verified OSV findings (GHSA-qxr8-q827-836c,
GHSA-c859-jr93-m5j4, GHSA-cf2h-pxjq-68xw, GHSA-hqmv-qgp3-jx75) and referred the
remaining historical Gitleaks alerts to this record.

This record covers the 45 open `gitleaks-history` code-scanning alerts (numbers 497–500 and 974–1014) that the `security-deep.yml` scheduled job
reported. It classifies every alert, states the rotation determination, and
records that the scheduled full-history scan stays in place.

## Method

- Alerts were enumerated from the GitHub code-scanning API for tool `Gitleaks`,
  state `open`. The scheduled job publishes them under the SARIF category
  `gitleaks-history`.
- Every alert was re-derived from Git history with Gitleaks v8.28.0 — the
  version `security-deep.yml` installs — using the two repository rules
  `generic_api_key` and `generic_secret` applied over `--log-opts="--all"`
  without any allowlist, so the classification does not depend on the
  configuration under review.
- Values are redacted before they enter this record. The first three and the
  last two characters are kept and the exact length is reported as `[N]`. No raw
  secret value appears in this document or in the change that adds it.
- A value was treated as a candidate credential only after its liveness was
  probed against the issuing service. A value that authenticates nothing is a
  publishable value, not a secret to rotate.

## Classification

| Group                             | Paths | Alerts | Classification             |
|-----------------------------------|-------|--------|----------------------------|
| A. Dashboard test fixtures        | 2     | 15     | Synthetic unit-test values |
| B. Rust test fixtures and helpers | 4     | 16     | Synthetic test values      |
| C. Development and test harness   | 3     | 6      | Synthetic harness values   |
| D. Documentation placeholders     | 2     | 4      | Documentation placeholders |
| E. Vendored skill examples        | 2     | 2      | Synthetic example values   |
| F. Publishable badge token        | 1     | 2      | Publishable badge token    |

### Group A — Dashboard test fixtures (15 alerts)

| Path                                          | Alerts             | Rule             | Redacted evidence                                               |
|-----------------------------------------------|--------------------|------------------|-----------------------------------------------------------------|
| `apps/rook/resources/js/lib/api.spec.ts`     | #981–987, #991–994 | `generic_secret` | `tes…rd[21]` password fixture, `csr…dy[20]` CSRF-token fixture  |
| `apps/rook/resources/js/stores/auth.spec.ts` | #990, #995–997     | `generic_secret` | `tes…rd[21]` password fixture, `rk-…gs[24]` setup-token fixture |

Both files are Vitest suites. The values are constants declared inline in test
bodies, they are never bound to a real account, and they authenticate nothing.

### Group B — Rust test fixtures and helpers (16 alerts)

| Path                                                                   | Alerts                          | Rule             | Redacted evidence                                                                |
|------------------------------------------------------------------------|---------------------------------|------------------|----------------------------------------------------------------------------------|
| `crates/application/rook-usecases/src/auth/set_admin_password.rs`      | #1007, #1009, #1011, #1012      | `generic_secret` | `STR…RD[20]` strong-password constant                                            |
| `crates/application/rook-usecases/src/manage_connections.rs`           | #1003                           | `generic_secret` | `fak…ta[29]` synthetic Google access token                                       |
| `crates/infrastructure/transport-axum/tests/auth_integration_tests.rs` | #1004–1006, #1008, #1013, #1014 | `generic_secret` | `TES…RD[21]`, `TES…NG[27]`, `TES…NY[25]` password constants                      |
| `crates/infrastructure/transport-axum/tests/bootstrap_routes.rs`       | #998–1002                       | `generic_secret` | `TES…RD[21]`, `ran…rd[22]` password constants, `rk-…en[20]` setup-token constant |

The values live in `#[cfg(test)]` modules, integration-test crates, and test
helpers. `ran…rd[22]` is a random-password generator call, not a stored value.

### Group C — Development and test harness (6 alerts)

| Path                                                      | Alerts   | Rule             | Redacted evidence                                               |
|-----------------------------------------------------------|----------|------------------|-----------------------------------------------------------------|
| `dev/docker-compose.test.yml`                             | #974     | `generic_secret` | `cor…00[57]` API-key hash secret, `tes…on[49]` encrypted secret |
| `dev/e2e/run-api-keys-e2e.sh`                             | #1010    | `generic_secret` | `cor…00[58]` API-key hash secret, `tes…ly[32]` test secret      |
| `dev/muninn/tests/test_product_chain_fixture_security.py` | #497–500 | `generic_secret` | `pro…re[21]` generated property fixture                         |

These drive a local test stack. The Compose and shell values are hashes and
placeholders for the test service; the Python value is a generated fixture.

### Group D — Documentation placeholders (4 alerts)

| Path                              | Alerts   | Rule                                | Redacted evidence                                                               |
|-----------------------------------|----------|-------------------------------------|---------------------------------------------------------------------------------|
| `docs/api-key-troubleshooting.md` | #975     | `generic_secret`                    | `you…re[26]` placeholder, plus the allowlisted `rk-…re[20]` API-key placeholder |
| `docs/deployment.md`              | #976–978 | `generic_api_key`, `generic_secret` | `oll…xx[23]` Ollama placeholder, `you…re[21]` hash-secret placeholder           |

The values are illustrative text in prose, not credentials for a service.

### Group E — Vendored skill examples (2 alerts)

| Path                                                                                | Alerts | Rule             | Redacted evidence                  |
|-------------------------------------------------------------------------------------|--------|------------------|------------------------------------|
| `.agents/skills/testing/playwright-best-practices/advanced/authentication-flows.md` | #989   | `generic_secret` | `tes…23[24]` verification token    |
| `.agents/skills/testing/playwright-best-practices/advanced/third-party.md`          | #988   | `generic_secret` | `pi_…ck[23]` payment client secret |

Both are Playwright documentation examples. The tokens are literals in sample
code that never reaches a payment or identity provider.

### Group F — Publishable badge token (2 alerts)

| Path        | Alerts     | Rule             | Redacted evidence                           |
|-------------|------------|------------------|---------------------------------------------|
| `README.md` | #979, #980 | `generic_secret` | `fef…b0[40]` SonarCloud project badge token |

This is the only value in the set that could plausibly be a credential rather
than a fixture, so it was probed before classification. The probe result is in
the rotation determination below.

## Rotation determination

**No confirmed secret was found, so no credential was rotated.**

Two values in the whole set could plausibly be credentials rather than
fixtures, and both are publishable badge tokens.

SonarCloud project badge token, `fef…b0[40]`, from the historical README badge
URL:

- `GET /api/project_badges/measure` returns HTTP 200 for the project with an
  empty token, with an absent token, and with a bogus token. The badge
  endpoint does not authenticate the caller.
- `GET /api/authentication/validate` returns `{"valid":false}` with the token,
  so the token is not a user authentication token.
- `GET /api/issues/search` returns HTTP 401 with the token, so it grants no
  access to the project or its issues.

The value is therefore a publishable badge token that grants no project access,
and SonarCloud project badge tokens are meant to appear in public READMEs. The
value is no longer present in `main`; the current README requests the badge
without a token. It survives only in Git history and in the `.gitleaks.toml`
allowlist entry that describes it.

Codecov badge token, carried by the current README badge URL:

- The value is 10 characters long. The repository rules require 20 or more, so
  Gitleaks never flags it. It is recorded here only because it sits on the
  same badge lines.
- The public badge renders without the value, and the upload endpoint does not
  accept it as an upload credential.

Both values are publishable. Because no live credential was confirmed, there is
no owner to notify and nothing to replace. Had a live credential been
confirmed, the rotation would have been raised with its responsible owner
before any value was changed: the SonarCloud project administrator for a
SonarCloud token, and the repository maintainers for a Codecov upload token.

## Why the alerts stayed open, and how they close

The scheduled job ran on 2026-12-04 at 04:29 UTC and scanned commit
`b57045ef`. Commit `c60a9ae1` (PR #830) added 11 further allowlist entries and
merged at 2026-12-04 at 09:08 UTC, after that run. The scan therefore used an
older `.gitleaks.toml` than the one in `main`.

Re-running the scan with the current configuration and the CI Gitleaks version
over the full history reports no findings:

```text
gitleaks git --config .gitleaks.toml --log-opts="--all" --redact=100 --exit-code 0
1025 commits scanned — no leaks found
```

The commit count was read on 2026-12-07 and grows with every merge; the
relevant fact is that no leak is reported at any commit.

GitHub closes a code-scanning alert when a later upload for the same category
no longer reports it. Alert #973 closed as `fixed` at 2026-12-03T02:33:49Z,
fourteen seconds after the scheduled run that produced the upload started. The
next scheduled run therefore closes the remaining 45 alerts with no manual
dismissal and no loss of this record.

## The scheduled full-history scan is preserved

The `gitleaks-history` job in `security-deep.yml` keeps:

- the `17 3 * * 1-5` schedule (Monday–Friday at 03:17 UTC) and
  `workflow_dispatch`;
- a checkout with `fetch-depth: 0`, so the scan sees the whole history;
- `gitleaks git --config .gitleaks.toml --log-opts="--all" --redact=100
  --report-format sarif --exit-code 0`;
- a SARIF upload under category `gitleaks-history` with the
  `security-events: write` permission.

The scan stays reporting-only through `--exit-code 0`, so it keeps publishing
findings without blocking a merge. `gitleaks-pr` in `ci.yml` remains the
blocking gate, as `SECURITY.md` states.

`.github/scripts/ci-security-scanners.test.cjs` now asserts this contract and
the two-way binding between this record and `.gitleaks.toml`: every path
triaged here must stay allowlisted, and every allowlisted path must stay
documented here. The binding covers both levels of the configuration: the
rule-level `[[rules.allowlists]]` entries listed in Appendix A and the global
`[allowlist]` entries listed in Appendix B. Neither the scan nor the
classification can drift silently.

## Residual finding — OSV alert #1068, `vue-i18n`

This finding arrived after PR #814 merged, so it is not one of the four alerts
that the issue acceptance criteria attributes to #814. It is recorded here
because it is the only open OSV alert and it fails the scheduled OSV scan on
`main`.

- Installed version: `vue-i18n` 11.4.22 (`pnpm-lock.yaml`), declared as
  `^11.4.18` in the dashboard package manifest.
- Advisory: `GHSA-mp7h-j8pr-w35w` / `CVE-2026-144409`.
- The GitHub Advisory API reports the affected range as `>= 9.0.0, <= 11.4.13`
  with the fix in `11.4.14`, so the installed version is above the patched
  release.
- The OSV database entry carries an additional affected range introduced at
  `7.0.0` with no `fixed` event, so the OSV query API reports every version
  from `7.0.0` onwards as affected. Confirmed empirically: `11.4.14`,
  `11.4.26`, and `12.0.0-alpha.17` are all still reported. No published
  version clears the alert, so there is no upgrade path.
- The fix itself is present in the installed tarball. `11.4.13` contains no
  `isUnsafeLocale` symbol; `11.4.14` and `11.4.22` contain it, guarding
  `mergeLocaleMessage` with `isObjectPrototypeKey(locale)`.
- The dashboard does not call `mergeLocaleMessage`, `mergeDateTimeFormat`, or
  `mergeNumberFormat`. It loads two static locales, `en` and `es`, so no
  attacker-controlled locale reaches the affected code path.

The alert is therefore a false positive of the advisory data model, not a
vulnerability in this repository.

Remediation history:

- Under #863, an audited entry was added to `osv-scanner.toml` with
  `effectiveUntil = 2027-02-28`, and the invariant in
  `.github/scripts/ci-security-scanners.test.cjs` was updated to explicitly
  validate this verified advisory false positive alongside the temporary
  unmaintained Rust warnings.

## Appendix A — Gitleaks rule-level allowlist registry

Every path allowlisted by a rule-level `[[rules.allowlists]]` entry in
`.gitleaks.toml`, with the reason recorded in the configuration. "Triaged here"
marks the paths that carry the 45 open alerts classified above or exact
synthetic fixtures used by current Rook migration tests. The migration fixtures
are not historical alerts; their exceptions require both the exact path and an
exact synthetic value. The remaining paths belong to alerts closed by earlier
triage.

The configuration holds 55 rule-level allowlist entries over 46 distinct paths.
The global `[allowlist]` entries are listed separately in Appendix B.

| Path                                                                                | State          | Reason recorded in `.gitleaks.toml`                                                                                                                                                                                  |
|-------------------------------------------------------------------------------------|----------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `.agents/skills/testing/playwright-best-practices/advanced/authentication-flows.md` | Triaged here   | Synthetic verification token in the vendored Playwright authentication-flows example                                                                                                                                 |
| `.agents/skills/testing/playwright-best-practices/advanced/third-party.md`          | Triaged here   | Synthetic payment-intent client secret in the vendored Playwright third-party example                                                                                                                                |
| `.github/scripts/ci-release-publication.test.cjs`                                   | Triaged here   | Synthetic npm auth token fixture in release publication tests                                                                                                                                                        |
| `README.md`                                                                         | Triaged here   | Publishable SonarCloud project badge token in the historical README badge URL; project badge tokens grant no project access and are meant to be public                                                               |
| `apps/rook/e2e/laravel-providers.spec.ts`                                 | Triaged here   | Synthetic valid and invalid API keys in the Laravel provider E2E test                                                                                                                                                 |
| `apps/rook/dashboard/e2e/laravel-providers.spec.ts`                       | Triaged here   | Synthetic valid and invalid API keys in the Laravel provider E2E test                                                                                                                                                 |
| `apps/rook/e2e/laravel-s06.spec.ts`                                       | Triaged here   | Synthetic CSRF token in the Laravel S06 dashboard journey                                                                                                                                                              |
| `apps/rook/dashboard/e2e/laravel-s06.spec.ts`                             | Triaged here   | Synthetic CSRF token in the Laravel S06 dashboard journey                                                                                                                                                              |
| `apps/rook/resources/js/components/KeyDisplayCard.spec.ts`                | Triaged here   | Synthetic plaintext API-key fixture in KeyDisplayCard unit tests                                                                                                                                                       |
| `apps/rook/resources/js/lib/api.spec.ts`                                           | Triaged here   | Synthetic password and CSRF token fixtures in the dashboard API tests                                                                                                                                                |
| `apps/rook/dashboard/src/lib/api.spec.ts`                                 | Triaged here   | Synthetic password and CSRF token fixtures in the dashboard API tests                                                                                                                                                 |
| `apps/rook/resources/js/stores/auth.spec.ts`                                       | Triaged here   | Synthetic passwords and setup token in the dashboard auth-store tests                                                                                                                                                |
| `apps/rook/dashboard/src/stores/auth.spec.ts`                             | Triaged here   | Synthetic passwords and setup token in the dashboard auth-store tests                                                                                                                                                 |
| `apps/rook/src/di.rs`                                                               | Closed earlier | Rook signing-secret helper calls are identifiers, not secret values                                                                                                                                                  |
| `apps/rook/src/server_tests.rs`                                                     | Closed earlier | Fake Codex token fixture in Rook server tests                                                                                                                                                                        |
| `apps/rook/tests/csrf_session_binding.rs`                                           | Triaged here   | Pre-login token helper calls in CSRF session-binding tests                                                                                                                                                           |
| `apps/rook/tests/di_tests.rs`                                                       | Closed earlier | Nonfunctional OAuth token fixture in Rook dependency-injection tests; synthetic admin password fixture in Rook dependency-injection tests                                                                            |
| `apps/rook/tests/laravel_gateway.rs`                                               | Triaged here   | Synthetic admin password and upstream API keys in Laravel gateway integration tests                                                                                                                                  |
| `apps/rook/tests/laravel_oauth.rs`                                                 | Triaged here   | Synthetic OAuth client secret, access tokens, and refresh tokens in Laravel OAuth integration tests                                                                                                                  |
| `apps/rook/tests/laravel_playground.rs`                                            | Triaged here   | Synthetic upstream API-key fixture in Laravel playground integration tests                                                                                                                                           |
| `apps/rook/tests/provider_routes.rs`                                               | Triaged here   | Synthetic Azure API-key fixture in Rook provider route integration tests                                                                                                                                             |
| `crates/application/rook-usecases/src/auth/bootstrap_status.rs`                     | Closed earlier | Generated password fixture in bootstrap status tests                                                                                                                                                                 |
| `crates/application/rook-usecases/src/auth/set_admin_password.rs`                   | Triaged here   | Synthetic strong-password constant in the set-admin-password use-case tests                                                                                                                                          |
| `crates/application/rook-usecases/src/manage_connections.rs`                        | Triaged here   | OAuth client secret field binding in the connection update path; the value is a decrypted blob variable, not a literal secret; synthetic Google access-token fixture declared in the connection use-case test helper |
| `crates/application/rook-usecases/src/manage_connections/tests/mod.rs`              | Closed earlier | Synthetic wrong-credential-kind fixture in the connection credential-kind mismatch test; synthetic Google access-token fixture in the connection credential-kind mismatch test                                       |
| `crates/huginn/runtime/src/tools.rs`                                                | Closed earlier | Synthetic secret markers in the Huginn Seatbelt denial tests                                                                                                                                                         |
| `crates/huginn/runtime/tests/sessions_persistence.rs`                               | Closed earlier | Synthetic persistence-test markers from the published Huginn permission commit                                                                                                                                       |
| `crates/infrastructure/providers-anthropic/tests/provider.rs`                       | Closed earlier | Nonfunctional Anthropic key used to verify sensitive error redaction                                                                                                                                                 |
| `crates/infrastructure/transport-axum/tests/auth_integration_tests.rs`              | Triaged here   | Synthetic password fixtures in the HTTP authentication integration tests                                                                                                                                             |
| `crates/infrastructure/transport-axum/tests/bootstrap_routes.rs`                    | Triaged here   | Random password generator calls and synthetic password fixtures in bootstrap route tests                                                                                                                             |
| `crates/infrastructure/transport-axum/tests/csrf_session_binding.rs`                | Closed earlier | Pre-login token helper calls in CSRF session-binding tests                                                                                                                                                           |
| `crates/muninn/bridge/tests/context.rs`                                             | Closed earlier | Synthetic bearer token in Muninn bridge context tests                                                                                                                                                                |
| `dev/Dockerfile.test-server`                                                        | Closed earlier | Synthetic hash secret in the test-server Docker image                                                                                                                                                                |
| `dev/docker-compose.test.yml`                                                       | Triaged here   | Synthetic API-key hash secret in the Docker Compose test service                                                                                                                                                     |
| `dev/e2e/run-api-keys-e2e.sh`                                                       | Triaged here   | Synthetic API-key hash secret in the Rook end-to-end Docker test                                                                                                                                                     |
| `dev/muninn/tests/test_gm05_build.py`                                               | Closed earlier | Synthetic cargo registry token fixture in the GM-05 build harness test                                                                                                                                               |
| `dev/muninn/tests/test_product_chain_fixture_security.py`                           | Triaged here   | Synthetic password assignment in the Muninn product-chain fixture security tests                                                                                                                                     |
| `dev/rook/capture_gateway.py`                                                      | Triaged here   | Synthetic setup token, admin password, and provider API key in the local gateway parity harness                                                                                                                     |
| `dev/rook/test_capture_gateway.py`                                                 | Triaged here   | Synthetic inherited credential values in gateway capture environment tests                                                                                                                                           |
| `docs/api-key-troubleshooting.md`                                                   | Triaged here   | Documentation example showing the Rook API-key prefix and placeholder; documentation placeholder for the generated hash secret in the API-key troubleshooting guide                                                  |
| `docs/architecture/cortex-overview.html`                                            | Closed earlier | JavaScript token variable assigned the geometry helper in the generated Cortex architecture diagram                                                                                                                  |
| `docs/architecture/huginn-architecture.html`                                        | Closed earlier | JavaScript token variable assigned the geometry helper in the generated Huginn architecture diagram                                                                                                                  |
| `docs/architecture/muninn-architecture.html`                                        | Closed earlier | JavaScript token variable assigned the geometry helper in the generated Muninn architecture diagram                                                                                                                  |
| `docs/architecture/rook-architecture.html`                                          | Closed earlier | JavaScript token variable assigned the geometry helper in the generated Rook architecture diagram                                                                                                                    |
| `docs/deployment.md`                                                                | Triaged here   | Documentation placeholder for a nonfunctional local Ollama API key in the former deployment guide; documentation placeholder for the hash secret in the former deployment guide                                      |
| `docs/rook/deployment.md`                                                           | Closed earlier | Documentation example showing a nonfunctional Ollama API-key placeholder; documentation placeholders for generated secret values                                                                                     |

## Appendix B — Gitleaks global allowlist registry

The global `[allowlist]` section of `.gitleaks.toml` excludes whole trees from
every rule. These are structural excludes, not triaged findings: none of them
carries an alert, and none of them describes repository content. They are
recorded here so that the binding between this record and the configuration
covers the whole file, not only the rule-level entries.

| Pattern           | Scope          | Reason                                                                       |
|-------------------|----------------|------------------------------------------------------------------------------|
| `node_modules/.*` | Global exclude | Installed dependency tree; not committed and not part of the scanned surface |
| `target/.*`       | Global exclude | Rust build output; not committed and not part of the scanned surface         |
| `\.git/.*`        | Global exclude | Git metadata directory; not a tracked path                                   |
