# ADR-0002: Sign in with ChatGPT for private self-hosted runtimes

- **Status:** Proposed — conditional. Not accepted until the open decisions
  below are resolved and a separately authorized manual provider acceptance
  exercise succeeds.
- **Date:** 2026-12-24
- **Scope:** Rook `chatgpt-siwc` provider (first private self-hosted vertical slice).

## Context

Rook 0.2.0 offers OpenAI Platform API keys and a separate, loopback-only
OpenAI Codex account integration. A Rook runtime that listens on `0.0.0.0`
inside a container cannot satisfy the Codex loopback boundary, and forwarding
that callback would not be a supported remote authentication method.

OpenAI documents Sign in with ChatGPT (SIWC) for open-source applications,
including a credential-transfer procedure for self-hosted VMs. The contract
values used here are the ones recorded in the specification (sources reviewed
by the specification author on 2026-12-24). This change did **not** re-fetch
OpenAI documentation or call any OpenAI endpoint; every endpoint value below
must be rechecked against the primary sources before the decision is accepted.

| Contract item | Value recorded in the specification |
|---|---|
| Authorization endpoint | `https://auth.openai.com/api/accounts/authorize` |
| Token endpoint | `https://auth.openai.com/api/accounts/oauth/token` |
| OIDC discovery | `https://auth.openai.com/.well-known/openid-configuration` |
| First-registration client | `client_id=dynamic_agent_client`, `agent_name_hint=Rook` |
| Returning sign-in (issued client) | issued `client_id`; `agent_name_hint` omitted; issuer, `sub` and client must match the selected registration |
| Sign-in button text | "Continue with ChatGPT" |
| Self-hosted VM limits | host-specific usage attribution and plan-access revocation are unavailable for transferred sessions |
| Resource | `https://api.openai.com/v1` |
| Scopes | `openid profile email offline_access resource.invoke chatgpt.tokens.use.direct` |
| PKCE | `S256` |
| Callback | `http://127.0.0.1:<port>/auth/callback`, loopback only |
| Models | `GET https://api.openai.com/v1/models`, `visibility == "list"`, `slug` |
| Inference | `POST https://api.openai.com/v1/responses`, `store:false`, `stream:true` |
| Revocation | `revocation_endpoint` discovered from OIDC metadata |

## Eligibility boundary

- **In scope:** one administrator running an open-source Rook instance on a
  private, self-hosted machine with their own ChatGPT account registrations.
- **Out of scope, requires separate confirmation from OpenAI:** any hosted,
  paid, commercial, multi-tenant or shared service; token pooling or
  marketplaces; serving unrelated third-party users.
- Private network reachability does not establish entitlement. Rook never
  retries, rotates accounts or changes billing identity to overcome an upstream
  policy, quota, credit or eligibility rejection.
- Fixture tests prove Rook's behavior against synthetic contracts only. They
  are **not** evidence that any real account, plan or workspace is eligible.
  No provider approval is claimed by this ADR.

## Decisions

### D1 — Distinct provider identity

`chatgpt-siwc` is a dedicated provider, separate from `openai` (API key) and
`openai-codex` (unchanged). Each registration routes as runtime provider
`chatgpt-siwc:<registration-uuid>`. The `chatgpt-siwc:` namespace is reserved:
it is not accepted through generic provider CRUD and the provider is not added
to `PROVIDER_DESCRIPTORS`, because generic descriptors are creatable with API
keys. Its static facts (endpoints, scopes, identifiers) live in
`rook_core::siwc` as the single declarative source.

### D2 — Route isolation: exclusive pin

A `chatgpt-siwc:*` provider is eligible only when the authenticated API key's
`allowed_providers` is **exactly** that one provider ID. Consequences:

- Unrestricted keys and keys that allow several providers never reach SIWC.
- A pinned key cannot fall back to an API key, another ChatGPT registration,
  or Codex: no other provider is eligible for it.
- Combos cannot contain SIWC steps (combos are failover pools).
- The rule is one domain predicate (`ApiKeyRestrictions::permits_provider`)
  applied at every existing allowlist checkpoint.

### D3 — Request contract preflight

