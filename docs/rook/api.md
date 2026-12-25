# API Reference

Rook serves its OpenAI-compatible API on the configured host and port (default: `127.0.0.1:3773`). Management APIs use the authenticated admin session unless stated otherwise. Mutating management requests require the CSRF token in the `X-CSRF-Token` header and the matching cookie.

## Endpoint index

| Method                         | Path                                                                                                              | Authentication                                           | Availability                                                |
|--------------------------------|-------------------------------------------------------------------------------------------------------------------|----------------------------------------------------------|-------------------------------------------------------------|
| `POST`                         | `/v1/chat/completions`                                                                                            | Client API key required; missing key returns `401 MISSING_API_KEY` | Always                                              |
| `POST`                         | `/v1/responses`                                                                                                   | Client API key required; missing key returns `401 MISSING_API_KEY` | Stateless text/function subset                   |
| `GET`                          | `/v1/models`                                                                                                      | Client API key required; missing key returns `401 MISSING_API_KEY` | Always                                              |
| `POST`                         | `/v1/messages`                                                                                                    | Client API key required; missing key returns `401 MISSING_API_KEY` | Anthropic Messages JSON/SSE                       |
| `GET`                          | `/health`                                                                                                         | Public                                                   | Always                                                      |
| `GET`                          | `/login`                                                                                                          | Public                                                   | Always                                                      |
| `POST`                         | `/login`                                                                                                          | Public + CSRF                                            | Always                                                      |
| `POST`                         | `/logout`                                                                                                         | Admin session + CSRF                                     | Always                                                      |
| `GET`                          | `/api/me`                                                                                                         | Admin session                                            | Always                                                      |
| `GET`                          | `/api/models`                                                                                                     | Admin session                                            | Always                                                      |
| `GET`                          | `/api/provider-descriptors`                                                                                       | Admin session                                            | Connection management enabled                               |
| `GET`, `POST`                  | `/api/providers`                                                                                                  | Admin session                                            | Connection management enabled                               |
| `GET`, `PUT`, `DELETE`         | `/api/providers/{id}`                                                                                             | Admin session                                            | Connection management enabled                               |
| `POST`                         | `/api/providers/{id}/test`, `/api/providers/test-credentials`                                                     | Admin session + CSRF                                     | Connection management enabled                               |
| `PUT`                          | `/api/providers/kind/{provider_kind}/active`                                                                      | Admin session + CSRF                                     | Connection management enabled                               |
| `GET`                          | `/api/providers/quota`                                                                                             | Admin session                                            | Usage recorder and provider management required             |
| `GET`, `POST`                  | `/api/models/aliases`                                                                                             | Admin session                                            | Always                                                      |
| `DELETE`                       | `/api/models/aliases/{alias}`                                                                                     | Admin session                                            | Always                                                      |
| `GET`, `POST`                  | `/api/api-keys`                                                                                                   | Admin session                                            | API-key management enabled                                  |
| `GET`, `PUT`, `DELETE`         | `/api/api-keys/{id}`                                                                                              | Admin session                                            | API-key management enabled                                  |
| `POST`                         | `/api/api-keys/{id}/rotate`                                                                                       | Admin session                                            | API-key management enabled                                  |
| `GET`, `POST`                  | `/api/combos`                                                                                                     | Admin session                                            | Combo repository enabled                                    |
| `GET`, `PUT`, `DELETE`         | `/api/combos/{id}`                                                                                                | Admin session                                            | Combo repository enabled                                    |
| `GET`, `POST`                  | `/api/combos/{id}/aliases`                                                                                        | Admin session                                            | Combo and combo-alias repositories enabled                  |
| `DELETE`                       | `/api/combos/{id}/aliases/{alias}`                                                                                | Admin session                                            | Combo and combo-alias repositories enabled                  |
| `GET`, `DELETE`                | `/api/cache/stats`, `/api/cache`, `/api/cache/signatures`, `/api/cache/signature/{sig}`, `/api/cache/{signature}` | Admin session                                            | Always mounted; cache operations depend on configured cache |
| `GET`                          | `/api/usage`, `/api/usage/summary`, `/api/usage/cost`                                                             | Admin session                                            | Always mounted; recorder may be unavailable                 |
| `GET`, `POST`, `PUT`, `DELETE` | `/api/rate-limits...`                                                                                             | Admin session                                            | Rate-limit store enabled                                    |
| `GET`                          | `/api/telemetry/summary`, `/api/telemetry/{provider}`, `/api/telemetry/{provider}/latency`                        | Admin session                                            | Always; telemetry may be disabled                           |
| `GET`, `POST`                  | `/api/resilience`, `/api/resilience/{provider}/reset`                                                             | Admin session                                            | Always                                                      |
| `POST`                         | `/api/oauth/{provider}/authorize`, `/api/oauth/{provider}/refresh`                                                | Admin session + CSRF for POST                            | Connection management enabled                               |
| `GET`                          | `/api/oauth/{provider}/status`, `/api/oauth/callback`                                                             | Admin for status; callback public with state validation    | Connection management enabled                               |
| `DELETE`                       | `/api/oauth/{provider}`                                                                                           | Admin session + CSRF                                     | Connection management enabled                               |
| `GET`                          | `/api/codex/accounts`                                                                                             | Admin session                                            | Always mounted; enabled on supported local hosts with encryption |
| `POST`, `DELETE`               | `/api/codex/login`, `/api/codex/login/{id}`                                                                       | Admin session + CSRF                                     | Always mounted; enabled on supported local hosts with encryption |
| `POST`                         | `/api/codex/accounts/{id}/reauth`                                                                                  | Admin session + CSRF                                     | Always mounted; enabled on supported local hosts with encryption |
| `DELETE`                       | `/api/codex/accounts/{id}`                                                                                        | Admin session + CSRF                                     | Always mounted; enabled on supported local hosts with encryption |
| `GET` | `/api/siwc/accounts` | Admin session | Always mounted; returns `not_configured` when disabled or unavailable |
| `POST` | `/api/siwc/accounts/{id}/disable`, `/api/siwc/accounts/{id}/enable`, `/api/siwc/accounts/{id}/models/discover` | Admin session + CSRF | Requires configured SIWC runtime |
| `DELETE` | `/api/siwc/accounts/{id}` | Admin session + CSRF | Requires configured SIWC runtime |

