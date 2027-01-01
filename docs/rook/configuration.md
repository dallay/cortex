# Configuration Guide

## Config File Location

Rook looks for config in this order:

1. `ROOK_CONFIG` environment variable (path to TOML file)
2. `~/.cortex/rook/config.toml`

`~/.cortex` is the shared Cortex home: every product keeps its own directory
inside it (`rook/`, `huginn/`). The path resolves from the operating system
home directory, so it is the same on macOS, Linux and Windows.

If `ROOK_CONFIG` is unset and the default config file does not exist, Rook uses
built-in defaults in memory. It does not write a config file. The default
database directory is created when Rook runs its first migration. A missing
file selected through `ROOK_CONFIG`, or an invalid existing config file, remains
an error; Rook does not silently replace an explicit or malformed config with
defaults.

## Full Schema

To declare model capabilities and review the tools and streaming migration,
see [Model catalog and eligibility](model-catalog.md).

```toml
[server]
host = "127.0.0.1"   # default: "127.0.0.1"
port = 3773          # default: 3773

[routing]
strategy = "priority"  # "priority" | "weighted" | "round-robin" | "least-latency" | "least-cost" | "auto"
# Weights for the "weighted" policy (keyed by runtime target identity).
# Managed connections use their connection ID; unmanaged providers use provider ID.
[routing.weights]
"c56a4180-65aa-42ec-a945-5fd21dec0538" = 7.0
"anthropic-provider-id" = 3.0

[cache]
enabled = true
ttl_secs = 300         # 5 minutes

[database]
db_path = "~/.cortex/rook/rook.db"

[auth.api_keys]
enabled = false
allow_env_fallback = false

[provider_crud]
enabled = false

[provider_endpoint_policy]
[[provider_endpoint_policy.grants]]
connection_id = "c56a4180-65aa-42ec-a945-5fd21dec0538"
allowed_origins = ["https://llm.internal.example:443"]

[rate_limiting]
enabled = false
default_tier = "Free"

[rate_limiting.tiers.Free]
requests_per_minute = 100
requests_per_day = 1000

[rate_limiting.tiers.Pro]
requests_per_minute = 1000
requests_per_day = 100000

[rate_limiting.tiers.Enterprise]
requests_per_minute = 10000
requests_per_day = 10000000

[rate_limiting.ip_limits]
requests_per_minute = 30
```

