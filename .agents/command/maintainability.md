---
description: Review sustainable code, behavioral tests and design trade-offs for a feature.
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
Review only. Leave source and tracked files untouched. Run relevant non-mutating checks when
available. For a proposed feature, review the plan and define acceptance checks. Mark implementation
evidence as pending.

Evaluate these five questions separately, using concrete change scenarios.

1. Is behavior covered? Map each changed rule to a test. Include relevant boundaries, failure paths
   and side effects. Identify a realistic regression that would escape. Run focused tests and use
   existing coverage or mutation evidence if available.
2. Will tests survive a valid refactor? Inspect observable assertions, determinism, time and I/O
   control, fixture cost, isolation and coupling to private calls. Identify tests that pass despite
   broken behavior.
3. Do abstractions earn their cost? Check cohesion and reasons to change, real extension points,
   substitutability of implementations, unused interface obligations and dependency direction
   (SOLID). Distinguish duplicated knowledge from coincidental similarity (DRY). Compare any pattern
   to the simplest direct design using a real variation or change request. Recommend removing
   speculative layers where warranted.
4. Is intent explicit? Follow the happy path and one failure. Check domain names, hidden mutation,
   nullable or invalid states, nesting, error semantics and duplicated policy. Show where a
   maintainer could misunderstand a rule.
5. Does the data structure fit? Determine actual lookup, insertion, deletion and iteration
   frequency, input bounds, ordering, duplicates, equality and concurrency. Compare time and space
   costs including construction, allocations and I/O. Preserve semantics. If workload is unknown,
   give a measurement plan before claiming a speedup.

Return one evidence-backed status per question (covered, concern, unknown or inapplicable). Rank
actionable findings by consequence and likelihood. For each provide location, concrete failure or
maintenance cost, simplest improvement, trade-off and a test. Separate release risks from optional
cleanup. Report checks and omissions. Do not manufacture findings to fill categories.