Sign in with ChatGPT account management sends only redacted metadata and `Cache-Control: no-store`; credentials are never returned by management APIs. Registration and transfer occur through the local CLI and offline runtime import, not through an HTTP management upload. A client API key must be exclusively pinned to one `chatgpt-siwc:<registration-id>` provider. SIWC exposes only account-discovered models and stateless text `/v1/responses`; tools, images, unsupported parameters and all other inference routes are rejected without fallback. See [ADR-0002](adr/0002-siwc-private-self-hosted-runtime.md).

The `/api/models/aliases` prefix stores ordinary aliases from an alias to a canonical model. The `rook/` prefix is reserved for virtual combo aliases and cannot be created as a model alias. Alias names are globally unique. `providerId` is retained as management metadata and does not limit request-time resolution; the gateway resolves the alias before selecting a provider. This preserves the current R01 baseline behavior.

## Usage, quota, and telemetry

`GET /api/usage`, `/api/usage/summary`, `/api/usage/cost`, and `GET /api/providers/quota` require an admin session. Usage endpoints accept provider, model, API-key, connection, status, RFC 3339 date-range, and pagination filters where applicable. A date range with `start` later than `end` returns HTTP `400` with code `INVALID_DATE_RANGE`. The quota report combines routed usage history, local quota thresholds, and any recorded upstream quota observations; it does not claim visibility into provider-account quota that Rook cannot observe.

Telemetry summary and provider detail routes require an admin session, matching the route authorization in the existing Axum runtime. When telemetry is disabled, they return HTTP `501`; a provider with no observations returns HTTP `404`.

## Administrative rate limits

`/api/rate-limits` requires an admin session; create, update, and delete also require CSRF. The available scopes are `api-key`, `ip-address`, and `global`. Rate-limit rules and their counters are process-local and reset when Rook restarts. Rules are applied after client authentication to `/v1/models` and `/v1/chat/completions`; rejected requests return HTTP `429`, a `Retry-After` header, and the `X-Admin-RateLimit-*` headers.

Audit records remain internal persistence. Rook does not expose an audit HTTP endpoint or dashboard view.

## Provider connection management

These endpoints require an admin session and are mounted when connection management is enabled. State-changing requests also require CSRF. `POST /api/providers` accepts camelCase fields including `providerKind`, `providerRuntimeId`, `authType`, `credentials`, and `config`. The API accepts `apikey`, `api_key`, `api-key`, or `oauth` for `authType` (case-insensitive); responses use `apiKey` or `oauth`. The credential object must match the selected type.

