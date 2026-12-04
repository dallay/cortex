# ADR-0022: Context authority and trust model

- Status: Accepted
- Date: 2026-12-03
- Product: Huginn
- Decision basis: EPIC 05 (#446) S0 refinement; audit of `main` at `09f890c5`.

## Context

`StandardLoop::assemble_context()` sends one system message. It contains the host
policy text followed by the pinned workspace context: every repository instruction
file plus the skill catalog metadata. The rolling compaction summary is a second
system message. The SIWC adapter maps the internal system role to the provider
`developer` role. Repository-controlled and model-generated text therefore reaches
the most privileged channels a provider offers.

The prompts already state that instructions and summaries cannot grant permissions.
ADR-0007 makes host approval the only source of effect authorization, and ADR-0008
defines repository instructions as task context. The message structure still does
not separate host authority from delegated guidance and derived data. Replaceable
context strategies (#446 S4) need that separation before they are introduced.

Four concepts stay distinct:

- Authority: which text may set priorities for the model.
- Trust: what is known about where the text came from.
- Scope: where a contribution applies.
- Permission: which operations the host allows. Only the host grants it.

## Decision

1. **Host authority.** Privileged provider channels (system, developer or an
   equivalent) carry only host-authored policy and host-validated agent guidance.
   Mandatory security policy cannot be replaced, removed or reordered by any context
   contributor.
2. **Delegated workspace guidance.** Repository instructions (`AGENTS.md`,
   `.agents/rules`, and future global instructions) are scoped, subordinate task
   guidance. They may set conventions and workflows. They cannot grant tool
   permissions, widen filesystem, network or process scope, authorize access to
   secrets, override explicit user intent or modify host policy.
3. **Contextual data.** Generated summaries, skill metadata and content, tool
   results, retrieved knowledge and external resources are data without independent
   authority. Summaries never turn past approvals into future authorization. Tool
   results keep their protocol role and correlation identifiers.
4. **Representation.** Delegated guidance and contextual data travel outside the
   privileged channel, as host-generated, attributed context messages in the
   lower-authority channel the provider supports. Host-owned delimiters frame each
   source. Delimiter tokens inside source-controlled content are neutralized.
   Synthetic context messages exist only in the model-facing projection. They are
   never persisted as conversation turns or interpreted as approvals. If an adapter
   cannot keep this separation, it fails explicitly instead of promoting context to
   a privileged channel.
5. **Execution authority stays with the host.** No role, instruction source, model
   output or summary authorizes an effect; ADR-0007 is unchanged. Resistance to
   prompt injection at the model level is defense in depth, not the authorization
   mechanism.
6. **Extensions.** Future context strategies and sources operate under the same
   rules and host validation. This ADR does not sandbox native in-process plugins
   or external provider codecs; their existing trust contracts apply.
7. **Persistence and replay.** Framing applies to the projection only. Original
   session records stay independent of the provider-specific representation.
   Composition, resume, retry and compaction create or replay no authorization
   events.

## Alternatives considered

- Keep repository instructions in the system prompt: privileged policy and
  repository-controlled text stay indistinguishable.
- Treat repository instructions as developer instructions: repository content gains
  excessive model-facing authority.
- Drop repository instructions: removes guidance that coding work depends on.
- Model provider-specific authority hierarchies in the core: couples context policy
  to transports.

## Consequences

- Repository guidance stays available without becoming a source of authority.
- Adapters must preserve the classification; tests assert it on captured requests.
- Synthetic context must be distinguishable from real turns in the projection and
  absent from the persisted record.
- Instruction pinning (`Event::ContextPinned`), skill discovery and compaction tests
  need a compatibility review.
- Moving guidance out of the system channel may change how closely models follow
  it. This is measured, not assumed.
- Model compliance remains probabilistic. Host enforcement remains the guarantee.

## Follow-up and evidence

Refines ADR-0007 and ADR-0008 without changing their decisions. #807 (#446 S0-B)
implements and validates the decision through captured provider requests,
adversarial fixtures, denied-effect tests and the agent-loop conformance suite
(`context_authority_boundary`).

Not decided here, and left to later #446 slices: the exact message role per
provider, instruction precedence and nested or global discovery (S5), provenance
contracts (S1), and the strategy extension API (S4).

The S1 projection and checkpoint persistence model is resolved by
[ADR-0023](0023-context-projection-and-checkpoint-model.md); ADR-0022 continues to
govern authority, trust and model-facing framing.
