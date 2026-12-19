---
description: Check feature architecture against applicable ADRs and repository conventions.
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

1. Start with `docs/adr/README.md` and the applicable product's ADRs (for example,
   `docs/rook/adr/` or `docs/huginn/adr/`). Locate module docs, executable boundary rules
   and a comparable feature. Resolve status, scope, exceptions and supersession. Distinguish binding
   decisions from observed practice. If missing or contradictory, identify the gap and qualify the
   verdict. Never assume a particular architecture.
2. Before implementation, map each relevant decision to an observable constraint and the planned
   modules, dependencies and tests. Identify decisions requiring clarification.
3. During implementation, trace each changed flow from entry point to state changes and outbound
   effects. Check dependency direction, cycles, ownership of invariants, contract conversions,
   transaction and event boundaries, and isolation where applicable. In a hexagonal project check
   both imports and runtime wiring of ports and adapters. Show the offending chain.
4. At verification, run existing architectural checks and focused tests where possible. For
   uncovered rules propose a minimal automated assertion with a violating example. Compare prior
   findings if available and report regressions or resolved items.

Return the current phase and verdict (aligned within scope, deviation, or inconclusive). Provide a
compact matrix of rule source, expected behavior, observed evidence and status. For each deviation
give impact, smallest compliant fix and verification. List checks run and gaps. Reserve blockers for
proven mandatory violations. Re-evaluate the current snapshot on each invocation.