Azure OpenAI accepts both API Key and OAuth credentials. For API Key, send `providerKind: "azure-openai"`, `authType: "apikey"`, and `credentials: { "apiKey": "<azure-api-key>" }`. The `config.baseUrl` must be an HTTPS Azure resource endpoint without a path, query, or fragment, and `config.defaultModel` must contain the deployment name. API Key requests use the Azure `api-key` header; OAuth requests use a bearer token. Responses never return credential material.

```json
{
  "providerKind": "azure-openai",
  "providerRuntimeId": "azure-primary",
  "authType": "apikey",
  "name": "Azure primary",
  "priority": 1,
  "isActive": true,
  "credentials": { "apiKey": "<azure-api-key>" },
  "config": {
    "maxConcurrent": 5,
    "quotaWindowThresholds": { "warning": 0.7, "error": 0.9 },
    "defaultModel": "deployment-name",
    "baseUrl": "https://resource.openai.azure.com"
  }
}
```

## API key management

The `/api/api-keys` endpoints require an admin session. State-changing requests
also require the CSRF token described above. Create and update payloads may set
`spendingBudget` to `null` or to an object with `amountMicrosUsd`,
`requestLimitMicrosUsd`, and `window` (`daily` or `monthly`). Monetary values are
positive integer micro-USD. The per-request limit must not exceed the total
budget. Omit `spendingBudget` during an update to preserve the existing policy;
set it to `null` to remove the policy. A changed budget applies to new
reservations. Pending reservations keep their original bounds and existing
settlement rules; unresolved reservations remain charged. All non-released
reservations and settled charges in the same window still
count against the new budget. Lowering the budget below existing commitments
blocks new reservations until sufficient capacity is available.

Budgeted gateway requests require a verifiable, enforceable strict cost
bound. The bound is derived from the model-catalog pricing for priced models (conservative prompt estimate plus the output cap) or from an adapter that
proves its own bound. Rook rejects requests before provider I/O with HTTP
`400` and error code `COST_UNAVAILABLE` when the requested model has no
declared pricing, so budgeted requests on unpriced models remain
fail-closed. When a budgeted request encounters a retryable upstream error, Rook
may fail over to another provider without a new reservation only when that
provider's strict cost bound is less than or equal to the initial reservation.
Rook stops before calling a provider whose bound exceeds the retained reservation.
The budget is enforced against the reservation bound, not against the aggregate
cost of all attempts, so aggregate spend may exceed the initial reservation. Unknown costs for failed upstream attempts remain
unresolved in the ledger and are never settled as zero. Existing attempt limits
and local pre-I/O backpressure behavior are preserved. Streaming reservations are
marked unresolved before the stream is exposed and remain charged after EOF,
upstream failure, or client cancellation. Combos with a budget are rejected
because Rook cannot prove a strict bound for the complete combo request.
Budget exhaustion returns HTTP `429` with code `spending_budget_exceeded`. When candidates change repeatedly during routing policy selection, Rook returns HTTP `503` with error code `routing_snapshot_churn` (or `all_providers_exhausted`).

## `POST /v1/responses`

The [Responses compatibility guide](responses.md) defines the stateless subset,
supported SSE events, errors, and validation against a pinned SDK version.

## `POST /v1/messages`

Accepts Anthropic Messages JSON with text and tool-use content. A client API key is required. Non-streaming requests return an Anthropic-shaped message; `stream: true` returns incremental content-block events as SSE. Successful requests use the same routing, usage accounting, audit, budget, and rate-limit policies as other client API requests.

## `GET /v1/models`

The client model catalog preserves the existing response fields and adds `rook` metadata with declared capabilities and provenance. The [model catalog contract](model-catalog.md) documents the schema and evidence rules. Rook capabilities describe the catalog's capability claims for each model, while provenance identifies the source and scope of each claim.

## `GET /health`

Returns the current health snapshot without session authentication. The response contains `status`, `app_name`, `version`, `providers`, and `cache_stats`. Each provider includes `id`, `healthy`, `latency_ms`, and `last_error`; `circuit_state`, `failure_count`, and `cooldown_until` appear when circuit data exists. `latency_p95_ms` and `latency_avg_ms` appear when telemetry has observations. Cache stats include hits, misses, evictions, entries, capacity, and token-cache metrics.

