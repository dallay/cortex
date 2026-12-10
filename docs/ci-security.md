# CI security coverage and scanning capabilities audit

This document defines the baseline audit of security scanning controls across Cortex CI and scheduled pipelines, established as part of the CI/CD Performance and Reliability initiative ([#816](https://github.com/dallay/cortex/issues/816), [#825](https://github.com/dallay/cortex/issues/825)).

**Contract invariant:** No security controls are retired in this delivery. All existing gates, scheduled deep scans, and reporting mechanisms remain fully active.

---

## 1. Scanner Inventory

Each scanner operates with a distinct cadence, targeted scope, rule enforcement set, and blocking behavior. In `ci.yml`, pull requests targeting and pushes to `main` or `develop` trigger CI, along with a weekly run on Mondays at 04:43 UTC. Pushes to `main`, scheduled runs, and runs with unclassified paths select Semgrep, Cargo Audit, Trivy, and SonarCloud regardless of the path filters. The other selection rules are listed below.

### 1.1 Secret Detection

#### Gitleaks in CI (`gitleaks-pr`)

- **Workflow & Job:** `.github/workflows/ci.yml` &rarr; `gitleaks-pr`
- **Cadence:** Every `ci.yml` run, regardless of changed paths. Always expected by `CI / Required` (`when: () => true`).
- **Scope:** Commits introduced in the PR branch (`BASE_SHA..HEAD_SHA`) on pull requests; all available repository history (`--all`) on pushes and scheduled runs.
- **Rules & Engine:** Gitleaks CLI `v8.28.0` with `.gitleaks.toml`. Custom literal-pinned rules for `generic_api_key`, `aws_access_key`, `aws_secret_key`, `generic_secret`, and `openai_gcp_hf_api_key`. Strict rule-level and path-level allowlists verified against historical triage.
- **Enforcement & Blocking:** **Hard blocking gate**. Runs with `--exit-code 1`. Any un-allowlisted secret finding immediately fails the job and blocks the aggregate `CI / Required` merge gate. Uploads SARIF to GitHub Code Scanning category `gitleaks-pr`.

#### Gitleaks in Security Deep (`gitleaks-history`)

- **Workflow & Job:** `.github/workflows/security-deep.yml` &rarr; `gitleaks-history`
- **Cadence:** Scheduled nightly Monday–Friday at 03:17 UTC (`cron: '17 3 * * 1-5'`), and manual `workflow_dispatch`.
- **Scope:** Entire repository git history across all commits (`fetch-depth: 0`, `--log-opts="--all"`).
- **Rules & Engine:** Gitleaks CLI `v8.28.0` with `.gitleaks.toml`.
- **Enforcement & Blocking:** **Reporting-only**. Runs with `--exit-code 0`. Uploads SARIF report to GitHub Code Scanning category `gitleaks-history` and retains raw evidence artifacts for 21 days for audit and rotation verification.

#### GitGuardian Scan (`gitguardian-scan`)

- **Workflow & Job:** `.github/workflows/gitguardian-scan.yml` &rarr; `gitguardian-scan`
- **Cadence:** Pushes to and pull requests targeting `main` or `develop`. Fork and Dependabot pull requests are excluded. The scan uses `GITGUARDIAN_API_KEY`.
- **Scope:** Repository diffs and commit payloads.
- **Rules & Engine:** Reusable workflow `dallay/common-actions/.github/workflows/gitguardian-scan.yml` backed by GitGuardian cloud policy engine and secret detectors.
- **Enforcement & Blocking:** **Independent check run**. Publishes its own GitHub check run status. Operates as an external secondary verification layer without halting the internal `CI / Required` gate script.

---

### 1.2 Static Application Security Testing (SAST)

#### Semgrep in CI (`semgrep-pr`)

- **Workflow & Job:** `.github/workflows/ci.yml` &rarr; `semgrep-pr`
- **Cadence:** All `main` pushes and weekly CI runs. On other CI runs, selected for backend, Docker, or GitHub workflow changes, or for unclassified paths.
- **Scope:** Rust source code, Dockerfiles, and GitHub Actions workflow files.
- **Rules & Engine:** Pinned `semgrep==1.126.0` on CPython 3.11 with `setuptools<81`. Rule packs: `p/rust`, `p/dockerfile`, `p/github-actions`.
- **Filtering & Exceptions:** Pre-flight validation executes `test-semgrep-path-exceptions.py` and `check-semgrep-path-exceptions.py`. Post-scan filtering via `.github/scripts/filter-semgrep-sarif.jq` permits only authorized in-source suppressions for `rust.actix.path-traversal.tainted-path.tainted-path` on vetted file paths.
- **Enforcement & Blocking:** **Hard blocking gate**. Evaluates with `--severity ERROR`. Evaluated by `semgrep-pr-gate.sh`; any remaining un-suppressed findings produce exit code 1, which blocks `CI / Required`. Uploads filtered SARIF to category `semgrep-pr`.

#### Semgrep in Security Deep (`semgrep-full`)

- **Workflow & Job:** `.github/workflows/security-deep.yml` &rarr; `semgrep-full`
- **Cadence:** Scheduled nightly Monday–Friday at 03:17 UTC, and manual `workflow_dispatch`.
- **Scope:** Monorepo codebase (Rust, Docker, GitHub Actions).
- **Rules & Engine:** Pinned `semgrep==1.126.0`. Rule packs: `p/rust`, `p/dockerfile`, `p/github-actions`. Runs across all severities (`INFO`, `WARNING`, `ERROR`).
- **Enforcement & Blocking:** **Reporting-only**. Does not halt the pipeline. Uploads filtered SARIF to GitHub Code Scanning category `semgrep-full` and preserves raw reports for 21 days for proactive backlog triage.

#### CodeQL (GitHub Code Scanning)

- **Configuration:** `.github/code-scanning/codeql-config.yml`
- **Cadence:** Triggered on PR and push per repository code scanning schedule.
- **Scope:** Rust language codebase (`languages: [rust]`). Explicitly ignores tests, benchmarks, examples, and dev tools (`**/tests/**`, `**/test/**`, `**/benches/**`, `**/examples/**`, `dev/**`).
- **Rules & Engine:** GitHub CodeQL engine executing the `security-and-quality` query pack for deep interprocedural taint tracking, AST dataflow, and vulnerability analysis.
- **Enforcement & Blocking:** **Independent Code Scanning gate**. Publishes results to GitHub Security Alerts tab and decorates PRs according to repository branch protection rules.

#### SonarCloud (`sonar`)

- **Workflow & Job:** `.github/workflows/ci.yml` &rarr; `sonar`
- **Cadence:** All `main` pushes and weekly CI runs. On other CI runs, selected for pull requests that are not documentation only, backend, frontend, or GitHub workflow changes, or unclassified paths. A selected job requires `SONAR_TOKEN` and fails credential validation if it is missing.
- **Scope:** Monorepo sources: `apps` (Rook Rust, Huginn Rust, Dashboard Vue/TS) and `crates` (all workspace crates). Integrates LCOV coverage from Rust (`coverage/rust-lcov.info`) and Dashboard Vitest (`apps/rook/dashboard/coverage/lcov.info`).
- **Rules & Engine:** SonarCloud scanner (`sonarqube-scan-action@v8.4.1`) configured via `sonar-project.properties`. Evaluates security hotspots, vulnerabilities, bugs, code smells, duplication (CPD), and coverage exclusions.
- **Enforcement & Blocking:** Required job in `ci.yml` under `CI / Required`. Direct synchronous blocking wait (`sonar.qualitygate.wait`) is temporarily relaxed to avoid failing on new excluded extension crates, but quality status decorates PRs and reports to SonarCloud dashboard.

---

### 1.3 Dependency Vulnerability Scanning & Software Composition Analysis (SCA)

#### Cargo Audit (`audit`)

- **Workflow & Job:** `.github/workflows/ci.yml` &rarr; `audit` (also available locally via `just audit` and `just ci-audit`).
- **Cadence:** All `main` pushes and weekly CI runs. On other CI runs, selected for backend or GitHub workflow changes, or for unclassified paths. Run locally prior to push.
- **Scope:** Pinned Rust dependency graph in `Cargo.lock`.
- **Rules & Engine:** Pinned `cargo-audit 0.23.0` running `cargo audit`. Evaluates against the complete, up-to-date RustSec Advisory Database.
- **Enforcement & Blocking:** **Hard blocking gate**. Known security advisories fail the job and therefore fail `CI / Required`. Yanked crates produce warnings by default; `--deny yanked` makes those warnings blocking.

#### OSV-Scanner (`osv-scanner.yml`)

- **Workflow & Jobs:** `.github/workflows/osv-scanner.yml` &rarr; `scan-pull-request`, `scan-merge-group`, `scan-scheduled`, and gating job `scan-pr`.
- **Cadence:**
    - **Pull Requests:** Triggered on PRs to `main` and `develop`.
    - **Merge Groups:** Triggered during merge queue validation (`scan-merge-group`).
    - **Scheduled & Push:** Weekly on Tuesday at 03:17 UTC (`cron: "17 3 * * 2"`), and on direct pushes to `main` and `develop`.
- **Scope:** Monorepo-wide recursive lockfile inspection (`Cargo.lock`, `pnpm-lock.yaml`).
- **Rules & Engine:** `google/osv-scanner-action@v2.7.1` backed by Google's Open Source Vulnerabilities (OSV) database. Policy configured in `osv-scanner.toml`. Suppressions in `[[IgnoredVulns]]` require explicit `reason` and strict expiration date `effectiveUntil` (e.g. temporary unmaintained warnings pending cooldowns or verified advisory data model false positives).
- **Enforcement & Blocking:** **Independent PR and merge queue check**.
    - In PRs and merge groups, compares baseline vulnerabilities (`old-results.json` vs `new-results.json`) and fails the comparison when it finds new vulnerabilities. `scan-pr` requires the comparison to succeed. Its failure blocks merges only if repository protection settings require the check. It is separate from `CI / Required`.
    - In scheduled and push runs, performs full audit reporting and SARIF export to GitHub Code Scanning.

#### Trivy (`trivy-fs` and `trivy-full`)

- **Workflow & Jobs:**
    - `.github/workflows/ci.yml` &rarr; `trivy-fs`
    - `.github/workflows/security-deep.yml` &rarr; `trivy-full`
- **Cadence:**
    - **CI:** All `main` pushes and weekly CI runs. On other CI runs, selected for backend, frontend, Docker, or GitHub workflow changes, or for unclassified paths.
    - **Security Deep:** Scheduled nightly Monday–Friday at 03:17 UTC.
- **Scope:** Monorepo filesystem, package lockfiles, and container/IaC files (`scan-type: fs`, `scanners: vuln,misconfig`).
- **Rules & Engine:** Aqua Security Trivy CLI `v0.76.2` (`aquasecurity/trivy-action`).
    - In CI: Scans with `severity: HIGH,CRITICAL`, `ignore-unfixed: true`.
    - In Security Deep: Scans with `severity: UNKNOWN,LOW,MEDIUM,HIGH,CRITICAL`.
- **Enforcement & Blocking:**
    - In CI (`trivy-fs`): Runs with `exit-code: '0'` and uploads SARIF to GitHub Code Scanning category `trivy-fs`. Monitored by `CI / Required` through `RESULT_TRIVY_FS` to verify job execution health and integrity.
    - In Security Deep (`trivy-full`): Reporting-only. Uploads full-spectrum SARIF to category `trivy-full` and preserves artifacts for 21 days.

---

### 1.4 Supply Chain Governance & Automated Remediation

#### Cargo Publish-Age Cooldown & Renovate Bot

- **Configuration:** `.cargo/config.toml` (`global-min-publish-age = "14 days"`), `renovate.json` (top-level `minimumReleaseAge: "14 days"`), and `pnpm-workspace.yaml` (`minimumReleaseAge: 4320` minutes).
- **Cadence:** Continuous on local cargo resolution and weekly Renovate schedule (`* 0-6 * * 1`).
- **Scope:** Monorepo Rust dependencies (`Cargo.lock`) and Node.js packages (`pnpm-lock.yaml`).
- **Rules & Engine:** Cargo uses a 14-day publish age cooldown. Renovate defaults to 14 days, with a seven-day minimum for eligible `lefthook` updates. pnpm uses a three-day minimum release age.
- **Enforcement & Blocking:** Cargo and pnpm apply their configured ages during dependency resolution. The `cooldown-alignment` invariant in `check-repo-invariants.py` compares only the global Cargo value with Renovate’s top-level value. It does not check package overrides or enforce a 14-day age for every npm version adopted. Renovate manages automated dependency updates with `osvVulnerabilityAlerts: true`.

#### Dependabot

- **Cadence:** Continuous background monitoring via GitHub Advisory Database.
- **Scope:** Root and member repository manifests.
- **Rules & Engine:** GitHub-native dependency graph alerts.
- **Enforcement & Blocking:** Non-blocking advisory and PR creation layer.

---

## 2. Capabilities Matrix

For jobs in `ci.yml`, PRs target and pushes go to `main` or `develop`. Weekly CI runs on Mondays at 04:43 UTC.

| Scanner / Control           | Primary Workflow & Job                                                 | Cadence & Trigger                                                                                                                      | Scope / Targets                                                 | Rules & Severities                                                                | Blocking Gate                                                                                                                   | Reporting & Artifacts                            |
|:----------------------------|:-----------------------------------------------------------------------|:---------------------------------------------------------------------------------------------------------------------------------------|:----------------------------------------------------------------|:----------------------------------------------------------------------------------|:--------------------------------------------------------------------------------------------------------------------------------|:-------------------------------------------------|
| **Gitleaks (PR)**           | `.github/workflows/ci.yml`<br>`gitleaks-pr`                            | All CI PRs, pushes & weekly runs                                                                                                       | Commit diff (`BASE..HEAD`) or `--all` on pushes and weekly runs | `.gitleaks.toml` custom patterns; strict allowlists                               | **Yes** (`CI / Required`, `exit-code 1`)                                                                                        | SARIF to Code Scanning (`gitleaks-pr`)           |
| **Gitleaks (History)**      | `.github/workflows/security-deep.yml`<br>`gitleaks-history`            | Nightly Mon–Fri (03:17 UTC) & manual                                                                                                   | Full repository history (`fetch-depth: 0`, `--all`)             | `.gitleaks.toml` custom patterns                                                  | No (Reporting-only, `exit-code 0`)                                                                                              | SARIF (`gitleaks-history`), Artifacts (21 days)  |
| **GitGuardian**             | `.github/workflows/gitguardian-scan.yml`<br>`gitguardian-scan`         | PRs targeting and pushes to `main` or `develop`; excludes fork and Dependabot PRs                                                      | Repository commits & file changes                               | GitGuardian SaaS policy engine                                                    | Independent check run                                                                                                           | GitGuardian dashboard & check status             |
| **Semgrep (PR)**            | `.github/workflows/ci.yml`<br>`semgrep-pr`                             | `main` pushes & weekly CI; otherwise backend, Docker, GitHub workflow, or unclassified paths                                           | Rust source, Dockerfiles, GitHub Actions                        | `p/rust`, `p/dockerfile`, `p/github-actions`; `--severity ERROR`; filtered via JQ | **Yes** (`CI / Required`, `semgrep-pr-gate.sh`)                                                                                 | Filtered SARIF (`semgrep-pr`), raw artifact      |
| **Semgrep (Full)**          | `.github/workflows/security-deep.yml`<br>`semgrep-full`                | Nightly Mon–Fri (03:17 UTC) & manual                                                                                                   | Full monorepo codebase                                          | `p/rust`, `p/dockerfile`, `p/github-actions`; all severities (`INFO`–`ERROR`)     | No (Reporting-only)                                                                                                             | Filtered SARIF (`semgrep-full`), raw artifact    |
| **CodeQL**                  | Native Code Scanning & SARIF upload                                    | PR & push schedule                                                                                                                     | Rust production codebase (excludes tests/benches/dev)           | Query suite: `security-and-quality`                                               | GitHub Code Scanning branch protection                                                                                          | Security Alerts tab, inline PR annotations       |
| **SonarCloud**              | `.github/workflows/ci.yml`<br>`sonar`                                  | `main` pushes & weekly CI; otherwise PRs that are not documentation only, or backend, frontend, GitHub workflow, or unclassified paths | Monorepo Rust (`apps`, `crates`) & Dashboard TS/Vue             | SonarQube Cloud rules; LCOV test coverage integration                             | **Yes** (`CI / Required`); selected job fails credential validation without `SONAR_TOKEN`                                       | SonarCloud dashboard, PR status decoration       |
| **Cargo Audit**             | `.github/workflows/ci.yml`<br>`audit` / `just ci-audit`                | `main` pushes & weekly CI; otherwise backend, GitHub workflow, or unclassified paths; also local                                       | Rust dependencies in `Cargo.lock`                               | RustSec Advisory Database; locked CLI `v0.23.0`                                   | **Yes** (`CI / Required`) for security advisories; yanks warn by default and block with `--deny yanked`                         | CI job logs, console output                      |
| **OSV-Scanner**             | `.github/workflows/osv-scanner.yml`<br>`scan-pull-request` / `scan-pr` | PR, Merge Group, Weekly (Tue 03:17 UTC), Push                                                                                          | Monorepo lockfiles (`Cargo.lock`, `pnpm-lock.yaml`)             | OSV database; `osv-scanner.toml` with expired `effectiveUntil` checks             | `scan-pr` fails if the comparison fails; blocks merges only if required by repository protection; separate from `CI / Required` | SARIF upload, Step summaries, PR annotations     |
| **Trivy (CI)**              | `.github/workflows/ci.yml`<br>`trivy-fs`                               | `main` pushes & weekly CI; otherwise backend, frontend, Docker, GitHub workflow, or unclassified paths                                 | Monorepo filesystem, lockfiles, configs                         | `vuln,misconfig`; `severity: HIGH,CRITICAL`; `ignore-unfixed: true`               | Monitored by `CI / Required`                                                                                                    | SARIF upload (`trivy-fs`)                        |
| **Trivy (Full)**            | `.github/workflows/security-deep.yml`<br>`trivy-full`                  | Nightly Mon–Fri (03:17 UTC) & manual                                                                                                   | Full filesystem, dependencies, and IaC                          | `vuln,misconfig`; all severities (`UNKNOWN`–`CRITICAL`)                           | No (Reporting-only)                                                                                                             | SARIF upload (`trivy-full`), Artifacts (21 days) |
| **Supply Chain Governance** | `.cargo/config.toml`<br>`renovate.json`<br>`pnpm-workspace.yaml`       | Continuous local/CI + Weekly Renovate                                                                                                  | Cargo registry dependencies & npm packages                      | Cargo and Renovate default: 14 days; Renovate `lefthook`: 7 days; pnpm: 3 days    | Invariant checks alignment of global Cargo and Renovate values only                                                             | Dependency Dashboard, automated PR batches       |

---

## 3. Coverage and Complementarity Analysis

The coexistence of multiple scanners within the same domain is an intentional **Defense in Depth** strategy. Each tool addresses specific threat vectors, lifecycle stages, and speed-versus-depth trade-offs.

```
                    ┌────────────────────────────────────────────────────────┐
                    │               PR & Fast Feedback Gate                  │
                    │  (Synchronous, deterministic, differential, blocking) │
                    └───────┬────────────────────────┬───────────────┬───────┘
                            │                        │               │
                            ▼                        ▼               ▼
                     [Gitleaks PR]            [Cargo Audit]    [Semgrep PR]
                     Custom regex             RustSec DB       ERROR AST rules
                     Commit range             Cargo.lock       Rust/Docker/CI
                            │                        │               │
┌───────────────────────────┴────────────────────────┼───────────────┴───────────────────────────┐
│                           Broader Asynchronous & Secondary Validation                         │
├───────────────────────────────┬────────────────────┴──────────┬────────────────────────────────┤
│ Secret Scanning               │ Dependency / SCA              │ Static Code Analysis (SAST)    │
│ - GitGuardian (SaaS ML)       │ - OSV-Scanner (Rust + JS PR   │ - CodeQL (Deep taint analysis) │
│ - Gitleaks Deep (Full History)│   differential comparison)    │ - SonarCloud (Quality, bugs,   │
│                               │ - Trivy FS (Container/IaC/FS) │   coverage correlation)        │
│                               │ - Renovate + release ages    │ - Semgrep Deep (All severities)│
└───────────────────────────────┴───────────────────────────────┴────────────────────────────────┘
```

### 3.1 Secret Scanning: Gitleaks vs. GitGuardian

- **Complementarity:**
    - **Gitleaks** runs locally and in the fast CI path with deterministic, repository-curated regex patterns (`.gitleaks.toml`). Local scanning has no external network dependency once Gitleaks is installed. The CI job downloads the CLI from GitHub and can fail before scanning if the download is unavailable. Findings outside the verified allowlists fail the fast CI job.
    - **GitGuardian** uses cloud-based machine learning and behavioral heuristics to detect broader classes of leaked secrets (including provider credentials with atypical structures). It serves as an independent secondary safety net that checks PRs asynchronously.
- **Overlap & Justification:** Both detect API tokens and passwords. Gitleaks scans with deterministic local rules, and GitGuardian provides broader threat intelligence through its cloud service.

### 3.2 Dependency Vulnerability Management: Cargo Audit vs. OSV-Scanner vs. Trivy

- **Complementarity:**
    - **Cargo Audit** is dedicated exclusively to Rust. Running locally via `just ci-audit` and in CI, it checks `Cargo.lock` against the RustSec Advisory Database. Known security advisories fail the audit. Yanked crates warn by default and can be made blocking with `--deny yanked`.
    - **OSV-Scanner** provides cross-ecosystem coverage, scanning both Rust (`Cargo.lock`) and Node.js (`pnpm-lock.yaml`). Its differential PR check compares base and head revisions: new vulnerabilities fail the comparison. Whether that failure blocks a merge depends on whether repository protection requires `scan-pr`.
    - **Trivy** inspects the broader filesystem, configuration files, and Docker assets, catching misconfigurations alongside high/critical CVEs with available upstream patches (`ignore-unfixed: true`).
- **Overlap & Justification:** Cargo Audit provides instant, zero-noise Rust protection. OSV-Scanner unifies polyglot dependency auditing with differential gating. Trivy bridges the gap between software packages and container/filesystem infrastructure.

### 3.3 SAST & Code Quality: Semgrep vs. CodeQL vs. SonarCloud

- **Complementarity:**
    - **Semgrep** is a lightweight, pattern-based AST engine running directly within CI runners in seconds. Confined to high-confidence `ERROR` rules (`p/rust`, `p/dockerfile`, `p/github-actions`) and managed suppressions, it acts as an immediate syntax-aware firewall.
    - **CodeQL** performs deep interprocedural semantic dataflow analysis and taint tracking across Rust source code, identifying complex vulnerability paths that single-file pattern matchers cannot reach.
    - **SonarCloud** unifies quality, reliability, and security across both Rust and Vue/TypeScript. It correlates static analysis with unit/integration test coverage (LCOV) and tracks technical debt and duplication over time.
- **Overlap & Justification:** Semgrep blocks obvious mistakes in seconds in CI; CodeQL uncovers subtle interprocedural flaws; SonarCloud tracks holistic maintainability and quality gates across the monorepo.

### 3.4 Supply Chain Protection: Cooldowns and Automation

- **Complementarity:**
    - Cargo’s **14-day publish age cooldown** and Renovate’s **14-day default** reduce exposure to newly published compromised releases. Renovate allows eligible `lefthook` updates after seven days, and pnpm applies a separate three-day minimum.
    - The invariant checker compares only the global Cargo and Renovate values. It does not validate package overrides or enforce a uniform 14-day age for npm dependencies. Renovate uses the applicable release age when proposing dependency updates and checks vulnerability advisories.

---

## 4. Triage Evidence and Operational Guidelines

- Keep triage evidence private when it includes credentials, matching content, or sensitive paths.
- Confirm whether a reported credential was live with the responsible owner. Revoke and rotate live credentials immediately.
- For a demonstrated false positive, use a narrow rule or allowlist and retain the evidence for why it is safe.
- The Gitleaks history triage record for this repository is [`security/gitleaks-history-triage.md`](security/gitleaks-history-triage.md). It classifies historical Gitleaks alerts with redacted evidence, records rotation determinations, and lists every allowlisted path with its rationale.
- Temporary exceptions in `osv-scanner.toml` must declare an explicit `reason` (e.g. unmaintained warning pending cooldown or verified advisory data model false positive) and an `effectiveUntil` date. Permanent or blanket suppressions are strictly prohibited.