> **Note:** Provider configuration is no longer in TOML. Providers are managed dynamically
> via the Provider CRUD API (`/api/providers`). See [Provider CRUD API](#provider-crud-api) below.

## Field Reference

### `[server]`

| Field                        | Type   | Default       | Description                                 |
|------------------------------|--------|---------------|---------------------------------------------|
| `host`                       | string | `"127.0.0.1"` | Bind address                                |
| `port`                       | u16    | `3773`        | Listen port                                 |
| `health_check_interval_secs` | u64    | `30`          | Background health check interval in seconds |

#### `[server.siwc]` — Sign in with ChatGPT (private self-hosted runtime)

Opt-in and Unix only (an explicit `[server.siwc]` on another platform is a
startup error). See ADR-0002 and the offline import workflow in
`docs/rook/deployment.md`.

| Field       | Type | Default  | Description |
|-------------|------|----------|-------------|
| `state_dir` | path | required | Absolute, owner-only (`0700`) directory for encrypted SIWC state. One Rook process owns it at a time; there are no endpoint overrides. |

Credentials are encrypted with `ROOK_SIWC_ENCRYPTION_PASSPHRASE` and
`ROOK_SIWC_ENCRYPTION_SALT` (both or neither), otherwise with the provider CRUD
key; with neither, startup fails. The same applies to the `rook auth siwc`
CLI: the administrator machine that runs `rook auth siwc login` needs its own
`[server.siwc]` section and encryption key, independent of the remote runtime.
Provider CRUD is enabled by default, so configure its local
`ENCRYPTION_PASSPHRASE` and `ENCRYPTION_SALT` even if providing a dedicated SIWC
key, or set `[provider_crud]` `enabled = false` locally and provide the
SIWC-specific encryption pair.
A registration is usable only through
`/v1/responses` (text only) with an API key whose `allowedProviders` is exactly
`["chatgpt-siwc:<registration-id>"]`. Keys that mix it with other providers, or
name an unregistered registration, are rejected with `400 VALIDATION_ERROR`.
Management: `GET /api/siwc/accounts`; `POST
/api/siwc/accounts/{id}/disable|enable|models/discover` and `DELETE
/api/siwc/accounts/{id}` (admin session + CSRF).

### `[routing]`

| Field           | Type   | Default      | Description                                                                 |
|-----------------|--------|--------------|-----------------------------------------------------------------------------|
| `strategy`      | enum   | `"priority"` | Routing policy. See Routing Policies below                                  |
| `default_combo` | string | `null`       | Default combo UUID; only applied without `X-Rook-Combo` or a `rook/*` alias |

#### `[routing.weights]`

Optional key-value mapping for the `weighted` policy. Keys must match the identity used
by the runtime router: a managed provider connection uses its connection ID, while an
unmanaged provider uses its provider ID. The configuration does not translate provider IDs
to connection IDs. Each value is a non-negative finite number. Unconfigured targets have
zero weight and are never selected.

| Field    | Type   | Description                                         |
|----------|--------|-----------------------------------------------------|
| *(key)*  | string | Target/connection ID                                |
| *(value) | f64    | Non-negative finite weight (0 means never selected) |

#### Routing Policies

Rook supports six explicit routing policies, configurable via `routing.strategy`:

| Policy          | Selection                                  | Required evidence                                                                                 | Missing/ties                                                          |
|-----------------|--------------------------------------------|---------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------|
| `priority`      | First eligible candidate in registry order | None                                                                                              | N/A                                                                   |
| `weighted`      | Weighted random over eligible candidates   | `routing.weights` mapping                                                                         | Zero-weight targets never win; all-zero → error                       |
| `round-robin`   | Rotates through eligible candidates        | RR counter                                                                                        | Preserves legacy rotation                                             |
| `least-latency` | Minimum raw p95 latency (ms)               | Known p95 telemetry                                                                               | All unknown → priority fallback                                       |
| `least-cost`    | Minimum projected request cost in USD      | Comparable input + output per-million-token pricing and `max_tokens` for every eligible candidate | Any missing completion bound or candidate pricing → priority fallback |
| `auto`          | Resolves to concrete policy per request    | Request context + signals                                                                         | Ordered rules (see below)                                             |

**Auto resolver rules** (evaluated in order):

1. If request has `spending_budget` and every eligible candidate has a comparable projected cost → `least-cost`
2. If streaming and at least one eligible candidate has a comparable p95 → `least-latency`
3. If at least one eligible candidate has a comparable p95 → `least-latency`
4. If every eligible candidate has a comparable projected cost → `least-cost`
5. Otherwise → `priority`

**Tie-breaking**: When two candidates have equal known values, the policy breaks ties
by stable target ID (lexicographic comparison of provider IDs).

**Metric evidence**: Only raw, comparable values enter comparisons. Unknown values
never become zero. Invalid (NaN, Infinity, negative) values are excluded. Least-cost
projects input and completion cost separately from declared per-million-token rates.
For text-only requests, the input bound is the UTF-8 byte length of message content.
Requests with structured tool content have an unknown input bound. The completion
bound is `max_tokens`. If either bound is unknown or zero, cost is unknown and
least-cost falls back to priority. This estimate is a routing comparison, not a billing
estimate.

### `[[combos]]` — Multi-step Fallback Chains

Combos define multi-step fallback chains for automatic provider failover. Each combo is an ordered list of provider/model pairs that are tried in priority order until one succeeds.

```toml
# rook-config: partial
[routing]
strategy = "priority"
default_combo = "a1b2c3d4-e5f6-7890-abcd-ef1234567890"  # Optional default combo

[[combos]]
id = "a1b2c3d4-e5f6-7890-abcd-ef1234567890"
name = "OpenAI → Anthropic → Ollama"
strategy = "priority"  # Currently only "priority" is supported

  [[combos.steps]]
  provider_id = "openai-primary"
  model = "gpt-4o"
  priority = 1

  [[combos.steps]]
  provider_id = "anthropic-primary"
  model = "claude-opus-4"
  priority = 2

  [[combos.steps]]
  provider_id = "ollama-local"
  model = "llama3"
  priority = 3
```

**Combo Fields:**

| Field      | Type   | Required | Description                                        |
|------------|--------|----------|----------------------------------------------------|
| `id`       | string | Yes      | Unique combo UUID (used for `X-Rook-Combo` header) |
| `name`     | string | Yes      | Human-readable name (1-100 chars, unique)          |
| `strategy` | string | No       | Execution strategy (default: `"priority"`)         |
| `steps`    | array  | Yes      | Ordered steps to try (1-10 steps)                  |

**Step Fields:**

| Field         | Type   | Required | Description                                     |
|---------------|--------|----------|-------------------------------------------------|
| `provider_id` | string | Yes      | Provider ID to use for this step                |
| `model`       | string | Yes      | Model to request from the provider              |
| `priority`    | u8     | Yes      | Priority order (1-255, lower = attempted first) |

**Validation Rules:**

- Combo name must be 1-100 characters, unique
- Must have 1-10 steps
- Priorities must be unique within a combo, range 1-255
- Warnings are logged at startup for:
    - Duplicate combo names or IDs
    - Invalid strategy
    - Duplicate priorities
    - Provider IDs not found in registry

**Execution Behavior:**

Steps are tried in priority order (lower priority = attempted first):

1. **Success**: Return immediately with the response
2. **4xx error (except 429)**: Stop immediately, return error (no fallback)
3. **429 / 5xx / network error**: Continue to next step
4. **Circuit breaker open**: Skip step, continue to next
5. **Provider not in registry**: Skip step, continue to next
6. **Per-step timeout (10s)**: Continue to next step
7. **Overall timeout (60s)**: Stop combo execution

If all steps fail, return `AllProvidersExhausted` error.

**Usage:**

1. **Via header**: Set `X-Rook-Combo: <combo-id>` on any chat completion request
2. **Default combo**: Set `routing.default_combo = "<combo-id>"` for requests with no header and no `rook/*` alias, both with and without streaming
3. **Manage via API**: Use `/api/combos` CRUD endpoints to create/update/delete combos

A `rook/*` alias selects its own combo. Combining that alias with
`X-Rook-Combo` remains a request error; the default does not fix it.
Invalid headers and unknown aliases keep their existing errors.
Before calling a provider, Rook checks the API key's restrictions
against the requested model and all the combo's models and providers.
An unauthorized step rejects the whole combo with 403, without running previous steps.

#### `routing.default_combo` migration — DALLAY-710

This key was previously accepted without effect. Now it actually selects the combo.
To keep normal per-model routing, remove `routing.default_combo`.

The value must be a valid combo UUID. At startup, Rook loads the combos
from TOML and then checks the default against SQLite. Persisted combos
not present in TOML are allowed. A malformed ID, a nonexistent combo, or an
invalid combo prevent startup with a diagnostic identifying `routing.default_combo`.
If loading the default's definition fails, Rook does not silently reuse
a previously persisted version. Fix the definition or remove the key before
restarting. A provider's temporary unavailability does not invalidate the combo at startup.

**Streaming Limitation:**

⚠️ **Combos only apply before streaming starts.** Once the first chunk is sent to the client, no fallback occurs. For maximum reliability, use combos with non-streaming requests or ensure the first provider in the chain is highly available.

**Example Use Cases:**

- **Cost optimization**: Try cheaper model first, fall back to premium if it fails
- **Availability**: Primary provider → backup provider → local fallback
- **Geography**: Try regional provider, fall back to global endpoint

### `[cache]`

| Field      | Type | Default | Description                     |
|------------|------|---------|---------------------------------|
| `enabled`  | bool | `true`  | Enable/disable response caching |
| `ttl_secs` | u64  | `300`   | Cache TTL in seconds            |

When `cache.enabled = false`, Rook selects a no-op cache. The admin cache routes remain mounted and report empty state. The legacy `cache.signature_cache.enabled` and `cache.signature_cache.inspection_endpoints` fields are parsed but are not consumed by the current runtime; use `cache.enabled` to disable response caching.

#### Unsupported token-cache configuration — DALLAY-710 migration

`cache.token_cache.mode` and `cache.token_cache.providers` are not supported:
Rook does not implement `cache-control` injection via these keys.
If either appears explicitly, Rook emits a warning when loading the
configuration, even with `mode = "never"` or `providers = []`. The keys
remain compatible for reading and do not by themselves cause a startup error.
If absent, no warning is emitted.

Remove both keys and the `[cache.token_cache]` section if it becomes empty.
Do not replace them with new options. This removal does not change the
`[cache]` response cache, request deduplication, or any caching a
provider applies on its own.

### `[database]`

| Field     | Type   | Default                  | Description                                         |
|-----------|--------|--------------------------|-----------------------------------------------------|
| `db_path` | string | `~/.cortex/rook/rook.db` | Single SQLite database path. `~` expands to `$HOME` |

Rook stores all local configuration/state in one SQLite database. Hexagonal boundaries stay at the port level, so replacing SQLite with a different adapter later requires a new adapter rather than changes to use cases or domain types.

### Audit Logging

Audit logging uses the shared `[database].db_path` SQLite database and has no separate TOML configuration section.

### `[auth.api_keys]`

Persistent client API key auth is disabled by default. When enabled, `/v1/*` requests authenticate against SQLite rows whose API key material is stored only as an HMAC-SHA256 hash.

```toml
# rook-config: partial
[auth.api_keys]
enabled = true
allow_env_fallback = false
```

| Field                | Type | Default | Description                              |
|----------------------|------|---------|------------------------------------------|
| `enabled`            | bool | `false` | Use SQLite-backed client API key auth    |
| `allow_env_fallback` | bool | `false` | Permit legacy `CLIENT_API_KEYS` fallback |

When `enabled = true`, Rook resolves the hash secret in the following priority order:

1. **`API_KEY_HASH_SECRET`** environment variable (production / Docker — always use this).
2. **`api_key_secret.key`** next to the database — auto-generated and persisted on first run. Used only when `API_KEY_HASH_SECRET` is undefined or blank.
3. **Transient in-memory secret** — for `:memory:` or `file::memory:` targets that cannot persist files. Used only when `API_KEY_HASH_SECRET` is undefined or blank.

The persisted `api_key_secret.key` file must be no larger than 4 KiB, including
surrounding whitespace. Rook rejects larger files at startup without replacing
the secret. This limit does not apply to `API_KEY_HASH_SECRET`.

A defined but blank `API_KEY_HASH_SECRET` does not win this order: Rook trims the value and, when nothing remains, continues with the `api_key_secret.key` or transient secret.

Production deployments **must** set `API_KEY_HASH_SECRET` via environment variable so the secret is not stored on disk and survives restarts. The value must contain at least 32 bytes; generate it with a cryptographically secure random generator, because length alone does not prove entropy. For example, use `openssl rand -hex 32`. The `allow_env_fallback` option also permits the legacy `CLIENT_API_KEYS` fallback for local compatibility only.

Rook resolves the same secret for CSRF token signing, whether or not `auth.api_keys.enabled` is set. The CSRF signing key is a separate, domain-separated HMAC derivation of that secret, so the secret itself never signs CSRF tokens. As a result, `api_key_secret.key` is created next to the database on first run even when client API key auth is disabled, and in-memory targets always use a transient secret. Replicas that share the same sessions database must also share the secret; see [Deployment](deployment.md).

### CLI: seed-admin

The `seed-admin` subcommand sets the initial admin password (stored as Argon2id hash).
The password is read from the `$ROOK_SEED_PASSWORD` environment variable, or prompted from stdin if not set.

```bash
rook seed-admin
```

Reads the configuration from `~/.cortex/rook/config.toml` unless `ROOK_CONFIG` points
elsewhere. Set `API_KEY_HASH_SECRET` to pin the API key hash secret. Use this for:

- Initial setup when no admin password exists
- E2E testing to bootstrap a known admin user

```bash
ROOK_CONFIG=dev/test-configs/rook.toml \
API_KEY_HASH_SECRET="$(openssl rand -hex 32)" \
ROOK_SEED_PASSWORD="admin123" \
rook seed-admin
```

### `[rate_limiting]`

Per-client rate limiting is disabled by default. When enabled, Rook enforces configurable rate limits for API keys and unauthenticated IP addresses.

```toml
# rook-config: partial
[rate_limiting]
enabled = true
default_tier = "Free"

[rate_limiting.tiers.Free]
requests_per_minute = 100
requests_per_day = 1000

[rate_limiting.tiers.Pro]
requests_per_minute = 1000
requests_per_day = 100000

[rate_limiting.tiers.Enterprise]
requests_per_minute = 10000
requests_per_day = 10000000

[rate_limiting.ip_limits]
requests_per_minute = 30
```

| Field          | Type | Default  | Description                                     |
|----------------|------|----------|-------------------------------------------------|
| `enabled`      | bool | `false`  | Enable rate limiting middleware                 |
| `default_tier` | enum | `"Free"` | Fallback tier when API key has no explicit tier |

**Tier configuration:**

Each tier (`Free`, `Pro`, `Enterprise`) supports:

| Field                 | Type | Description                            |
|-----------------------|------|----------------------------------------|
| `requests_per_minute` | u32  | Maximum requests per minute (required) |
| `requests_per_day`    | u32  | Maximum requests per day (optional)    |

**IP rate limits:**

Unauthenticated requests are rate limited by source IP address:

| Field                 | Type | Default | Description                        |
|-----------------------|------|---------|------------------------------------|
| `requests_per_minute` | u32  | `30`    | Maximum requests per minute per IP |

Authenticated requests bypass IP rate limiting and use API key tier limits instead.

**Rate limit headers:**

All responses include rate limit metadata:

- `X-RateLimit-Limit` — maximum requests allowed in the current window
- `X-RateLimit-Remaining` — remaining requests in the current window
- `X-RateLimit-Reset` — Unix timestamp when the limit resets

When rate limited, the response includes:

- HTTP 429 status
- `Retry-After` header (seconds until reset)
- Error body with `code: "RATE_LIMITED"`

**Admin API:**

When rate limiting is enabled, admin users can manage custom rate limit rules via `/api/rate-limits` endpoints. See [API Reference](api.md#rate-limit-admin-api) for details.

## Browser Origins and OAuth Callbacks

Set `ALLOWED_ORIGINS` in the Rook server environment before startup. This comma-separated list controls browser CORS and the allowed origins for non-loopback OAuth callbacks. For a dashboard served at `https://rook.example.com:8443`:

```bash
export ALLOWED_ORIGINS="https://rook.example.com:8443"
```

This permits that exact browser origin and the OAuth callback `https://rook.example.com:8443/api/oauth/callback`. Register this callback with the OAuth provider as well. To permit multiple origins, list each explicitly, separated by commas. Setting this variable replaces the defaults.

When unset, CORS allows only `http://localhost:3000`, `http://localhost:4747`, and `http://127.0.0.1:3000`. Entries are trimmed, then compared exactly with the browser's `Origin` header. Do not append a path or trailing slash. Ports, schemes, and subdomains must match; debug builds have the same restrictions. An empty value permits no cross-origin browser access. Same-origin dashboard requests do not need an entry for CORS.

Wildcard (`*`) entries are unsupported and fail closed: if `ALLOWED_ORIGINS` contains `*`, Rook allows no cross-origin browser access and logs a warning. Use explicit origins only; wildcard CORS is unsafe with cookie-authenticated management routes. A wildcard does not allow arbitrary OAuth callback origins.

Non-loopback OAuth callbacks require HTTPS, the exact path `/api/oauth/callback`, and an explicitly listed origin. OAuth matching compares scheme, host without case sensitivity, and effective port; omitted HTTPS port and `443` are equivalent. Other ports require their own entries. Callback URLs cannot contain credentials, query parameters, or fragments. Invalid callbacks return HTTP 400 with code `VALIDATION_ERROR`.

Callbacks on `localhost`, `127.0.0.1`, or `[::1]` can use HTTP or HTTPS on any port without an allowlist entry, subject to the same path and URL restrictions. This OAuth loopback exception does not permit additional browser origins for CORS. See [API CORS details](api.md#cors) for methods, headers, and preflight behavior.

## Provider CRUD API

Provider connection management is disabled by default. When enabled, Rook mounts `/api/providers` endpoints for storing provider connection metadata and encrypted credentials. The provider registry is populated from the database on startup and refreshed after each CRUD operation.

```toml
# rook-config: partial
[provider_crud]
enabled = true
```

| Field     | Type | Default | Description                       |
|-----------|------|---------|-----------------------------------|
| `enabled` | bool | `false` | Enable provider connection routes |

When `enabled = true`, both environment variables are required and must be non-empty:

| Variable                | Description                                      |
|-------------------------|--------------------------------------------------|
| `ENCRYPTION_PASSPHRASE` | Passphrase used to derive the credential key     |
| `ENCRYPTION_SALT`       | Base64url-no-pad encoded 16-byte derivation salt |

**Generating the encryption salt:**

```bash
# Generate a cryptographically secure 16-byte salt encoded as base64url without padding
openssl rand -base64 16 | tr -d '=' | tr '+/' '-_'
```

Example output: `Z3G83UBdTUkfGGWr-QDnQg`

**Environment variable setup:**

```bash
export ENCRYPTION_PASSPHRASE="your-secure-passphrase-min-12-chars"
export ENCRYPTION_SALT="Z3G83UBdTUkfGGWr-QDnQg"  # Use the generated value above
```

⚠️ **Important**: These environment variables must be set **before** starting Rook. Without them, `ManageConnections` will not initialize and the provider CRUD API will return 404 for all `/api/providers/*` routes.

Rollback: setting `enabled = false` unmounts the provider CRUD routes. It does not delete the SQLite database or stored connection rows.

### `[provider_endpoint_policy]`

Administrative trust settings for configurable `openai-compatible` endpoints. This section is server-owned: no client API request can widen it.

```toml
# rook-config: partial
[provider_endpoint_policy]
[[provider_endpoint_policy.grants]]
connection_id = "c56a4180-65aa-42ec-a945-5fd21dec0538"
allowed_origins = ["https://llm.internal.example:443"]
```

| Field             | Type             | Default | Description                                                       |
|-------------------|------------------|---------|-------------------------------------------------------------------|
| `grants`          | array            | `[]`    | Operator grants keyed by immutable connection UUID.               |
| `connection_id`   | string           | —       | UUID returned by provider CRUD; must match the stored connection. |
| `allowed_origins` | array of strings | `[]`    | Exact `scheme://host:port` origins allowed for this connection.   |

Behavior:

- Create the compatible connection inactive. The CRUD API returns its immutable ID.
- Add an exact origin grant for that ID, then restart Rook to load the grant. Activate the connection after restart.
- The scheme, hostname, and effective port must all match. Paths are not part of a grant.
- A missing, malformed, duplicated, or unloaded grant denies access.
- Public HTTP is rejected. HTTP may be used only for an explicitly granted loopback or private endpoint.
- Link-local, cloud metadata, and other non-global/reserved destinations are always rejected, even when an origin is granted. This includes IPv4 documentation ranges and IPv6 site-local addresses.
- The resolver checks all DNS answers at connection time, rejects a mixed safe/unsafe answer set, and pins the vetted addresses for the actual connection.
- Redirects are not followed, and environment proxy variables are ignored for compatible connections.

### Dynamic Provider Registry

When `provider_crud.enabled = true`, the provider registry starts empty and is populated by calling `refresh_registry()` at startup — this reads all active connections from the database, decrypts credentials, and builds providers. The registry is also refreshed after each create, update, or delete operation.

If the initial refresh fails (e.g., encrypted connections with an incorrect key), Rook logs a warning and starts with an empty registry. Connections can be re-created or the server restarted once the correct key is available.

### Provider Management Dashboard

The Rook dashboard provides a web UI for managing provider connections at `http://localhost:3773/providers` (or your configured host/port).

**Features:**

- View all configured providers with status, latency, and priority
- Add new providers via dialog form (supports Ollama Cloud initially)
- Test provider connections before saving
- Configure advanced settings: max concurrent requests, default model, custom base URL
- View provider quotes and pricing information

**Adding a provider via UI:**

1. Navigate to `/providers` in the dashboard
2. Click "Add Provider"
3. Fill in the required fields:
    - **Name**: Descriptive name (e.g., "Ollama Production")
    - **API Key**: Your provider API key (from provider's dashboard)
    - **Base URL**: Provider endpoint (default provided)
    - **Priority**: Lower numbers = higher priority (0-255)
    - **Active**: Toggle to enable/disable without deletion
4. Optionally expand "Advanced Configuration" to set:
    - Max concurrent requests
    - Default model ID
5. Click "Test Connection" to verify credentials (optional)
6. Click "Save"

The provider will appear in the list immediately and be available for routing.

**Supported providers:**

- Ollama Cloud (API Key) — ✅ Implemented
- OpenAI (API Key / OAuth) — ✅ Implemented (streaming)
- Azure OpenAI (API Key / OAuth) — ✅ Implemented
- Anthropic (API Key / OAuth) — planned
- Gemini (API Key / OAuth) — planned
- Ollama Local (no auth) — ✅ Implemented

**Multi-account support:**

You can add multiple connections for the same provider kind (e.g., "OpenAI Production" and "OpenAI Backup" with different API keys). Each connection gets a unique runtime ID and can have different priority, models, and configuration.

### Supported Provider Kinds

| Kind                | Auth required          | base_url default                   |
|---------------------|------------------------|------------------------------------|
| `openai`            | API key or OAuth token | `https://api.openai.com`           |
| `azure-openai`      | API key or OAuth token | Azure resource endpoint (required) |
| `anthropic`         | API key or OAuth token | `https://api.anthropic.com`        |
| `ollama`            | None (local)           | `http://localhost:11434`           |
| `ollama-cloud`      | API key (Bearer)       | `https://ollama.com`               |
| `gemini`            | API key or OAuth token | (uses Google's API)                |
| `groq`              | API key or OAuth token | (uses Groq's API)                  |
| `openai-compatible` | API key (Bearer)       | none — `base_url` is required      |

## Routing Strategies

### `priority` (default)

Providers are tried in priority order. First available provider that supports the model is used.

### `round-robin`

Providers are rotated in round-robin order (among available providers that support the model).

## Full Example

```toml
[server]
host = "0.0.0.0"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 600

[database]
db_path = "~/.cortex/rook/rook.db"

[provider_crud]
enabled = true
```

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:b53861a90dd6170ecc5ffb4f4c91b01dbd201549d304efe5626797a483212d4f -->

> Providers are added via the CRUD API after Rook starts:
> ```bash
> curl -X POST http://localhost:3773/api/providers \
>   -H "Content-Type: application/json" \
>   -d '{
>     "name": "openai-primary",
>     "providerKind": "openai",
>     "providerRuntimeId": "openai-primary",
>     "authType": "api_key",
>     "credentials": { "apiKey": "${OPENAI_API_KEY}" },
>     "isActive": true,
>     "priority": 1,
>     "config": {
>       "maxConcurrent": 5,
>       "quotaWindowThresholds": { "warning": 0.7, "error": 0.9 }
>     }
>   }'
> ```

<!-- /coderabbit-ai-generated:v1 -->

## Validation

Rook validates config on startup:

- `db_path` must be writable (directory must exist; file is created on first write)
- If `provider_crud.enabled = true`, `ENCRYPTION_PASSPHRASE` and `ENCRYPTION_SALT` must be set
- `API_KEY_HASH_SECRET` must contain at least 32 bytes when set; Rook rejects shorter values during startup. Production deployments should set it using cryptographically secure random bytes.

There is no minimum provider requirement at startup — the registry starts empty and is populated from the database via `refresh_registry()`. If no connections exist in the database, Rook will return 503 for all routing requests until connections are added via the CRUD API.

## E2E Testing

### Prerequisites

1. Build the Docker image with the current code:
   ```bash
   docker build -f Dockerfile.dev -t rook:e2e .
   ```

2. Create a test config with API key management enabled:
   ```toml
   # dev/test-configs/rook-e2e.toml
   [server]
   host = "0.0.0.0"
   port = 3773

   [routing]
   strategy = "priority"

   [cache]
   enabled = true
   ttl_secs = 300

   [database]
   db_path = "/tmp/rook-e2e.db"

   [auth.api_keys]
   enabled = true
   allow_env_fallback = false  # Explicitly disabled by default
   ```

3. Start the container and seed the admin password:
   ```bash
   docker run -d --name rook-e2e \
     -p 3773:3773 \
     -v $(pwd)/dev/test-configs/rook-e2e.toml:/app/rook.toml:ro \
     -e ROOK_CONFIG=/app/rook.toml \
     -e API_KEY_HASH_SECRET="$(openssl rand -hex 32)" \
     rook:e2e

   # Seed admin password
   docker exec -e ROOK_SEED_PASSWORD=admin123 rook-e2e rook seed-admin

   # Test health
   curl http://localhost:3773/health
   ```

4. Run E2E tests:
   ```bash
   cd apps/rook
   pnpm playwright test e2e/api-keys.spec.ts
   ```

### Quick E2E Test Script

```bash
./dev/e2e/run-api-keys-e2e.sh --test
```

See `dev/e2e/run-api-keys-e2e.sh` for the full script.

### Codex account linking (local only)

Rook uses an OpenAI OAuth client ID whose registered loopback callback is
`http://127.0.0.1:1455/auth/callback`. The public Codex CLI client ID currently
uses this callback. OpenAI rejects other ports or paths for that client. The
callback listener is separate from Rook's main listener and runs only while one
login attempt is pending. A custom client ID must have this exact redirect URI
registered. Rook uses the public Codex CLI client ID by default, so no separate
OAuth app registration is required for the default.

Run Rook as an unprivileged Unix user. On local Unix hosts with
`server.host = "127.0.0.1"` and an available encryption key manager, Codex
account linking is enabled automatically. Rook creates a private `codex-state`
directory (`0700`) next to `database.db_path` and reuses the
`ENCRYPTION_PASSPHRASE` / `ENCRYPTION_SALT` key manager. If `provider_crud` is
disabled, configure `ROOK_CODEX_ENCRYPTION_PASSPHRASE` and
`ROOK_CODEX_ENCRYPTION_SALT` with a `[server.codex_accounts]` override. Linking
is not available on non-loopback hosts such as `0.0.0.0`.

For local installations, `rook init` creates `~/.cortex/rook` (`0700`), a
default `config.toml` if absent, and a private `.env` (`0600`) with randomly
generated values for any missing encryption keys without overwriting existing
configuration or secrets. Codex account linking is enabled automatically for
supported local installations.

Use `[server.codex_accounts]` only when you need to override the OAuth client ID
or state directory:

```toml
# rook-config: partial
[server]
host = "127.0.0.1"
port = 3773

[server.codex_accounts]
state_dir = "/absolute/path/to/rook-codex-state"
```

Set `client_id` only to override the default with an OAuth client that has the
exact loopback redirect URI above registered. The `enabled` field is accepted
for compatibility with existing configuration files, but it does not disable
local Codex account linking.

Omitting `[server.codex_accounts]` does not disable linking when the local
prerequisites above are met. Rook requires a Unix host and
`server.host = "127.0.0.1"`. During `POST /api/codex/login`, Rook binds
`127.0.0.1:1455`; if another process uses the port (for example, `codex login`),
Rook returns `CODEX_CALLBACK_BUSY` and does not start the attempt. The listener
accepts only `GET /auth/callback`. After a valid callback, it serves the
query-free result page for up to five seconds, then closes. Cancellation,
expiration, and shutdown also close the listener. Do not publish or reverse-proxy
either listener. Open the dashboard in a browser that shares Rook's loopback
network. Remote browsers and ordinary container port mappings are not supported.
The dashboard provider catalog also requires `[provider_crud] enabled = true`.
If you configure `[rate_limiting.ip_limits]`, use a positive
`requests_per_minute` so that the browser can reach the Rook dashboard API.

Rook allows one pending attempt per instance. An unused authorization expires
after five minutes. Rook stores up to 32 links, each with a generated local ID
and separate encrypted credentials. A record confirms a successful code exchange;
it does not assert a verified email, plan, or distinct identity at OpenAI. Rook
does not refresh tokens or check their current validity. Linked records survive
restarts. Pending attempts do not. The OAuth store does not read or migrate
existing Codex CLI profiles or Rook provider connections. Protect the state
directory and its backups.