```json
{
  "status": "healthy",
  "providers": [
    { "id": "openai", "healthy": true, "latency_ms": 82, "last_error": null }
  ]
}
```

`status` is `healthy`, `degraded`, or `no_providers_configured`. Provider fields always include `id`, `healthy`, `latency_ms` (nullable), and `last_error` (nullable). When circuit data exists, provider objects also include `circuit_state`, `failure_count`, and `cooldown_until`; latency percentile fields are included when telemetry has observations. The response also includes `cache_stats`.

## `GET /api/models`

Requires admin session authentication. Lists models grouped by active provider connection. Inactive connections and provider kinds without catalog entries are omitted. The response uses camelCase fields.

```json
{
  "models": [
    { "providerId": "openai", "providerName": "Primary OpenAI", "providerKind": "openai", "models": ["gpt-4o"] }
  ]
}
```

## Model aliases

All alias endpoints require an admin session. The router is mounted at `/api/models/aliases`.

### `GET /api/models/aliases`

Returns an array of alias records:

```json
[{ "alias": "fast", "canonical": "gpt-4o", "providerId": null, "createdAt": "2026-01-01T00:00:00+00:00" }]
```

### `POST /api/models/aliases`

Requires CSRF. Request fields: `alias` (string), `canonical` (string), optional `providerId` (string or null). Success is `201 Created` with an empty body. Errors include `400 INVALID_ALIAS`, `400 INVALID_CANONICAL`, `400 ALIAS_CYCLE`, `400 ALIAS_ALREADY_EXISTS`, and `500 REPOSITORY_ERROR`. The reserved `rook/` namespace is rejected.

```json
{ "alias": "fast", "canonical": "gpt-4o", "providerId": "openai" }
```

### `DELETE /api/models/aliases/{alias}`

Requires CSRF. Returns `204 No Content`; a missing alias returns `404 ALIAS_NOT_FOUND`. Repository failures return `500 REPOSITORY_ERROR`.

## Combos and virtual combo aliases

With `stream: true`, combo routes forward native upstream deltas progressively.
The gateway can fall back only before selecting the first successful domain
chunk. After selection, failures terminate the stream with the existing
OpenAI-shaped or Anthropic-shaped SSE error payload; no other provider is spliced
into the response. The existing SSE end marker remains unchanged.

OpenAI chunks retain the requested alias in `model`, ordered tool arguments, and
reasoning deltas. Tool-argument continuations do not receive a new tool ID. Usage
may follow the finish chunk. Anthropic output closes tracked tool blocks and
includes trailing usage in its terminal `message_delta`. Only terminal metadata,
not response content, waits for upstream EOF. Native streaming support is required
for a combo step to serve a streaming request.

These routes require an admin session and are mounted only when the combo repository exists. Alias-management routes also require the combo-alias repository.

### Combo CRUD

- `GET /api/combos` returns `{ "combos": [ComboResponse] }`.
- `POST /api/combos` accepts `name`, `strategy`, and `steps`; returns `201 Created` and a `ComboResponse`.
- `GET /api/combos/{id}` returns a `ComboResponse` or `404`.
- `PUT /api/combos/{id}` accepts the same shape as create and returns the updated `ComboResponse`.
- `DELETE /api/combos/{id}` returns `204 No Content`.

A request has this shape (unknown fields are rejected):

```json
{
  "name": "Primary then backup",
  "strategy": "priority",
  "steps": [
    { "providerId": "openai", "model": "gpt-4o", "connectionId": null, "priority": 1 },
    { "providerId": "anthropic", "model": "claude-sonnet", "connectionId": null, "priority": 2 }
  ]
}
```

`ComboResponse` has `id`, `name`, `strategy`, `steps`, `createdAt`, and `updatedAt`; each step has `providerId`, `model`, `connectionId`, and `priority`. The only supported strategy is `priority`. Names must contain 1–100 characters. A combo must contain 1–10 steps, each with a unique integer priority from 1 to 255. Validation failures return `400 VALIDATION_ERROR`; missing records return `404`; repository conflicts/errors use the handler's mapped HTTP error.

### Combo aliases

- `GET /api/combos/{id}/aliases` returns an array of `{ "alias": "rook/coding", "comboId": "…" }`.
- `POST /api/combos/{id}/aliases` accepts `{ "alias": "rook/coding" }` and returns `201 Created` with that response.
- `DELETE /api/combos/{id}/aliases/{alias}` deletes one alias and returns `204 No Content`.