In VS-1, SIWC is reachable only through the authenticated `POST /v1/responses`
surface. Requests whose Rook-assigned origin is not `responses` (Chat
Completions, Anthropic Messages, combos) are rejected before dispatch; SIWC is
never added to Chat Completions or to any generic failover pool.

SIWC accepts text-only, stateless requests. Tools, tool choice, images,
`temperature` and `max_output_tokens` are rejected with `invalid_request`
before any upstream I/O. Rook-level `instructions`/system/developer text is
mapped to Responses `developer` input items. Only `model`, `input`, `store:false`
and `stream:true` are sent. Success requires `response.completed`;
`response.incomplete`, `response.failed`, `error`, `[DONE]` without completion
and transport EOF are distinct failures. A started request is never resent.

### D4 — Credential ownership and transfer

- **Host identity.** Each installation creates a stable `urn:uuid:<v4>` host
  identifier once, in its own private file (`host-id`), separate from
  registrations. The remote runtime must create its host ID independently
  at opt-in startup (or manually with `rook auth siwc host-id`) before any
  import; import refuses to run until it
  exists and never writes, replaces or derives it from the bundle. Creation is
  an exclusive (`O_CREAT|O_EXCL`), no-follow, owner-only create followed by
  file and directory fsync. Any existing invalid `host-id` (including an empty
  file left by a crash during that create) blocks SIWC and is never replaced or
  deleted automatically: zero bytes does not prove the ID was never used.
  Recovery is an explicit operator action (see `docs/rook/deployment.md`).
- **Local authorization uses the local host ID.** Following the official
  self-hosted VM procedure, the local CLI authorizes with its **own**
  installation host ID as `ext_agent_host_id`. The bundle records that value as
  non-authoritative metadata (`authorized_host_id`). A difference between the
  local and remote host IDs is expected and is **not** a reason to reject a
  valid transferred registration.
- **Returning sign-in (FR-004).** Reauthorizing an existing registration uses
  its issued `client_id`, omits `agent_name_hint`, and accepts the result only
  when the verified issuer, `sub` and issued client equal the selected
  registration's; a mismatch changes nothing. This is implemented for the local
  CLI (`rook auth siwc login --account <id>`).
- **Subsequent authorization on the runtime.** Later reauthorization of a
  transferred registration is performed with the runtime's VM host ID, as the
  official guide describes. Rook never simulates a remote browser callback.
  Runtime-side reauthorization is **not implemented in VS-1** and remains an
  outstanding acceptance criterion: until it exists, a transferred
  registration whose refresh is rejected moves to `reauthorization_required`,
  stops dispatching, and keeps no usable token. The administrator recovers by
  disconnecting the unusable registration, performing a fresh local sign-in
  and transfer, and explicitly repinning the client API key to the new ID.
- **Local sign-in surface.** The CLI shows only static "Continue with ChatGPT"
  instructions and never prints the authorization URL. A browser opener
  receives only a single-use `http://127.0.0.1:<port>/auth/launch/<random>`
  URL; the loopback listener answers it once with a `302` (no-store,
  no-referrer) to the official authorization URL, so `state`, nonce, PKCE
  challenge and `id_token_hint` never appear in process arguments, terminal
  output or logs. If no browser can be opened, sign-in fails without state.
- **Transfer.** `rook auth siwc transfer --account <id> --to <[user@]host>`
  streams a versioned JSON bundle on stdin to the fixed command
  `ssh -T -o StrictHostKeyChecking=yes … -- <target> rook auth siwc import`.
  The destination is validated (`[user@]host` with letters, digits, `.`, `-`,
  `_`; no options, ports, paths or shell syntax) and passed after `--`; nothing
  user-supplied is interpolated into the remote command. SSH host-key
  verification is never relaxed; agent/X11/port forwarding, local commands and
  TTY allocation are disabled. The plaintext bundle exists only in process
  memory and the SSH channel; it never touches disk, command arguments,
  environment variables or logs. Remote stderr is discarded (it could echo
  bundle data); only static diagnostics are shown. The transfer has a 120 s
  wall-clock limit, services stdin and stdout concurrently and bounds stdout;
  on timeout, oversized or ambiguous output only the owned `ssh` child is
  killed and the outcome is unknown.
