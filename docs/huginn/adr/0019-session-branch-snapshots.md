# ADR-0019: Fork complete session heads as independent snapshots

- Status: Accepted
- Date: 2026-11-29
- Product: Huginn
- Decision basis: User-authorized Huginn/Pi parity work; the source session and effect history must remain intact.

## Context

Huginn persists each conversation as a versioned JSON snapshot and protects active
sessions with a cross-process lease. The CLI can list and resume sessions, but it
cannot create an alternative continuation without changing the source. Session
histories can contain tool effects, interrupted turns, and a summary boundary, so
branching must not replay effects or silently cut an invalid transcript.

## Decision

`huginn branch <id>` creates a new session from the source's latest complete head.
`huginn branch <id> --turn N` selects the N-th completed turn using a one-based
ordinal. The host acquires the source lease before loading, validates a
non-interrupted complete turn and paired tool calls/results, then inserts a new
snapshot with a new ID, `parent_id`, and `forked_at_turn`. Historical selection
truncates messages and events at the same completed turn, clears a summary that
covers excluded messages, and rejects ambiguous event boundaries. The source remains
unchanged. Branch creation does not start a model or MCP server and does not execute
tools. Insert-only creation fails on an existing ID; it never falls back to the
session upsert operation.

Session database format version 2 accepts version 1 snapshots with default lineage
metadata and advances the version marker transactionally. Unknown future versions
remain an error. Binaries that only support version 1 reject a migrated database;
downgrade after migration is not supported. Historical selection requires complete
message boundaries to align with `TurnFinished` events; a recovered unmatched
`TurnStarted` is retained only when it precedes a later, valid completed turn.

## Alternatives considered

- Rewind or truncate the source in place: rejected because it destroys history and can obscure prior effects.
- Store shared transcript prefixes: rejected for this slice because it changes persistence, lineage resolution, and deletion semantics.
- Branch at an arbitrary message boundary: rejected because it can divide tool-call/result pairs or retain a later summary/event than the selected context.

## Consequences

- Each branch is an independent persisted snapshot; storage grows with copied history.
- The source lease prevents branching from a stale active snapshot, and insert-only persistence prevents ID collisions from replacing data.
- Version 1 databases migrate without rewriting session records, but older binaries cannot open the version 2 database afterward.
- A branch preserves events through the selected turn for audit; those records continue to identify original turns and do not imply that effects will be replayed.

## Follow-up and evidence

See the Huginn/Pi parity plan at `.agents/rpi/plan/tasks/huginn-pi-parity.md` and the
[SessionStore contract](../architecture.md#sessionstore). RPI-010 tracks regression
coverage for historical cuts and their event/context boundaries.