Aliases must use the `rook/` namespace. Invalid aliases return `400 INVALID_ALIAS`; an unknown combo returns `404`; duplicate or repository failures return the mapped conflict/internal error. These aliases target fallback combos, not canonical models.

## Cache administration

Requires an admin session. State-changing `DELETE` requests also require CSRF. All cache responses are JSON unless the status is `204`.

| Method and path                  | Success                                                           | Errors                                                                      |
|----------------------------------|-------------------------------------------------------------------|-----------------------------------------------------------------------------|
| `GET /api/cache/stats`           | `CacheStats` JSON, including signature and token-cache statistics | `500` on cache error                                                        |
| `GET /api/cache/signatures`      | Array of signature metadata entries                               | `500` on cache error                                                        |
| `GET /api/cache/signature/{sig}` | Cached `CompletionResponse`                                       | `400` invalid signature; `404` missing/expired signature; `500` cache error |
| `DELETE /api/cache`              | `204 No Content`                                                  | `500` on cache error                                                        |
| `DELETE /api/cache/{signature}`  | `204 No Content` (idempotent)                                     | `400` unless signature is 64 hexadecimal characters; `500` on cache error   |

A signature-list entry contains the signature, request ID, model, provider, cache timestamps, and request metadata. The detail endpoint returns the cached completion, not the signature-list entry.

With `cache.enabled = false`, the routes remain mounted and return empty cache state. A hit reuses cached content but returns the current request ID; it increments the hit counter and does not create a new provider usage or audit record. Streaming and tool requests bypass cache lookup, and provider failures are not stored.

## Usage and cost

Requires an admin session. The endpoints are mounted even when the usage recorder is not available; in that case they return `503 USAGE_RECORDER_UNAVAILABLE`.

All three endpoints accept optional filters: `provider`, `model`, `apiKeyId`, `connectionId` (UUID), `start` and `end` (RFC 3339 timestamps), and `status`. The list endpoint also accepts `offset` and `limit` (non-negative integers; the limit is clamped to the server maximum).

### `GET /api/usage`

Returns `{ "entries": [UsageEntry], "total": 1 }`. Entries include request ID, provider, model, status, tier/key/connection IDs, token counts, latency, estimated cost, and timestamp.

### `GET /api/usage/summary`

Returns `UsageSummary`: `total_requests`, prompt/completion/cache/reasoning token totals, nullable `avg_ttft_ms`, and `avg_latency_ms`.

### `GET /api/usage/cost`

Returns `CostBreakdown`: `total_cost_usd`, `known_cost_entries`, `unknown_cost_entries`, and maps `by_provider`, `by_model`, `by_api_key`. Unknown cost is not represented as a fabricated zero-valued known entry.

Invalid query values return `400` with codes including `INVALID_CONNECTION_ID`, `INVALID_DATE`, `INVALID_DATE_RANGE`, `INVALID_STATUS`, `INVALID_OFFSET`, or `INVALID_LIMIT`.

## Rate limits

Requires an admin session and a configured rate-limit store. If the store is disabled, these routes are not mounted.

| Method   | Path                                       | Request / response                                                       |
|----------|--------------------------------------------|--------------------------------------------------------------------------|
| `GET`    | `/api/rate-limits`                         | Returns an array of rate-limit rules                                     |
| `POST`   | `/api/rate-limits`                         | Creates a rule; returns `201` and the rule                               |
| `PUT`    | `/api/rate-limits/{id}`                    | Updates request limits; returns the rule                                 |
| `DELETE` | `/api/rate-limits/{id}`                    | Deletes a rule; returns `204`                                            |
| `GET`    | `/api/rate-limits/{scope}/{target}/status` | Returns current counters, remaining quota, reset time, and active limits |

Create requests use `scope` (`api-key`, `ip-address`, or `global`), `target`, required positive `requests_per_minute`, and optional `requests_per_day`. Unknown fields are rejected. Updates accept optional request-per-minute/day limits. Validation errors return `400 VALIDATION_ERROR`; missing rules return `404`; duplicate identities return conflict. Global rules require target `global`; IP targets must parse as IP addresses.

## Telemetry

These endpoints are public and return `501 Not Implemented` with `{ "error": "Telemetry not enabled" }` when telemetry is disabled.

