# Providers

Each provider implements `ProviderPort` for a specific LLM API. All providers share the same config structure but differ in defaults and capability implementation.

## Common Config Fields

Every provider accepts these fields when created via the CRUD API:

| Field           | Type   | Required | Default           | Description                               |
|-----------------|--------|----------|-------------------|-------------------------------------------|
| `name`          | string | Yes      | —                 | Human-readable connection name            |
| `provider_kind` | string | Yes      | —                 | Provider type (see below)                 |
| `auth_type`     | string | Yes      | —                 | `api_key` or `oauth`                      |
| `credentials`   | object | Yes      | —                 | Key-value pairs (see per provider)        |
| `base_url`      | string | No       | Provider-specific | API base URL                              |
| `is_active`     | bool   | No       | `false`           | Whether connection is in rotation         |
| `priority`      | u8     | No       | 0                 | Priority for routing (higher = preferred) |
| `default_model` | string | No       | —                 | Default model ID if provider has multiple |

Connections of kind `openai-compatible` accept two extra config fields:

| Field              | Type            | Required | Default  | Description                                   |
|--------------------|-----------------|----------|----------|-----------------------------------------------|
| `supported_models` | array of string | Yes      | —        | Physical model IDs this connection serves     |
| `api_format`       | string          | No       | `openai` | Wire format; only `openai` is supported today |

## OpenAI

**Kind:** `openai`

**Auth:** API key (Bearer token) or OAuth access token

**Default base URL:** `https://api.openai.com`

**Default timeout:** 60s

**API example:**

```json
{
  "name": "openai-primary",
  "provider_kind": "openai",
  "auth_type": "api_key",
  "credentials": { "api_key": "${OPENAI_API_KEY}" },
  "is_active": true,
  "priority": 1
}
```

**Health check behavior:**

- Makes a `GET /models` request to `base_url`
- Returns `HealthStatus::Healthy` if response is 2xx
- Returns `HealthStatus::Unhealthy` with error message on non-2xx or connection failure

**Health status enum:**
Providers return one of: `Healthy { provider, latency_ms }`, `Unhealthy { provider, latency_ms, error }`, or `Unknown { provider, reason }`. The `/health` endpoint renders backwards-compatible JSON with `healthy` (bool), `latency_ms`, and `last_error` derived from the enum.

**Implementation status:**

- `complete()` — ✅ Implemented
- `stream()` — ✅ Implemented, including structured `tool_calls` deltas

> **Compatibility note:** The OpenAI provider and adapter tests verify that
> fragmented arguments survive Rook's streaming model and come out as
> OpenAI-compatible deltas. This does not validate Huginn end-to-end
> against a running Rook gateway. Issue #279
> defines this work as not required for the personal agent's MVP.
>
> OpenAI streams accept up to 64 tool calls, 1 MiB of aggregated arguments,
> and 2 MiB per SSE event. If a limit is exceeded or the stream ends with an
> incomplete event, the provider emits an error.

---

## Sign in with ChatGPT (private self-hosted preview)

**Kind:** `chatgpt-siwc` (dedicated account registration; not generic provider CRUD).

**Auth:** Rook-specific, documented OpenAI SIWC OAuth registration, transferred explicitly to an independently identified private runtime. This is separate from OpenAI Platform API keys and the existing Codex integration. No fallback or automatic rotation between SIWC accounts is permitted.

