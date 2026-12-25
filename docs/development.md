# Development Guide

This is the repository-wide entry point for local development. Use the product runbooks for local application workflows and `dev/README.md` for Docker-based tests. Run commands from the repository root unless a step says otherwise.

## Requirements

- **Rust**: toolchain, components, and targets declared in `rust-toolchain.toml`.
- **Python**: 3.11+ for task runners, CLI utilities, and pipeline validation.
- **Node.js and pnpm**: requirements declared in the root `package.json` and CI workflow.
- **just**: recommended interface for repository tasks; see `justfile`.
- **GNU Make**: optional alternative; see the tracked `Makefile`.
- **Docker**: required for Docker smoke and E2E workflows only.
- **Operating systems**: Linux, macOS, and Windows. On Windows, execute via Git Bash with GNU Make (e.g. from Chocolatey or MinGW). Port management (`dev/cli/ports.py`) and CLI runners are tested across all three platforms in `.github/workflows/tooling.yml`.

Use `just --list` to see current recipes. `just` and `make` are independent front ends over the same public tasks: neither invokes the other, and choosing either one produces the same result. Shared behavior lives in `dev/cli/`, `dev/ci/pipeline.py`, and the `dev/*.sh` helpers that both files call. Pass arguments to Make targets through `ARGS`, for example `make huginn-run ARGS='--provider mock run "list files"'`. `make help` and `just help` render the same catalog from `dev/cli/help.py`. The `task-parity` and `ci-delegation-parity` invariants in `.github/scripts/check-repo-invariants.py` reject a recipe or target that exists on only one side, and a CI step that one interface reimplements instead of delegating.

## Initial setup

From the repository root:

```bash
# Recommended setup
just setup

# Read-only environment diagnostics
just doctor

# List available task recipes
just --list
```

`just setup` installs dashboard dependencies, checks the Rust toolchain, creates `~/.cortex/rook/config.toml` only if it does not exist, and attempts `codegraph init` when the `codegraph` CLI is installed. It does not overwrite an existing Rook configuration, install CodeGraph, or manage credentials. If `codegraph` is unavailable, setup warns and continues.

`just doctor` does not install or modify anything. It fails when a required tool is missing or when Node.js or pnpm do not meet the repository requirements. Docker, dashboard dependencies, and Cargo tools used by specialized recipes are reported as optional warnings.

Doctor output uses ANSI colors only when it is written to a terminal. Redirected output stays plain text. Set `NO_COLOR=1` to disable colors explicitly, or `DOCTOR_COLOR=always` to force them in files and logs.

GNU Make is an optional alternative:

```bash
make setup
make doctor
make help
```

## Start a product locally

| Product         | Start command                                                    | Guide                                             |
|-----------------|------------------------------------------------------------------|---------------------------------------------------|
| Module Selector | `just run` or `make run` (interactive terminal)                  | Opens interactive menu (Rook, Huginn, website)    |
| Rook backend    | `just rook-run` or `just run backend`                            | [Rook backend development](development/rook.md)   |
| Rook dashboard  | `just run-dashboard`                                             | [Dashboard development](development/dashboard.md) |
| Huginn          | `just huginn-run --provider mock --workspace . run "list files"` | [Huginn development](development/huginn.md)       |

The dashboard requires a running Rook backend for API-backed flows. The Rook and dashboard commands run as separate processes. The product runbooks describe local configuration, manual checks, and focused commands.

## Joint Rook development

Run `just rook` or `make rook` from the repository root to start the backend and dashboard together.
Cargo Watch restarts Rook on Rust code changes and Vite applies HMR to the dashboard.
The command uses ports `3773` and `4747`; they must be available. Press Ctrl-C to
stop both processes.

## Choose the right test