- `GET /api/telemetry/summary` returns `{ "providers": [ProviderSummary] }`.
- `GET /api/telemetry/{provider}` returns one `ProviderSummary`, or `404` when the provider has no observations.
- `GET /api/telemetry/{provider}/latency` returns percentile statistics (`p50`, `p95`, `p99`, `avg`, `min`, `max`, `count`), or `404` when no observations exist.

A `ProviderSummary` contains `provider_id`, `total_requests`, `success_count`, `failure_count`, `rate_limited_count`, and optional `latency_stats` and `ttft_stats` percentile objects.

## Resilience

Requires an admin session. `GET /api/resilience` returns `{ "circuit_states": [...] }`; each item has `provider`, `failures`, `state` (`open` or `closed`), `last_failure`, `cooldown_until`, and `rate_limit_reset` (nullable Unix seconds).

`POST /api/resilience/{provider}/reset` requires CSRF and returns `{ "reset": true }`. This resets the provider circuit.

## First-run bootstrap

Both endpoints are public and intended for initial setup.

- `GET /api/bootstrap/status` returns the bootstrap state; a read failure returns `500` with `bootstrap_status_failed`.
- `POST /api/bootstrap/setup` accepts `{ "setup_token": "…", "password": "…" }`. On success it returns `{ "api_key": "…" }` and consumes the one-time setup token. Errors include `401 invalid_setup_token`, `409 already_initialized`, `503 setup_token_missing` or `api_keys_disabled`, and `500 bootstrap_setup_failed`.

## OAuth connection management

Mounted only when connection management is enabled. Management calls require an admin session; state-changing calls require CSRF. The callback is public because an external provider redirect may not send Rook's strict session cookie. It can only complete or cancel a flow started by an authenticated administrator, and the use case validates the single-use state and PKCE verifier before exchanging a code.

### `POST /api/oauth/{provider}/authorize`

Starts an `authorizationCode` or `deviceCode` flow. The camelCase request has `flowType`, optional `connectionId`, `providerRuntimeId`, `name`, `priority`, `isActive`, provider `config`, `clientId`, optional `clientSecret`, optional `tenantId`, `redirectUri`, and optional `projectId`. Returns the OAuth flow-start DTO. Invalid flow/configuration returns `400`; unsupported provider/flow errors use the mapped management error.

### `GET /api/oauth/{provider}/status`

Pass `flowId` to inspect a flow, or `connectionId` to inspect an OAuth connection. A flow response has `flowId`, `providerKind`, `status`, `message`, and `connectionId`. A connection response has `connectionId`, `providerKind`, `status`, `expiresAt`, `updatedAt`, and optional `message`. Missing or mismatched records return `404`; absent or invalid identifiers return `400`.

### `POST /api/oauth/{provider}/refresh`

Accepts `{ "connectionId": "uuid" }`. Returns `204 No Content` on success; provider, connection, or refresh errors use the mapped management error.

### `DELETE /api/oauth/{provider}`

Accepts `{ "connectionId": "uuid" }`. Returns `204 No Content` on success; errors use the mapped management error.

### `GET /api/oauth/callback`