- **Guided connect.** `rook auth siwc connect --to <target> --expect-host-id
  <runtime-id>` prompts for explicit consent locally, creates a dedicated
  owner-only local key/store independent of normal configuration, and uses the
  existing sign-in flow or a ready local registration. Before transmitting the
  bundle, the same SSH importer connection must answer a bounded nonce and
  challenge handshake matching the independently created runtime host ID.
  The bundle header and final acknowledgement are bound to that challenge;
  mismatched, replayed, expired or malformed frames fail closed and the
  client never downgrades to a legacy transfer. An ambiguous transfer remains
  pending until the operator checks the exact remote registration ID and
  reconciles locally. The dashboard generates a validated command only and
  reports newly detected registrations without claiming a particular
  transfer succeeded. No remote login, new public callback or runtime lock
  bypass is introduced. Explicit legacy login/transfer remains available.
- **Offline maintenance (single owner).** The store's exclusive lock means
  every `rook auth siwc` command fails while a Rook server holds the same
  state directory; the lock is never bypassed. Import, host-ID creation and
  reconciliation run with the runtime stopped, using the same Rook version,
  configuration, encryption key and state volume (see
  `docs/rook/deployment.md`).
- **Import.** The runtime requires its pre-existing host ID, validates the
  bundle schema, issued client ID and required scopes, refuses to replace an
  existing registration (same registration ID, or same verified account and
  issued client), encrypts with the runtime key and commits atomically, then
  prints one confirmation line. Its own host ID is preserved unchanged.
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:134d3a71a7da90c143e44941e75a0939457a32a79cfe3b3e2cd604461b547089 -->

- **Single refresh owner.** Before sending, the local registration is
  persisted as `transfer_pending` and stops refreshing. On confirmed import it
  is deleted locally without remote revocation. On confirmed rejection it
  returns to `ready`. Confirmation is exactly one nonblank stdout line
  `rook-siwc-import: imported <same registration ID>` with exit status 0;
  rejection is exactly one nonblank stdout line
  `rook-siwc-import: rejected <code>` with exit status 3. If SSH cannot start, the CLI also reports rejection: no bundle
  was sent, the registration returns to `ready`, and `resolve-transfer` does
  not apply. Once SSH starts, an ambiguous result (other or extra nonblank output,
  a different ID, timeout, signal, or SSH failure) leaves the registration
  `transfer_pending` (reported as "transfer outcome unknown") until the
  administrator checks the destination with `rook auth siwc list` and
  reconciles explicitly with
  `rook auth siwc resolve-transfer --account <id> --imported|--not-imported`.

<!-- /coderabbit-ai-generated:v1 -->

### D5 — Protected storage

Credentials are encrypted with Rook's existing AES-256-GCM `KeyManager`, keyed
from `ROOK_SIWC_ENCRYPTION_PASSPHRASE`/`ROOK_SIWC_ENCRYPTION_SALT`, or the
provider CRUD key when those are unset. No key means SIWC is unavailable; there
is no plaintext mode. The key is never stored in the state directory. State
lives in an owner-only (`0700`) directory with `0600` files, atomic
rename-based writes and an exclusive process lock: one credential-owning
runtime process per state directory until cross-process coordination exists.

### D6 — Refresh and revocation

Refresh is serialized per registration, re-reads persisted state under the
lock, persists rotated tokens atomically before use, and moves the registration
to `reauthorization_required` on rejection without reusing the old refresh
token. Disconnect stops dispatch first, attempts revocation of the renewable
session (refresh token) at the OIDC-discovered endpoint (HTTPS,
`auth.openai.com` issuer host only, bounded retries on 5xx/429/transport
errors), and clears local credentials **either way**. It reports
`disconnected` when the endpoint confirmed revocation and
`revocation_unconfirmed` otherwise. Revocation is attempted only after the
revocation tombstone has been persisted: if that write fails, the disconnect
is reported as failed, nothing is revoked, dispatch stays stopped in memory
and the administrative enable/disable actions cannot undo it; retrying after
storage recovers completes it while this process is running. Rook cannot
make state durable on a failing disk: if the atomic rename succeeded before
directory fsync failed, a restart may load either the previous record or the
new `revocation_unconfirmed` tombstone. The latter discards local credentials
on load, so Rook cannot then retry upstream revocation. After a restart,
inspect the actual registration state before use; if the previous record
returned, retry disconnect after storage recovers. If the tombstone returned,
review connected apps in ChatGPT. In either case revocation was not confirmed.

