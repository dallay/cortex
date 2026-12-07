# CI security coverage

The CI jobs below protect different inputs. Check the active GitHub ruleset
when evaluating a change to an individual check or to `CI / Required`.

| Control                     | What it checks                                                      | Enforcement                                                                                     |
|-----------------------------|---------------------------------------------------------------------|-------------------------------------------------------------------------------------------------|
| Gitleaks in CI              | Secrets introduced in Git commits                                   | Fails the CI gate on a finding                                                                  |
| Gitleaks in Security Deep   | Secrets across repository history                                   | Scheduled and manual reporting                                                                  |
| Semgrep                     | Rust, Dockerfiles, and GitHub Actions                               | Fails the CI gate on ERROR findings within its configured scope                                 |
| Trivy                       | Filesystem and dependency findings                                  | Fails the CI gate on high and critical findings within its configured scope                     |
| Cargo Audit                 | Rust advisories against `Cargo.lock`                                | Fails the CI gate on audit failure                                                              |
| OSV-Scanner                 | Vulnerabilities across supported lockfiles                          | Compares changes in PR and merge-group scans. Scans the tree on its configured full-scan events |
| CodeQL Security and Quality | Code scanning and quality rules for the languages enabled in GitHub | Reports separately from the CI aggregate                                                        |
| GitGuardian                 | Secret findings using the GitGuardian policy                        | Publishes its own result                                                                        |
| Dependabot                  | Dependency alerts and update proposals                              | Supports remediation through dependency PRs                                                     |

Keep triage evidence private when it includes credentials, matching content, or
sensitive paths. Confirm whether a reported value was live with the responsible
owner. Revoke and rotate live credentials. For a demonstrated false positive,
use a narrow rule and retain the evidence for why it is safe.

The Gitleaks history triage record for this repository is
[`security/gitleaks-history-triage.md`](security/gitleaks-history-triage.md). It
classifies the historical Gitleaks alerts with redacted evidence, records the
rotation determination, and lists every allowlisted path with its reason.