The provider redirects with `state` and `code`; on cancellation it may send `error` and `state`. The
response is a self-contained branded HTML page whose copy matches the terminal state: success,
cancellation, or error. The page negotiates English or Spanish from `Accept-Language`, falls back to
English, and never reflects query parameters. All OAuth responses send `Cache-Control: no-store`;
the callback also sends `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, and a
restrictive `Content-Security-Policy`.

With `error` present the endpoint returns the `200` cancellation page, even when `state` and `code`
are absent. Otherwise, missing `state` or `code` returns `400`; an unknown, expired, or already used
`state` returns `400` when connection management is configured and `404` when it is not; a failed
code exchange or persistence returns its mapped error status.

Failures that reach the callback render the same branded error page. The handler rejects repeated
`state`, `code`, or `error` parameters with that static `400` page. The status route rejects repeated
`flowId` or `connectionId` parameters with a JSON `400` response.

## Authentication and CSRF

Management APIs use a session cookie. `GET /login` obtains a CSRF token and cookie. It reuses the incoming `csrf_token` cookie when that token fully validates for the current context, so the cookie and the returned token stay byte-identical; otherwise it issues a fresh token bound to the current session. `POST /login` accepts the configured credentials and requires the CSRF cookie plus matching `X-CSRF-Token`; on success it creates the session and returns a token bound to the new session. `POST /logout` revokes the session, clears the auth cookie, and issues an anonymous-bound CSRF token. Other mutating admin APIs follow the same CSRF requirement.

CSRF tokens are stateless HMAC-SHA-256 signed tokens. The cookie value and `X-CSRF-Token` header must match; the server validates both the signature and the token's SHA-256 binding to the current `auth_token` cookie. When no auth cookie is present, the token uses the anonymous context. A valid token can be reused until it expires; validation does not consume it. Tokens expire within 24 hours, and the server rejects any token whose declared lifetime exceeds 24 hours. After a state-changing request passes CSRF validation, the middleware rotates the token, except for login and logout, whose handlers issue tokens for their new session context.

A client adopts the CSRF replacement pair returned by a state-changing response only when both values are present: the `X-CSRF-Token` response header and the `csrf_token` cookie. The client must send the same token in both places on the next state-changing request. The server rotates the pair after CSRF validation succeeds, including when the handler then returns `4xx` or `5xx`; in those responses the replacement header and cookie supersede the previous pair. Rook exposes the response header to browser clients through `Access-Control-Expose-Headers: X-CSRF-Token`. A request rejected by the CSRF guard returns `403` without a replacement pair, so the client must retain its last valid pair. If that pair has expired and a state-changing request returns `403`, the client must call public `GET /login` to obtain a fresh CSRF pair bound to the current session, then use that pair for the next state-changing request. `POST /login` and `POST /logout` are exceptions to middleware rotation: their
handlers issue tokens for the resulting session context. In particular, a successful logout can return no replacement pair if the server cannot generate the anonymous token, even when the request carried a valid pair. After such a logout, the client must call public `GET /login` to obtain a fresh anonymous CSRF pair before its next state-changing request.

For first-run installation, use the bootstrap API above. For pre-seeding an admin password in a controlled environment, use `rook seed-admin` with the `$ROOK_SEED_PASSWORD` environment variable set.

### Codex account management

These endpoints require a Management session. `POST` and `DELETE` also require
CSRF double-submit validation. Every response uses `Cache-Control: no-store`; the
handlers do not expose provider credentials.

- `GET /api/codex/accounts` returns `enabled`, `accounts` (each with a local
  `id` and optional non-secret display metadata extracted from OAuth tokens:
  `email`, `name`, `planType`, `accountId`, `linkedAt`, and `expiresAt`), and
  `attempt` (`null`, or `id` and `status`). Attempt statuses are
  `pending`, `linked`, `cancelled`, `expired`, and `failed`.
- `POST /api/codex/login` returns `id` and the OpenAI `authUrl`. It returns
  `409` when an attempt is pending or the account limit has been reached. It
  returns `503` when linking is disabled or unavailable.
- `POST /api/codex/accounts/{id}/reauth` starts ChatGPT OAuth for an existing
  local account and returns the new attempt `id` and `authUrl`. It requires the
  account to remain linked and returns `404` otherwise; it returns `409` when
  another login, reauthentication, or disconnect is in progress. Existing tokens
  remain active until OAuth succeeds with the same verified ChatGPT account ID.
  Cancellation, exchange failure, or an unverifiable/different identity leaves
  the existing profile unchanged.
- `DELETE /api/codex/login/{id}` returns `204` if it cancels the pending attempt,
  or `404` if the ID does not match a pending attempt.
- `DELETE /api/codex/accounts/{id}` removes only that locally stored account and
  returns `204`, or `404` if it is not linked. It does not revoke the OAuth
  session at OpenAI.

The OpenAI browser redirect uses a separate loopback listener at
`http://127.0.0.1:1455/auth/callback`, without a Rook session cookie. The
listener exists only while a login attempt is pending and requires that
attempt's single-use OAuth `state`. Malformed callbacks or callbacks with a
missing or mismatched state return `400` while the listener is active. Callback
requests are limited to 30 per minute; this budget applies only to the OAuth
callback, not the static result page. A valid callback returns `303` to the same
callback path without query data, then serves a static result page for a short
window. During that window, replaying the query-bearing callback URL returns
`404`; after the listener closes, the callback endpoint is unavailable. This removes the authorization
code and state from the browser address bar. The listener serves the result page
for up to five seconds, then closes. Cancellation, expiration, and Rook shutdown
also close the listener. The dashboard reads the outcome from
`GET /api/codex/accounts`; the callback page does not expose tokens. If port 1455
is busy, `POST /api/codex/login` and `POST /api/codex/accounts/{id}/reauth` return
`409 CODEX_CALLBACK_BUSY`.