**Inference:** stateless text Responses API only, using the models discovered for that account. An API key must explicitly and exclusively select the registration. The first implementation slice is Unix-only, disabled by default, and tested with synthetic contracts; account eligibility and later runtime-side reauthorization remain unverified or unimplemented respectively. See [configuration](configuration.md#serversiwc--sign-in-with-chatgpt-private-self-hosted-runtime), [deployment](deployment.md), and [ADR-0002](adr/0002-siwc-private-self-hosted-runtime.md).

---

## Azure OpenAI

**Kind:** `azure-openai`

**Auth:** API key in the `api-key` request header or Microsoft Entra ID OAuth access token in the `Authorization: Bearer` header.

**Base URL:** Azure resource endpoint (required; HTTPS, without an API path).

**Model ID:** The Azure deployment name.

The dashboard presents API Key and OAuth as separate connection choices. Both
use the `azure-openai` provider kind and appear together in its connection
details. The selected authentication method is fixed when creating a connection.

See [Microsoft Learn: Azure OpenAI REST API reference](https://learn.microsoft.com/en-us/azure/foundry/openai/reference)
for the official authentication headers.

---

## Anthropic

**Kind:** `anthropic`

**Auth:** API key (x-api-key header) or OAuth access token

**Default base URL:** `https://api.anthropic.com`

**Default timeout:** 60s

**API example:**

```json
{
  "name": "anthropic-primary",
  "provider_kind": "anthropic",
  "auth_type": "api_key",
  "credentials": { "api_key": "${ANTHROPIC_API_KEY}" },
  "is_active": true,
  "priority": 1
}
```

**Health check behavior:**

- Placeholder: always returns `HealthStatus::Unknown { reason: "health_check_not_supported" }`
- TODO: real health check against Anthropic API

**Implementation status:**

- `complete()` — ✅ Implemented (text + `tool_use` blocks; unknown block types skipped, never fail)
- `stream()` — ✅ Implemented (text deltas + `content_block_start(tool_use)` / `input_json_delta` fragments; tool summary on final chunk)

> Tool-calling round-trips through `MessageContent::ToolUse` / `MessageToolCall` in both directions. SSE-out (`content_block_start`, `input_json_delta`, `content_block_stop`, `stop_reason: tool_use`) lives in `crates/infrastructure/anthropic-compat-transport`.

---

## Ollama

**Kind:** `ollama`

**Auth:** None (local deployment)

**Default base URL:** `http://localhost:11434`

**Default timeout:** 300s (higher than cloud providers — local models are slower)

**API example:**

```json
{
  "name": "ollama-local",
  "provider_kind": "ollama",
  "base_url": "http://localhost:11434",
  "is_active": true,
  "priority": 1
}
```

> **Note:** `base_url` is required for Ollama since there is no sensible default for non-local deployments.

**Endpoint policy (server-owned):**

Ollama reaches a fixed set of built-in destinations, plus the origins the
operator grants for the connection.

| Origin                                                                      | Behavior                   |
|-----------------------------------------------------------------------------|----------------------------|
| `http://localhost:11434`, `http://127.0.0.1:11434`, `http://[::1]:11434`    | Allowed without a grant    |
| `https://localhost:11434`, `https://127.0.0.1:11434`, `https://[::1]:11434` | Allowed without a grant    |
| `https://ollama.com` (Ollama Cloud)                                         | Allowed without a grant    |
| Any other host, port, or URL                                                | Requires an operator grant |

A custom origin needs a grant in `[provider_endpoint_policy]`, keyed by the
immutable connection UUID. The grant lists the exact origin: scheme, host,
and effective port, with no path. Rook checks the grant when the connection
is activated or updated, and again when it opens the upstream connection.
Link-local and cloud metadata destinations stay rejected even when granted.

To register a custom Ollama destination:

1. Create the connection inactive. The CRUD API returns its immutable UUID.
   A custom `base_url` is rejected until the grant is loaded, so create the
   connection with the default `http://localhost:11434`.
2. Add the grant to `[provider_endpoint_policy]` with that UUID and the exact
   origin.
3. Restart Rook to load the grant.
4. Update the connection with the custom `base_url` and activate it.

Environment proxy variables are ignored for Ollama connections: the connection
goes straight to the granted destination.

**Upgrade note:** Existing Ollama connections that keep the default `base_url`
keep working after this version. An Ollama connection with a custom URL and no
grant can no longer be activated: add the grant for that connection.

**Health check behavior:**

- Two-step probe:
    1. `GET /api/tags` — verify host reachability
    2. `POST /api/chat` (if API key configured) — verify credentials
- Returns `HealthStatus::Warning` if no API key configured (for Ollama Cloud use cases)

**Implementation status:**

- `complete()` — ✅ Implemented
- `stream()` — ✅ Implemented

**Note:** Ollama uses its native API format (`/api/chat`), NOT the OpenAI-compatible endpoint.

---

## Ollama Cloud

**Kind:** `ollama-cloud`

**Auth:** API key (Bearer token)

**Default base URL:** `https://ollama.com`

> **Note:** `https://ollama.com` is a built-in Ollama origin and needs no operator grant. A custom Ollama Cloud endpoint follows the same grant flow described under [Ollama](#ollama).

**Default timeout:** 300s (cloud models may take longer than standard API providers)

**API example:**

```json
{
  "name": "ollama-cloud-primary",
  "provider_kind": "ollama-cloud",
  "auth_type": "api_key",
  "credentials": { "api_key": "${OLLAMA_CLOUD_API_KEY}" },
  "is_active": true,
  "priority": 1
}
```

**Getting an API key:**

1. Go to [ollama.com/settings/keys](https://ollama.com/settings/keys) — Sign in required; you'll be redirected to [signin.ollama.com](https://signin.ollama.com) if not authenticated
2. Generate a new API key
3. Store it securely (env var, secrets manager, etc.)

**Health check behavior:**

- Two-step probe:
    1. `GET /api/tags` — verify `ollama.com` is reachable (public endpoint)
    2. `POST /api/chat` with Bearer auth — verify API key is valid
- Returns `HealthStatus::Warning` if API key is missing (provider still works but credentials aren't validated)
- Returns `HealthStatus::Unhealthy` with error if auth is rejected (401/403)

**Implementation status:**

- `complete()` — ✅ Implemented
- `stream()` — ✅ Implemented

**Note:** Both local Ollama and Ollama Cloud use the same `providers_ollama::OllamaProvider` adapter, driven by `OllamaProviderConfig`:

- **Ollama Cloud** (`ProviderKind::OllamaCloud`): `base_url` defaults to `https://ollama.com`, `api_key` set to Bearer token enabling `Authorization: Bearer ...` headers
- **Local Ollama** (`ProviderKind::Ollama`): `base_url` defaults to `http://localhost:11434`, `api_key` unset (no auth)

---

## Gemini

**Kind:** `gemini`

**Auth:** API key (query param `?key=...`) or OAuth access token

**Default timeout:** 60s

**API example:**

```json
{
  "name": "gemini-primary",
  "provider_kind": "gemini",
  "auth_type": "api_key",
  "credentials": { "api_key": "${GEMINI_API_KEY}" },
  "is_active": true,
  "priority": 1
}
```

**Health check behavior:**

- Placeholder: always returns `HealthStatus::Unknown { reason: "health_check_not_supported" }`
- Per `HealthStatus::is_healthy()`, this yields `is_healthy() === false` and the `/health` endpoint renders `healthy: false`
- TODO: real health check

**Implementation status:**

- `complete()` — ❌ Not yet implemented
- `stream()` — ❌ Not yet implemented

---

## Groq

**Kind:** `groq`

**Auth:** API key (Bearer token) or OAuth access token

**Default timeout:** 60s

**API example:**

```json
{
  "name": "groq-fast",
  "provider_kind": "groq",
  "auth_type": "api_key",
  "credentials": { "api_key": "${GROQ_API_KEY}" },
  "is_active": true,
  "priority": 1
}
```

**Health check behavior:**

- Placeholder: always returns `HealthStatus::Unknown { reason: "health_check_not_supported" }`
- Per `HealthStatus::is_healthy()`, this yields `is_healthy() === false` and the `/health` endpoint renders `healthy: false`
- TODO: real health check

**Implementation status:**

- `complete()` — ❌ Not yet implemented
- `stream()` — ❌ Not yet implemented

---

## OpenAI-Compatible

**Kind:** `openai-compatible`

**Auth:** API key (Bearer token). OAuth is not supported for this kind.

**Default base URL:** none. The connection must declare `base_url`.

**Default timeout:** 60s

This kind connects to any upstream that implements the OpenAI Chat Completions
contract. Rook reuses the OpenAI adapter, so no vendor-specific crate is
needed. Each connection is independent: it keeps its own endpoint, credential,
and declared models, and it gets its own runtime ID.

**API example:**

Create the connection inactive. The response contains its immutable `id`.

```json
{
  "name": "internal-llm",
  "provider_kind": "openai-compatible",
  "auth_type": "api_key",
  "credentials": { "api_key": "${INTERNAL_LLM_KEY}" },
  "base_url": "https://llm.internal.example/v1",
  "config": {
    "supported_models": ["internal-large", "internal-small"],
    "api_format": "openai"
  },
  "is_active": false,
  "priority": 1
}
```

Then add a grant for the returned ID in the server config and restart Rook before
activating the connection.

**Contract:**

- Only the OpenAI Chat Completions format is supported. The Responses API, image
  inputs, and reasoning-specific fields are out of scope.
- `supported_models` is required and must not be empty. These are the physical
  model IDs sent to the upstream, and they are the models the connection serves
  during routing.
- `api_format` must be `openai` when present.
- Model declarations live on the connection. The static model catalog does not
  describe compatible upstreams.

**Endpoint policy (server-owned):**

The endpoint must match an operator grant in the server config, keyed by the
immutable provider-connection UUID. Rook checks the grant when the connection is
activated or updated, then checks DNS answers when it opens the upstream
connection. The public CRUD API cannot create or widen grants.

| Destination                  | Behavior                                                 |
|------------------------------|----------------------------------------------------------|
| Public HTTPS                 | Allowed only when the exact origin is granted            |
| Public HTTP                  | Rejected (`InsecureScheme`)                              |
| Loopback/private destination | Allowed only when the exact origin is granted            |
| Link-local addresses         | Always rejected                                          |
| Cloud metadata addresses     | Always rejected                                          |
| Redirects                    | Not followed; credentials are not sent to another origin |
| Environment proxy variables  | Ignored for compatible connections                       |

Create the connection inactive. Add its `connection_id` and exact
`allowed_origins` entry to `[provider_endpoint_policy]`. Restart Rook to load the
grant, then activate the connection. A grant includes scheme, hostname, and
port; it does not include a URL path.

**Health check behavior:**

- Makes a `GET {base_url}/models` request.
- Failure returns `HealthStatus::Unhealthy` with a sanitized reason.

---

## Provider Capability Matrix

| Provider          | complete() | stream() | Real health check | Default timeout |
|-------------------|------------|----------|-------------------|-----------------|
| OpenAI            | ✅         | ✅       | ✅                | 60s             |
| Anthropic         | ✅         | ✅       | ❌ (placeholder)  | 60s             |
| Ollama (1)        | ✅         | ✅       | ✅ (2-step)       | 300s            |
| Ollama Cloud (1)  | ✅         | ✅       | ✅ (2-step)       | 300s            |
| OpenAI-Compatible | ✅         | ✅       | ✅                | 60s             |

(1) Ollama and Ollama Cloud share the same `OllamaProvider` implementation. Local Ollama uses `http://localhost:11434` with no API key; Ollama Cloud uses `https://ollama.com` with Bearer auth configured via `api_key`.

| Gemini | ❌ | ❌ | ❌ (placeholder)   | 60s |
| Groq | ❌ | ❌ | ❌ (placeholder)   | 60s |

## Circuit Breaker

All providers share the same circuit breaker behavior in `FallbackRouter`:

- **Threshold:** 3 consecutive failures
- **Cooldown:** 30 seconds before retry
- **Behavior:** Provider is skipped in selection until cooldown expires

When a provider fails, call `RouterPort::on_failure(provider_id, error)` to record the failure in the circuit breaker.

## HealthStatus Contract

Providers now return an enum instead of a bool-shaped status:

```rust
pub enum HealthStatus {
    Healthy { provider: ProviderId, latency_ms: u64 },
    Unhealthy { provider: ProviderId, latency_ms: Option<u64>, error: String },
    Unknown { provider: ProviderId, reason: String },
}
```

OpenAI performs a real `/models` probe. Ollama performs a real 2-step probe (`/api/tags` + `/api/chat`). Provider adapters without a real probe (Anthropic, Gemini, Groq) return `Unknown { reason: "health_check_not_supported" }`. For these providers, `HealthStatus::is_healthy()` returns `false`, and the public `/health` endpoint renders `healthy: false`, `latency_ms: null`, and `last_error` containing the reason string.

## Dynamic Provider Registry

When `[provider_crud].enabled = true`, Rook exposes `/api/providers` CRUD endpoints backed by SQLite. Credentials are encrypted at rest using `enc:v1:{nonce}:{ciphertext_and_tag}` and API responses always return `credentials: {}`.

The provider registry is populated from the database on startup via `refresh_registry()`, which lists all active connections, decrypts credentials, and builds providers. The registry is also refreshed after each create, update, or delete operation. If `provider_crud.enabled = false`, no providers are routed (all requests return 503).

## Adding a New Provider

1. Create `crates/infrastructure/providers-{name}/src/lib.rs`
2. Define a provider config struct and constructor
3. Implement `ProviderPort` with `#[async_trait]`
4. Add to `Cargo.toml` workspace members
5. Add match arm in `apps/rook/src/di.rs` → `build_provider_from_connection()`
6. Add tests

### OpenAI Codex accounts

In **OAuth Providers**, select **OpenAI Codex**, start a new ChatGPT login, then
follow **Continue with ChatGPT** to open the official sign-in in a new tab. The
dialog shows local link IDs and the current attempt status. To link another
account, select it on the OpenAI sign-in page. Use **Cancel** to
stop a pending attempt. This feature requires the local-only operator setup
in [Configuration](configuration.md#codex-account-linking-local-only).

Linked accounts do not provide inference, create a routing connection, or
change an existing provider connection. To use OpenAI models with an API key,
continue to use **OpenAI** under **API Key Providers**.
