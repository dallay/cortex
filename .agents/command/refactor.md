---
description: Find and fix high-impact code smells in a bounded scope while preserving behavior.
---

Run inline without delegation.

<request>
$ARGUMENTS
</request>
Treat input as a scope description, never as shell code. Resolve a feature, spec, symbol, path or
diff against the current checkout. Without input use staged, unstaged and relevant untracked
changes. If empty or ambiguous, ask for a target. For a branch review use the merge base with the
specified or verified target branch. State the scope, baseline and exclusions. Separate new issues
from inherited debt.

Read applicable repository instructions, local conventions and test commands. Follow relevant
callers, implementations and tests beyond the diff for context. Respect module-specific rules. Cite
real paths and lines or symbols. Never invent evidence, test results or requirements. Do not commit,
push or publish.

Accept an optional --plan flag for inspection only. Otherwise apply changes within the resolved
implementation and its tests. For a whole repository, inventory candidates by module and address one
cohesive hotspot per run. Report remaining candidates. If given only a proposal, return a plan.

1. Inspect working tree changes and applicable ADRs. Preserve existing work. Identify observable
   contracts including errors, ordering, duplicate handling, serialization, side effects,
   transactions and timing where relevant. Identify affected consumers.
2. Look for duplicated rules, misleading abstractions, long conditional flows, feature envy,
   primitive obsession, hidden coupling, needless repeated work and dead code. Check dynamic
   references before removing anything. Rank by demonstrated cost, change frequency when available,
   regression risk and testability. Choose the smallest useful transformation. If nothing warrants a
   change, stop with evidence. In plan mode stop here with proposed edits and tests.
3. Establish a baseline with focused tests. Add characterization tests for missing behavior,
   including a boundary or failure case, and run them against the original implementation first. If
   behavior is unclear, relevant baseline tests fail or verification is unavailable, leave
   production code untouched and explain the blocker. Report suspected bugs separately.
4. Apply one mechanical change at a time. Prefer clearer names, guard clauses, named domain
   operations or deletion of proven redundancy. Introduce a pattern only for demonstrated variation.
   Preserve public APIs, schemas and behavior. Avoid unrelated formatting, new dependencies and
   feature changes.
5. Re-run focused tests after each step. On regression isolate and undo only your own failing edit,
   preserving user changes. Never weaken assertions. Run applicable formatting checks, lint, type
   checks, architecture checks and affected suites. Inspect the final diff for unrelated edits.
   Support performance claims with comparable measurements.

Return smells fixed with before/after evidence, files changed, contracts preserved, actual baseline
and final results, skipped checks, residual risks and deferred items. Mark incomplete verification
explicitly.
