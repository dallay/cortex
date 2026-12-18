# Rook Feature Parity Specification

## Purpose

Define the observable acceptance contract for completing the Laravel Rust Rook migration. The existing `apps/rook-old` behavior is the migration baseline. Existing capability specifications remain authoritative for feature details; this specification adds the requirement that the new Rook preserve those capabilities as one integrated product.

## Requirements

### Requirement: Legacy API Contract Parity

The new Rook MUST preserve every supported external API contract provided by `apps/rook-old`. Compatibility includes the method and path, authentication tier, status code, response fields, content type, error behavior, headers, streaming format, and observable side effects. An endpoint that is absent or inaccessible in the new Rook is a parity failure.

#### Scenario: Equivalent successful API request

- GIVEN a supported endpoint and request that succeed in `apps/rook-old` under a fixed configuration and authorization state
- WHEN the equivalent request is sent to the new Rook with the same provider responses
- THEN the new Rook returns a semantically equivalent status, response contract, headers, and observable effect
- AND no supported field or behavior is removed without explicit approval

#### Scenario: Protected request is denied before provider access

- GIVEN a request to a protected endpoint with a missing, invalid, expired, or insufficient credential
- WHEN the request reaches the new Rook
- THEN it is rejected with the same authorization outcome as `apps/rook-old`
- AND no upstream provider request or protected state change occurs

#### Scenario: Existing streaming protocol remains compatible

- GIVEN a supported streaming request to an OpenAI-compatible or Anthropic endpoint
- WHEN the new Rook receives provider stream events, an upstream error, or a client disconnect
- THEN it emits the same protocol-compatible event sequence and termination behavior as `apps/rook-old`
- AND it records the same available usage and error information

### Requirement: Provider Variant Parity

The new Rook MUST retain every provider kind and authentication variant available in `apps/rook-old`. This includes OpenAI API-key access, OpenAI Codex account OAuth, Ollama local access, Ollama Cloud API-key access, and all other providers supported by the legacy runtime. Provider CRUD, Codex account OAuth, and runtime routing MUST retain their distinct responsibilities.

#### Scenario: OpenAI API key and Codex OAuth routes remain usable

- GIVEN an OpenAI provider configured with an API key and an authorized OpenAI Codex account
- WHEN a request is routed through each configured variant
- THEN each variant produces the same supported result or provider error as `apps/rook-old`
- AND credentials and OAuth tokens are never returned or written to logs

#### Scenario: Ollama local and Cloud retain distinct credential behavior

- GIVEN an Ollama local endpoint and an Ollama Cloud connection
- WHEN each connection is configured and used for a request
- THEN local access works without a credential by default, and an optional API-key header is ignored by local Ollama as in the legacy implementation
- AND Cloud access sends its configured API key as a Bearer credential and follows the legacy Cloud behavior

#### Scenario: Other legacy providers remain available

- GIVEN a provider kind supported by `apps/rook-old` other than the variants listed above
- WHEN it is configured and selected for a supported request
- THEN the new Rook retains its legacy routing, error, and availability behavior

### Requirement: Routing and Management Feature Parity

The new Rook MUST preserve the observable behavior of all currently supported routing and management capabilities, including API-key restrictions, provider connections, combos and aliases, default routing, model discovery, failover, health and circuit visibility, cache, rate limits, usage history, cost estimates, and captured provider signals.

#### Scenario: Restricted API key cannot exceed its allowlist

- GIVEN an active API key with model or provider restrictions
- WHEN it submits a request outside those restrictions
- THEN the request is rejected as in `apps/rook-old`
- AND the disallowed provider is not called

#### Scenario: Combo fallback retains its legacy result

- GIVEN a configured combo with at least two eligible providers and a retryable failure from the first provider
- WHEN the request executes through the new Rook
- THEN the next eligible step is attempted using the existing combo contract
- AND audit and usage attribution match the legacy contract

#### Scenario: Management operations retain their contracts

- GIVEN an authenticated operator performs a supported provider, API-key, combo, alias, model, or settings operation
- WHEN the operation succeeds or fails validation
- THEN the response and resulting state match the legacy contract
- AND secret material is not exposed in list, update, error, or telemetry responses

### Requirement: Dashboard Workflow Parity

The integrated dashboard MUST retain every existing user workflow and route from `apps/rook-old`, including provider management, API keys, combos and aliases, model views, usage and cost views, cache, rate limits, and settings. The dashboard MUST provide understandable loading, empty, success, error, and recovery states for each workflow.

#### Scenario: Existing dashboard workflow remains available

- GIVEN an operator opens a workflow that exists in the legacy dashboard
- WHEN the operator performs the same supported actions in the new dashboard
- THEN the workflow remains available and produces the same persisted result
- AND keyboard access, focus handling, and relevant accessibility behavior remain usable

#### Scenario: Dashboard recovers from an API failure

- GIVEN a dashboard operation fails because the server returns an error
- WHEN the new dashboard receives the error
- THEN it shows a safe, actionable error state
- AND it does not display credentials or lose unrelated unsaved state

### Requirement: Migration Completion Requires Evidence

The migration MUST NOT be declared complete while any legacy capability is missing, partial, untested, or blocked. The parity inventory MUST identify the legacy source behavior, the new implementation, and passing evidence for every supported capability. Project release gates, including G2 and protocol conformance, MUST be reported from actual test or review evidence.

#### Scenario: A capability has no passing parity evidence

- GIVEN a capability is marked missing, partial, blocked, or not tested in the parity inventory
- WHEN migration status is reviewed
- THEN the migration MUST remain incomplete
- AND the capability MUST have a follow-up or an explicitly approved scope change

## Existing Contracts to Preserve

The following specifications define detailed behavior and MUST be reconciled with `apps/rook-old` code and tests if they conflict:

- `.agents/sdd/specs/api-key-domain/spec.md`
- `.agents/sdd/specs/api-key-transport/spec.md`
- `.agents/sdd/specs/api-key-dashboard/spec.md`
- `.agents/sdd/specs/provider-connections/spec.md`
- `.agents/sdd/specs/provider-connections-transport/spec.md`
- `.agents/sdd/specs/dynamic-provider-registry/spec.md`
- `.agents/sdd/specs/combo-domain/spec.md`
- `.agents/sdd/specs/combo-execution/spec.md`
- `.agents/sdd/specs/combo-transport/spec.md`
- `.agents/sdd/specs/anthropic-sse/spec.md`
- `.agents/sdd/specs/format-translation-layer/spec.md`
- `.agents/sdd/specs/rate-limiting/spec.md`
- `.agents/sdd/specs/cache/spec.md`
- `.agents/sdd/specs/usage-history/spec.md`
- `.agents/sdd/specs/provider-usage-quota/spec.md`
- `.agents/sdd/specs/provider-quota-capture/spec.md`
- `.agents/sdd/specs/health-circuit-visibility/spec.md`
- `.agents/sdd/specs/providers-ui/spec.md`