| Scope                            | Command                                                                                                         | Notes                                                                                                                      |
|----------------------------------|-----------------------------------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------|
| Rust workspace                   | `cargo test --workspace --all-features` or `just test`                                                          | Runs workspace tests with all features.                                                                                    |
| Focused Rust package             | `cargo test -p <package>`                                                                                       | Use the affected Cargo package name.                                                                                       |
| Huginn                           | `just huginn-test`                                                                                              | Runs the Huginn architecture guard and product test suite.                                                                 |
| Dashboard                        | `pnpm --filter @dallay/rook-dashboard exec vitest run`                                                          | Runs the dashboard unit tests.                                                                                             |
| Dashboard types and lint         | `pnpm --filter @dallay/rook-dashboard run typecheck` and `pnpm --filter @dallay/rook-dashboard exec biome ci .` | Matches the frontend CI checks.                                                                                            |
| Dashboard conventions            | `node .github/scripts/check-dashboard-conventions.cjs`                                                          | Locale key parity, `*.spec.ts` naming and location, and color literals. Matches the frontend CI checks.                    |
| Workspace dependency inheritance | `python3 .github/scripts/check-workspace-deps.py`                                                               | A member manifest inherits a `[workspace.dependencies]` version with `workspace = true`. Matches the backend CI checks.    |
| Rook Docker smoke test           | `just dev-up`                                                                                                   | Starts the isolated backend container. See the [Docker testing guide](../dev/README.md#path-1--smoke-test-container).      |
| Dashboard/API Playwright E2E     | `just test-e2e`                                                                                                 | Requires Docker and the E2E image. See the [Docker testing guide](../dev/README.md#path-2--playwright-e2e-against-docker). |
| Multi-distribution E2E           | `dev/e2e-test.sh test`                                                                                          | See the [multi-distribution guide](../dev/README.md#path-3--multi-distro-e2e).                                             |

For test selection and manual smoke checks by product, see the [Rook](development/rook.md), [dashboard](development/dashboard.md), and [Huginn](development/huginn.md) runbooks. The [Docker testing guide](../dev/README.md) owns container setup, E2E details, ports, and Docker troubleshooting.

## Pre-PR validation

GitHub Actions runs the complete main and weekly suites. A PR can use the
affected-package Nextest filter once the repository variable `CI_RUST_AFFECTED`
is set to `true`. Leave it unset during the validation period. Compare eligible
PRs against full workspace runs before enabling it. An invalid or ambiguous
package plan runs the full Nextest suite. Cargo still builds the workspace with
its existing features, and doctests and the specialized suites keep their
existing validation.

`just ci` is the complete local pull-request validation sequence. It runs the configured gates in order and stops at the first failure. The sequence includes dependency installation checks, CI contract tests, doctor and issue-labeler tests, dashboard build and lint, Markdown and skills validation, Rust formatting and Clippy, the Huginn architecture guard, workspace checks and tests, Muninn evidence checks, documentation, dependency audits, security scans, coverage, and E2E.

The sequence itself is the manifest in `dev/ci/pipeline.py`. `just ci-*` and `make ci-*` are thin delegations to `python3 dev/ci/pipeline.py step <id>` or `run <group>`, so the two interfaces cannot implement a gate differently. Inspect the plan without running it:

```bash
python3 dev/ci/pipeline.py run local --dry-run
python3 dev/ci/pipeline.py manifest
```

```bash
# Full local PR validation
just ci

# Focused iteration recipes
just ci-lint
just ci-check-only
just ci-test-only
```

`just ci-local` is a compatibility alias for `just ci`. `just ci-ci` runs a fast subset of the manifest (omitting dependency installation, CI contract tests, dashboard build, both coverage steps, E2E, Docker, and the security scanners); it is cheaper feedback, not a replacement for `just ci`.

`just ci-muninn-parity` (also `make ci-muninn-parity`) is not part of either suite yet. It regenerates the Muninn parity matrix in check mode, validates `docs/muninn/specs/parity-status.json` against it and prints the measured parity per status, mode and module. It tracks the 0.9.0 target pinned in `dev/muninn/parity-references.json`, while certified evidence stays on the 0.8.0 pins in `dev/muninn/references.json`. It runs offline but needs the pinned checkouts that file declares under `$MUNINN_REFERENCE_ROOT` (default `dev/muninn/.cache/sources`); `dev/muninn/README.md` explains how to fetch them. The step runs in report mode, where open rows do not fail it; integrity errors always do.

The full sequence requires repository dependencies and these tools: `cargo-audit`, `cargo-llvm-cov`, Docker, Gitleaks, `jq`, `uv`, and Trivy. The recipe does not install system tools. `uv` temporarily prepares the Semgrep version used by CI. Docker must be running for E2E. Temporary coverage and Semgrep artifacts are stored under `~/.cache/cortex-ci` by default; set `CORTEX_CI_TMPDIR` to use another directory.

| CI check                                                                         | Local behavior or limitation                                                                                                                                                                                                                                                                                                                   |
|----------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| CI contracts, doctor, issue labeler, dashboard, Rust, docs, and dependency audit | Run from the local checkout with the same workflow configuration.                                                                                                                                                                                                                                                                              |
| Rust coverage and frontend checks                                                | Generate local reports and enforce configured thresholds; local validation does not upload reports to Codecov.                                                                                                                                                                                                                                 |
| Trivy and Semgrep                                                                | Use the configured scanners and severities. GitHub Actions publishes SARIF and triages alerts; the local Trivy gate fails on HIGH or CRITICAL findings within the local scan scope (respecting configured directory exclusions and `--ignore-unfixed`). Local scan reports are written under `tmp/ci-reports/` and removed when the scan ends. |
| Gitleaks                                                                         | Scans from the merge base of `CI_BASE_REF` to `HEAD`. Set `CI_BASE_REF` if the default local ref `origin/main` differs from the PR target. A shallow local clone may not have the same commit range as GitHub Actions.                                                                                                                         |
| E2E                                                                              | Requires Docker and the `dev/e2e` image and workflow. Local container behavior may differ from `ubuntu-latest`.                                                                                                                                                                                                                                |
| SonarCloud                                                                       | Not run locally; requires `SONAR_TOKEN` and remote service access.                                                                                                                                                                                                                                                                             |
| Windows cross-compile and push builds                                            | Not included in the PR suite; these are push-only GitHub Actions checks.                                                                                                                                                                                                                                                                       |

Consult `.github/workflows/ci.yml`, `dev/ci/pipeline.py`, and the `dev/ci/steps/*.sh` scripts for the source-of-truth sequence. `.github/scripts/ci-local.test.cjs` verifies that manifest gates, shared script commands, and coverage thresholds match the documented workflow gates. For maintainer-only GitHub quality-ruleset preparation and activation, see [GitHub Quality Ruleset: Preparation and Activation](development/ci-quality-ruleset.md).

## Dependency cooldown

Cargo resolves crates with a publish-age cooldown. `.cargo/config.toml` sets `registry.global-min-publish-age = "14 days"`, so Cargo skips crate versions with a `pubtime` less than 14 days ago and reports the versions it held back. Versions without a `pubtime` in the registry index and versions already recorded in `Cargo.lock` are not held back by this cooldown.

```bash
# Show the versions Cargo skipped and why
cargo update --dry-run --verbose

# Take one specific version immediately, without changing the configured window
CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update <crate> --precise <version>
```

Use the override only when a newer release is required. The override disables the publish-age check for the whole resolution, so Cargo can also select recent versions of new or updated transitive dependencies. Review the complete `Cargo.lock` diff before committing it. The selected versions stay in `Cargo.lock` until a later update re-resolves them.

The cooldown requires Cargo 1.100 or newer, and `rust-toolchain.toml` pins that version. Older Cargo versions ignore the setting and print `warning: ignoring registry.global-min-publish-age without -Zmin-publish-age`.

`cargo install` ignores the cooldown, for the installed crate and for its dependencies. CI therefore pins the tool versions it installs (`cargo-audit`, `cargo-llvm-cov`) in `.github/workflows/ci.yml`. Update those pins deliberately.

Renovate applies the same 14-day window to the dependency pull requests it opens, so automation and Cargo agree on when a release becomes eligible.

## Git hooks

The project uses Lefthook for Git hooks. `just setup` installs project dependencies; install hooks manually when needed:

```bash
lefthook install
lefthook run pre-commit
lefthook run pre-push
```

The `pre-push` hook runs the secret scan, Clippy, and workspace tests. The secret-scan script distinguishes findings from scanner failures. If `ggshield` is missing, it warns and skips unless `CORTEX_SECRET_SCAN_REQUIRED` is set to a value other than `0`, `false`, `no`, or `off`; in required mode, it fails closed. See `scripts/pre-push-secret-scan.sh` and its regression test, `scripts/pre-push-secret-scan.test.sh`, for exact behavior.

The `pre-commit` hook runs the workspace dependency check when a `Cargo.toml` is staged, and the dashboard conventions check when a dashboard file is staged. Both read the whole repository and finish in under 100 ms, so the `glob` only decides when they run. The `commit-msg` hook runs `commitlint`, which rejects AI attribution.

## Documentation checks

The Markdown lint and skills-catalog checks used by CI are:

```bash
pnpm exec markdownlint-cli2 "*.md" "docs/**/*.md" ".agents/AGENTS.md" ".agents/contexts/*.md"
node scripts/validate-skills.mjs
```

When documentation changes move or rename sections, verify the affected relative links and heading fragments. Keep product usage and architecture details in their existing guides; use the development runbooks for local build, run, test, and manual-check workflows.

## Troubleshooting

- **SQLite lock in tests:** Check whether another process is using the test database. Do not delete persistent development data as part of routine testing. Use `just db-reset` only with authorization; it removes the Rook database, WAL, and SHM files together.
- **Dashboard does not load:** Confirm that Rook is running and that the Vite `API_TARGET` matches the backend address. Check the browser path and admin session. See the [dashboard runbook](development/dashboard.md).
- **E2E fails or times out:** Check Docker status, ports, and the Playwright workflow in the [Docker testing guide](../dev/README.md#-troubleshooting).
- **`just doctor` reports missing tools:** Install the tools named in its output. `just doctor` does not install them. Run `just doctor-test` to test the diagnostics.
- **Active circuit breaker:** `GET /api/resilience` requires an authenticated session. See the [Rook API reference](rook/api.md) for its response and operations.
- **A CI or Tooling job is cancelled without running:** GitHub-hosted runner pools can run out of capacity, and a job that no runner acquires ends `cancelled` with the annotation "The job was not acquired by Runner of type hosted". `.github/workflows/runner-allocation-rerun.yml` re-runs the failed jobs of that run automatically, up to the third attempt, but only when every failure is such an abandonment or `CI / Required` failing because of one. A real failure is never re-run. The re-run workflow runs from the default branch, so it does not apply to changes to it until they are merged. Jobs that do not depend on the CPU architecture (Tooling, Huginn Seatbelt) use the `macos-15-intel` pool, which has had capacity when the arm64 pool did not.

## Architecture and decisions

- [Rook architecture](rook/architecture.md)
- [Huginn architecture](huginn/architecture.md)
- [General ADR index](adr/README.md)
- [Huginn ADR index](huginn/adr/README.md)

GitHub workflows are in `.github/workflows/`:

- `ci.yml` — pull-request validation, tests, lint, and security checks
- `release.yml` — release publishing
- `labeler.yml` — pull-request labeling

For Docker-specific setup and troubleshooting, use the [Dev Testing Guide](../dev/README.md). For deploy and production operations, use the [Rook deployment guide](rook/deployment.md).
