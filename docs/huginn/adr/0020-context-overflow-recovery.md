# ADR-0020: One-shot recovery for structured context overflow

- Status: Accepted
- Date: 2026-11-29
- Product: Huginn
- Decision basis: User-authorized Huginn/Pi parity work; retry inference without replaying host effects.

## Context

Huginn estimates context size from serialized bytes and reserves output tokens.
Some providers still reject a request because their token accounting or actual
context window differs from that estimate. The adapter previously discarded
non-success response bodies and reduced stream errors to generic model errors, so
the loop could not distinguish a context overflow from other request failures.

## Decision

The adapter recognizes only the structured nested `error.code` or `error.type`
value `context_length_exceeded` and returns `AgentError::ContextOverflow`. It reads
at most 16 KiB from a non-2xx body to make this decision. It does not include raw
provider body text in errors, events, or logs. Other codes and message-only errors
keep the existing error classification and retry policy. An OpenAI-compatible
provider that omits the structured code receives no automatic recovery.

When that error occurs during an inference step, `StandardLoop` validates
tool-call/result pairing and summarizes a safe complete-message prefix before the
active turn. The active prompt and messages/effects from that turn remain
unsummarized. The loop rebuilds context and retries the same inference step once.
The error does not enter the generic transient-inference retry path. A second
overflow, no safe prior history, compaction failure, or cancellation ends the
operation; tools, approvals, and effects are never replayed. The original message
history remains in the session.

## Alternatives considered

- Match provider error-message text: rejected because message text is untrusted, varies by provider, and can disclose sensitive payloads.
- Treat every HTTP 400/413 or model error as overflow: rejected because it can compact/retry invalid requests, authentication failures, and unrelated provider errors.
- Restart the complete turn after compaction: rejected because it can repeat approved effects and tools.
- Retry overflow through the existing transient retry budget: rejected because an unchanged request cannot fit and would spend calls without reducing context.

## Consequences

- Providers that return the recognized structured code can recover once; providers that truncate silently or omit the code remain on the existing failure path.
- The 16 KiB body limit bounds classification memory. Oversized or malformed bodies are not parsed as overflow.
- A summary request has no tools and operates only on prior history; the active turn is preserved for the retry.
- Persistent overflow remains visible to the caller, with the original session messages available for recovery.

## Follow-up and evidence

See the Huginn/Pi parity plan at `.agents/rpi/plan/tasks/huginn-pi-parity.md` and the
[AgentLoop contract](../architecture.md#context-overflow-recovery). RPI-012 records
the adapter, one-shot loop, cancellation, and no-replay tests.