This is renewable-session revocation only. The official self-hosted VM guide
states that host-specific usage attribution and plan-access revocation are
unavailable for transferred sessions; Rook never offers, implies or claims
host-specific revocation or per-host usage attribution in its CLI, API, UI or
documentation.

## Capability matrix (VS-1)

| Capability | VS-1 |
|---|---|
| Streamed text through authenticated `/v1/responses` (upstream always streamed) | Supported |
| Chat Completions, Anthropic Messages, combos, generic failover | Not available (rejected before dispatch) |
| Account-specific model discovery | Supported |
| Multiple isolated registrations, exclusive pinning | Supported |
| Tools, images, files, audio, hosted tools, remote MCP | Rejected before dispatch |
| `previous_response_id`, conversations, background, `store:true` | Rejected (existing Responses rules) |
| `temperature`, `max_output_tokens` | Rejected before dispatch |
| Monetary cost bound | Unavailable; spending-budget keys fail closed |
| Cross-process refresh coordination | Not supported (single owner, VS-2) |
| Returning sign-in on the local CLI (issued client, identity check) | Supported |
| Runtime-side reauthorization with the VM host ID | Outstanding (not in VS-1); `reauthorization_required` fails closed |
| Renewable-session revocation (OIDC endpoint) | Supported; confirmed vs unconfirmed reported |
| Host-specific usage attribution or plan-access revocation | Unavailable for transferred sessions (per OpenAI); never offered |
| Remote browser callback on the runtime | Never |

## Threat model summary

| Threat | Control |
|---|---|
| Token disclosure via logs, APIs, UI, errors | Redacted `Debug`; management DTOs carry no token fields; canary tests |
| Callback hijack or CSRF on login | `127.0.0.1` listener, exact redirect URI, random `state`, nonce, PKCE |
| Forged ID token | JWKS signature, issuer, audience, expiry, nonce, subject validation |
| Credentials sent to another host | Fixed official HTTPS endpoints; test overrides only for loopback |
| Bundle interception or wrong destination | SSH with strict host-key checking; explicit administrator-chosen target; runtime host ID pre-created and preserved |
| Duplicate refresh owners | `transfer_pending` state, no automatic resume after ambiguous transfer |
| Account confusion | Registration UUID, issued client ID and verified `sub` are immutable |
| Billing-identity escalation | Exclusive pin, no fallback, no API-key path; API keys naming a SIWC provider together with any other provider, or naming an unregistered SIWC provider, are rejected (never narrowed to a pin or widened to unrestricted) |
| Secret exposure while signing in | No URL output; opener receives only a single-use loopback launch URL |
| SSH option or command injection | Validated `[user@]host`, `--` separator, fixed remote command, bundle on stdin only |
| Hung or hostile transfer channel | Wall-clock limit, bounded stdout, stderr discarded, owned child killed, outcome unknown |
| Plaintext at rest | Required encryption key, owner-only files |

## Open decisions (block acceptance)

1. Recheck the current self-hosted VM documentation for the exact runtime-side
   reauthorization procedure that uses the VM host ID (deferred past VS-1) and
   whether the runtime must perform any additional activation step.
2. Confirm the exact callback location of the issued `client_id`.
3. Confirm the current list of parameters supported by the SIWC Responses
   preview (D3 errs on the side of rejection).
4. Confirm the current revocation request shape and the issuer host boundary.
5. Implement and verify runtime-side reauthorization (FR-004 on the runtime);
   until then FR-004 is only partially satisfied and VS-1 is not complete.

## Consequences

- Administrators must create a dedicated API key restricted to exactly one
  SIWC registration to use it.
- No usage balance is displayed; only Rook-measured usage plus a link to
  ChatGPT usage settings.
- Real eligibility stays unverified until a separately authorized manual
  acceptance exercise (sign-in, model list, one streamed request, refresh,
  disconnect) succeeds.
