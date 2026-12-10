# Huginn Architecture

Technical deep-dive into Huginn's internal design and component interactions.

For a visual overview of how Huginn fits within the full Cortex monorepo, see the
[interactive architecture diagrams](../architecture/). The [Huginn internals diagram](../architecture/huginn-architecture.html)
zooms into the agent loop, plugin system, tools, and sessions covered below.

## Crate Structure

Huginn follows a layered architecture with clear separation between domain contracts, application logic, runtime implementations, and presentation:

```
crates/huginn/
├── core/                    # Domain layer — product contracts only
│   ├── src/kernel.rs        # Plugin system, Supervisor, lifecycle
│   ├── src/providers.rs     # ModelProvider trait
│   └── src/connections.rs   # Connection abstractions
│
├── application/             # Application layer — composition logic
│   ├── src/composition.rs   # Plugin composition
│   ├── src/loop_engine.rs   # Agent loop implementation
│   ├── src/instructions.rs  # Instruction management
│   └── src/connections.rs   # Connection access
│
├── runtime/                 # Infrastructure — concrete implementations
│   ├── src/mcp.rs           # MCP client (Model Context Protocol)
│   ├── src/tools.rs         # Tool registry and native tools
│   ├── src/sessions.rs      # SQLite session store
│   ├── src/providers.rs     # Provider implementations (OpenAI, Anthropic, etc.)
│   └── src/composition.rs   # Production composition
│
├── presentation/            # Presentation layer — UI adapters
│   ├── src/terminal.rs     # Ratatui TUI implementation
│   ├── src/approval.rs     # Approval prompt handling
│   └── src/completion.rs   # Completion/suggestion UI
│
├── plugin-api/              # Plugin API definitions (public interface)
│   └── src/v1/
│
└── reference-extension/    # Reference plugin implementation

apps/huginn/                # Binary crate (CLI entry point)
```

## Plugin System

Huginn uses a **dependency-injection plugin system** based on the `Supervisor` pattern.

### Core Concepts

#### ServiceId

Services are identified by a versioned name:

```rust
ServiceId::new("agent:loop", 1)  // "agent:loop@1"
```

#### Manifest

Each plugin declares what it provides and requires:

```rust
pub struct Manifest {
    pub id: String,              // Unique plugin identifier
    pub provides: Vec<ServiceId>, // Services this plugin offers
    pub requires: Vec<ServiceId>, // Services this plugin needs
}
```

#### Plugin Trait

```rust
#[async_trait]
pub trait Plugin: Send + Sync {
    fn manifest(&self) -> Manifest;
    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()>;
    async fn deactivate(&mut self) -> Result<()> {
        Ok(())
    }
    fn supports_drain(&self) -> bool {
        false
    }
    async fn drain(&mut self) -> Result<()> {
        Ok(())
    }
    async fn resume(&mut self) -> Result<()> {
        Ok(())
    }
}
```

`deactivate` is optional: it has a default implementation that succeeds, so a
plugin only implements it when it needs cleanup work.
`supports_drain` defaults to `false`; `drain` and `resume` default to success.
Plugins that support drain must override the capability method and coordinate
their admission hooks with the supervisor.

This is a shortened excerpt of the contract. Consult
[`kernel.rs`](../../crates/huginn/core/src/kernel.rs) for the complete API.

### Supervisor

The `Supervisor` manages plugin lifecycle:

| Method                                              | Purpose                                                                                                            |
|-----------------------------------------------------|--------------------------------------------------------------------------------------------------------------------|
| `register(plugin)`                                  | Add a plugin to the system                                                                                         |
| `start()`                                           | Activate plugins in dependency order                                                                               |
| `resolve::<T>(id)`                                  | Get a registered service                                                                                           |
| `remove(id)`                                        | Unload a plugin and dependents                                                                                     |
| `shutdown()`                                        | Shut down all plugins                                                                                              |
| `diagnostics()`                                     | Inspect plugin state and activation errors                                                                         |
| `provider_of(service)`                              | Read the owning plugin and generation                                                                              |
| `dependents_of(service)`                            | Read active plugins that require the service                                                                       |
| `service_handle::<T>(service)`                      | Create a generation-bound handle that can issue cooperative leases                                                 |
| `service_slot_handle::<T>(service)`                 | Create a dynamic handle that resolves the current provider on each `acquire()`                                     |
| `resolve_lease::<T>(service)`                       | Resolve and acquire one cooperative lease                                                                          |
| `substitute(service, alternative, policy, timeout)` | Replace a provider with bounded drain and rollback; a post-commit finalization error leaves the alternative active |

The methods are asynchronous where lifecycle work requires it. See
[`kernel.rs`](../../crates/huginn/core/src/kernel.rs) for exact signatures.

### Provider substitution, draining, and leases

`ServiceSlotHandle<T>` retains the global table and a `ServiceId`, not the provider.
Each `acquire()` resolves the current value and its gate and increases the
lease counter under the same synchronization. `Supervisor::substitute` stages the
alternative, drains dependents, and publishes all affected slots in a single
critical section; readers never observe a partial generation.

The alternative must retain all services published by the current
provider. It can publish additional services only if no other registered
plugin declares those IDs. `RequireFullDrain` rejects the request before
closing admission if any dependent does not declare drain support.
`ReportUndrained` records those IDs and still waits for active leases. A
precommit failure or deadline expiration restores the previous slots, reopens their
gates, and resumes the dependents whose draining was attempted. The timeout does not cancel
valid operations represented by leases.

If the substitution future is cancelled before commit, the supervisor reopens the
previous gates and schedules cleanup of the alternative and resumption of attempted
dependents in the current runtime. After commit, finalization runs inline, not in a
background task. Dropping the future at that point leaves the alternative active,
can interrupt retired-plugin cleanup or dependent resumption, and prevents recording
the substitution diagnostic. Do not cancel the future after publication.

`Supervisor::substitute` can return `Err` after commit when retired-provider
deactivation or dependent resumption fails. The alternative remains active. Check
`provider_of(service)` and the corresponding entry in `substitution_diagnostics()`;
do not treat this error as a rollback. When the `Supervisor` is dropped, the kernel
revokes its gates and clears its slots, so retained handles cannot acquire new leases.
The lifecycle order places the alternative after its required providers and before
its existing dependents. The supervisor rejects a substitution when no position
satisfies both constraints.

### Production loop rebind

`huginn_application::composition::build` and the native builders of
`huginn_runtime::composition` publish `LeasedAgentLoop` via the
`leased_loop_plugin` factory and the private `LeasedLoopPlugin` plugin. The plugin's
concrete type remains private. The adapter keeps dynamic handles to `ModelService` and
`SessionsService`, not `Arc`s of those providers. Before mutating the session, emitting
events, loading skills, or calling model/store, each `run` and `compact` obtains
admission and both leases. It retains them for the entire operation, so
all `save` calls use the same store. If the second lease fails, RAII
releases the first without producing effects. `drain` closes admission and waits for
active operations; new operations fail before producing effects. `resume`
reopens admission after an abort or commit.

The legacy API remains compatible: `StandardLoop` keeps its six public
fields, signatures, and struct literals; `LoopPlugin(pub LoopConfig)` is unchanged. Direct
use of `StandardLoop` or `LoopPlugin` publishes the static loop and does not
obtain a dynamic rebind guarantee. The guarantee applies to the
production builders that register `LeasedLoopPlugin` via `leased_loop_plugin`.

### Readiness and persistence limits

`apps/huginn/src/main.rs` retains `ServiceSlotHandle<ModelService>` and
re-acquires the slot for doctor, initial readiness, and each CLI prompt, and for the
readiness callback and each TUI prompt. It does not retain an `Arc<ModelProvider>` or
a captured readiness boolean. If `acquire()` fails, readiness fails
closed. CLI/TUI subprocess tests cover normal behavior; they do not
test in-process substitution.

The lease contract is cooperative. `resolve() -> Arc<T>` remains available for
compatibility, but an `Arc` retained outside a lease and detached work
remain outside the guarantee. `SqliteSessions::lease`, `load`, and `list` remain
direct calls to `SqliteSessions`, outside `SessionsService`. Substitution does not
transfer leases or migrate state between stores; there is no schema
change or migration.

### Plugin States

```
Discovered → Blocked → Active
                ↓
             Failed
                ↓
            Unloaded
```

### Plugin Context

During activation, plugins receive a `PluginContext` that allows them to:

```rust
// Register a service
ctx.provide::<MyService>(service_id, value)?;

// Resolve a dependency
let dep = ctx.resolve::<OtherService>(&required_id)?;

// Create a dynamic handle for a service declared in `requires`
let current_provider = ctx.service_slot_handle::<MyService>(&my_service_required_id)?;

// Track async tasks for cleanup
ctx.own_task(task_handle);

// Register resources for cleanup on failure
ctx.own_resource(resource);
```

## Core Traits

### ModelProvider

The model contract streams text, tool calls and usage. Routers can pin one model
identity for the duration of a turn:

```rust
#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn is_configured(&self) -> bool;
    async fn pin_turn(&self, cancel: CancellationToken)
        -> Result<Option<Arc<dyn ModelProvider>>>;
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>>;
}
```

The default `is_configured` and `pin_turn` implementations are omitted here.
See [`core/src/lib.rs`](../../crates/huginn/core/src/lib.rs) for the full contract.

### Tool and ToolRegistry

Tools separate preparation from execution so the host can approve effects before
execution. The registry exposes definitions and lookup; plugin lifecycle owns
registration:

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;
    async fn prepare(&self, call: &ToolCall, ctx: &ToolContext)
        -> Result<PreparedAction>;
    async fn execute(&self, action: PreparedAction, ctx: &ToolContext)
        -> Result<String>;
}

pub trait ToolRegistry: Send + Sync {
    fn definitions(&self) -> Vec<ToolDefinition>;
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>>;
}
```

### Tool registration port

`huginn-core::tools` defines the `ToolRegistration` port and the
`ToolRegistrationService` service, re-exported by `huginn-plugin-api::v1::tools`.
`RegistryPlugin` adds `agent:tool-registration@1` without replacing its
previous services or changing their types. The adapter delegates to the same runtime
registry and reuses its leases, commit-time publication, and per-generation revocation.
Core and plugin-api do not depend on runtime and do not contain tool I/O.
The port does not modify `HostPolicy`, approvals, or the restrict-only hooks.

### Tool hooks

The [`huginn-guards` path and shell library](guardrails.md) offers explicit
checks. The CLI root loads a snapshot from `session.workspace` and selects
the protected builder for run/chat/resume, before branching to line mode or TUI.

`huginn-core::hooks::ToolHooks` is a generation-owned registry published as
`agent:tool-hooks@1`. The loop asks it about every tool call before
`prepare`. A `Block` verdict, or a failing hook, ends the call with an error and
no approval prompt. Hooks have no verdict that grants authorization ([ADR-0016](adr/0016-restrict-only-tool-hooks.md)).
The experimental WASM adapter implements only `before`; explicitly selected
components receive the tool name and JSON arguments, with no host imports or
workspace, result, or approval context. The supervisor revokes each registration
with its plugin generation.

### SessionStore

Persistent session management:

```rust
#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn save(&self, session: &Session) -> Result<()>;
    async fn create(&self, session: &Session) -> Result<()>;
    async fn load(&self, id: &str) -> Result<Session>;
    async fn list(&self) -> Result<Vec<SessionInfo>>;
}
```

`save` may update an existing snapshot; `create` is insert-only and must fail
instead of replacing an existing session ID. The default port implementation
fails closed when an adapter does not support creation. `huginn branch <id>`
acquires the cross-process lease before loading the source, then creates a new
snapshot only from a complete, non-interrupted head with valid tool-call/result
pairs. The source remains unchanged; a branch records `parent_id` and
`forked_at_turn` (the one-based completed-turn ordinal) and does not rerun effects.
With `--turn N`, the host aligns complete message boundaries with `TurnFinished`
events and truncates both histories at the selected point. A summary that covers
excluded messages is discarded; ambiguous event histories fail closed.

SQLite session format version 2 reads version 1 records with absent lineage
fields and advances the version marker in one transaction. Unknown future
versions fail closed. Version 1 binaries reject a version 2 database, so
downgrade after migration is unsupported ([ADR-0019](adr/0019-session-branch-snapshots.md)).

### AgentLoop

The host provides the prompt, approval policy, event sink and cancellation token:

```rust
#[async_trait]
pub trait AgentLoop: Send + Sync {
    fn capabilities(&self) -> AgentLoopCapabilities {
        AgentLoopCapabilities::default()
    }

    async fn run(
        &self,
        session: &mut Session,
        prompt: String,
        approvals: &dyn ApprovalPolicy,
        events: &dyn EventSink,
        cancellation: CancellationToken,
    ) -> Result<()>;
}
```

`AgentLoopCapabilities` declares `compaction` and `skill_commands` support for the
implementation's configuration. Both default to `false`; discovery performs no I/O or
provider acquisition and does not grant authorization or promise readiness. Wrappers
forward the declaration. The host and conformance suite read the same contract.
`AgentLoop` also provides default `compact` (unsupported error) and `skill_commands`
(empty list) methods; their behavior is unchanged. See the core API for exact signatures. Turns and supported manual compaction share process-local
`SessionOperation` admission: capacity one per exact session ID, with immediate
rejection and no waiting queue. The permit covers host access through final
persistence across loop instances. Different sessions remain independent; callers
must reload or reuse the completed snapshot before retrying. Cross-process leases
are unchanged.

### Live steering and queued follow-ups

The host owns separate bounded mailboxes for active-turn steering and follow-up
prompts. Steering is appended at a loop boundary and recorded as `Event::Steered`;
an arrival during a final model response triggers another request within the same
turn. The host closes the steering window when the operation ends and restores any
message that missed the final step to the composer, so it cannot leak into a later
turn.

The TUI accepts text-only follow-ups with `Alt+Enter` while work is active. Each
message is limited to 4096 bytes, and each mailbox holds at most 8 pending
messages. After successful completion, the host runs queued follow-ups in FIFO
order as separate normal turns. Cancellation or failure restores undelivered text
to the composer; pending queue state is not persisted and is lost on abrupt
process exit. Follow-ups do not grant permissions or bypass `HostPolicy`.

### Context-overflow recovery

The inference adapter classifies only a structured nested `error.code` or
`error.type` equal to `context_length_exceeded`. Non-2xx response bodies are read
up to 16 KiB for this check; raw provider bodies are never placed in errors or
events. Unknown codes and unstructured provider errors keep their existing error
handling. An OpenAI-compatible endpoint may omit this code; Huginn does not infer
overflow from error-message text.

When a model request returns `AgentError::ContextOverflow`, `StandardLoop` may
summarize one safe prefix before the active turn. It verifies tool-call/result
pairs, preserves the active prompt and current-turn effects, rebuilds context,
and retries only that inference step once. It does not restart the turn or replay
tools/approvals. No safe prefix, compaction failure/cancellation, or a second
overflow ends the operation with an error; original messages remain in session
history.

An implementation is replaceable only if it is certifiable. The clauses it must satisfy,
the case that proves each one, and the contract gaps that remain are in
[Agent loop conformance](agent-loop-conformance.md). Certify a loop with
`cargo test -p huginn-conformance`.

## Native Tools

Built-in tools registered by the Huginn runtime:

| Tool           | Description                                                                                 | Module                      |
|----------------|---------------------------------------------------------------------------------------------|-----------------------------|
| `list_files`   | List workspace files                                                                        | `runtime/src/tools.rs`      |
| `find_files`   | Match sorted, workspace-relative paths with a bounded glob                                  | `runtime/src/tools.rs`      |
| `read_file`    | Read a UTF-8 file                                                                           | `runtime/src/tools.rs`      |
| `search_files` | Search literal text by default; optional `regex` mode enables regular expressions           | `runtime/src/tools.rs`      |
| `git_review`   | Review staged and unstaged changes to one repository-relative UTF-8 file                    | `runtime/src/git_review.rs` |
| `write_file`   | Create or replace a file; requires approval                                                 | `runtime/src/tools.rs`      |
| `edit_file`    | Apply a reviewed text replacement; requires approval                                        | `runtime/src/tools.rs`      |
| `shell`        | Run a POSIX shell command; requires approval and uses mandatory Seatbelt isolation on macOS | `runtime/src/tools.rs`      |

`find_files` accepts a relative glob of at most 1024 bytes and an optional
workspace-contained starting path. It returns at most 100 results and inherits
the workspace walker's directory exclusions, symlink rejection, cancellation,
and 20,000-entry cap. It does not interpret `.gitignore` files.

Use `git_review` after an approved edit to see separate HEAD-to-index and
index-to-working-tree comparisons. The tool compares file contents directly and
does not run Git filters, diff drivers, or hooks. It uses system Git (`/usr/bin/git`) with a private metadata snapshot and leaves the repository
untouched. It supports SHA-1 checkouts with a local `.git` directory at the
workspace root. Oversized diffs are labeled as omitted, and the snapshot is
limited to 128 MiB and 20,000 metadata entry operations.

## MCP Integration

Huginn supports **Model Context Protocol (MCP)** servers as tool sources:

A server definition includes a command, arguments, explicit environment values,
and optional mappings from host variable names. See the configuration schema
and examples in [`mcp.rs`](../../crates/huginn/runtime/src/mcp.rs); server
configuration must not be confused with an approval or sandbox boundary.

### `run_shell` isolation on macOS

The runtime builds a deny-by-default SBPL profile and invokes the command with
the absolute `/usr/bin/sandbox-exec` path. The profile permits the canonical
workspace and the minimum runtime rules observed to start the shell. It denies
network and socket operations. The shell and its descendants inherit the
profile. A missing launcher or profile error prevents execution; Huginn does
not retry without isolation. Approval remains an independent authorization
control: `Deny` blocks the operation and `Allow once` does not alter the
profile. No persistent grants or sandbox opt-out are provided.

Seatbelt covers only `run_shell` and descendants, not native tools or MCP.
Linux and Windows have no equivalent isolation claim from this feature. Apple
deprecates `sandbox-exec` and its private `dyld-support.sb` import; availability
and behavior can change. Compatibility is established only for versions tested
by the blocking CI job. Shell commands that require network access or paths
outside the workspace may fail.

### MCP Client Lifecycle

1. Parse server configs from `huginn.toml`
2. Spawn each server as a child process
3. Initialize MCP handshake
4. Discover tools via `tools/list`
5. Register tools in the registry
6. Monitor for tool availability
7. Clean shutdown on exit

## Event System

The agent emits structured events during execution:

```rust
pub enum Event {
    TurnStarted { session_id: String },
    Text { text: String },
    ToolStarted { call: ToolCall },
    ApprovalRequested { request: ApprovalRequest },
    ApprovalResolved { id: String, approved: bool },
    ToolFinished { id: String, output: String, is_error: bool },
    Usage { input_tokens: u64, output_tokens: u64 },
    Compacted { through: usize },
    TurnFinished,
    Error { turn: TurnId, message: String },
}
```

The excerpt above omits other turn/step identity fields and newer event variants;
`huginn_core::Event` is the complete schema. `Error::turn` is serde-defaulted, so
identity-less historical errors still load as `TurnId::UNKNOWN` (zero). New loop
failures and turn warnings carry the allocated turn; diagnostics outside a turn use
unknown. This is an additive persisted schema change, not a new turn-allocation path.

### Event Flow

```
User Input → AgentLoop → Model → [ToolCall] → Approval → Execute → Response
                ↓
             Event::ToolStarted → Event::ToolFinished
                ↓
             Event::TurnFinished
```

## Approval System

Before executing actions that require authorization, the application asks the host policy:

```rust
#[async_trait]
pub trait ApprovalPolicy: Send + Sync {
    async fn approve(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision>;
}

pub enum ApprovalDecision {
    Reject,
    ApproveOnce,
    ApproveForSession,
}
```

### ApprovalRequest Actions

The `ApprovalRequest` contains an action identifier, preview and optional canonical
resource identity. Current native
mutations use `native.write_file` or `native.edit_file`; shell execution uses
`native.shell`; MCP calls identify the server and tool, for example
`mcp.github.search`. The host policy decides whether to prompt or honor an
explicit one-invocation grant. The policy passes its allowed decisions to the
presentation prompt; the presentation cannot add decisions. Current policy
offers `ApproveForSession` only for runtime-verified native `write_file` and
`edit_file` builtins with an exact canonical workspace path that is not sensitive
and a stable identity for the prepared workspace. The volatile grant matches only
the exact action, path and workspace identity. Runtime registration derives the
approval resource from the same opened workspace capability used to prepare the
operation, and rejects a replaced workspace before approval or execution. If a
platform cannot provide a stable identity, policy offers one-time approval but not
session approval. Workspace identity is runtime-only and omitted from serialized
approval history. Runtime registration overwrites tool-supplied resource and
provenance metadata; public plugin registration cannot receive native-builtin
provenance. Provenance is in-memory only and is omitted from serialized approval
history. Sensitive canonical resource identities remain
available to the live authorization flow but are omitted from serialized approval
history; non-sensitive canonical paths remain available for historical traces.
Approval previews are serialized only when the request has a resource explicitly
classified as non-sensitive. Requests without a resource remain compatible with
legacy deserialization and retain their preview in memory, but persistence omits that
preview because its sensitivity cannot be established. Sensitive resources and
their previews are also omitted; known non-sensitive resources and previews remain
available for historical traces.
Sensitive resources offer only `Reject` and `ApproveOnce`. Legacy action-only grants cannot authorize file mutations,
`native.shell` or any `mcp.` action; shell and MCP effects require fresh approval
for each invocation. There is no fixed
`FileWrite`/`BashCommand` enum in the core contract.

## Session Persistence

`SqliteSessions` persists session records and uses a separate cross-process
advisory lease while a conversation is active. The schema is versioned; see
[`runtime/src/sessions.rs`](../../crates/huginn/runtime/src/sessions.rs) and
ADR-0009 for storage and recovery contracts. The database schema is an internal
implementation detail, not a stable public API.

## Composition

The composition root is in `apps/huginn`; runtime builders assemble providers,
tools, sessions and instructions as lifecycle-managed capabilities. For example,
`huginn_runtime::composition::build_native` creates a supervisor for a configured
model, native tool registry, session store, loop configuration and tool timeout.
The builder that accepts connection access is
`build_native_with_connections`. See
[`runtime/src/composition.rs`](../../crates/huginn/runtime/src/composition.rs)
for the current signatures and plugin assembly.

## Provider Integration

The current runtime implements two inference adapter kinds:

| Adapter kind | Description                                   |
|--------------|-----------------------------------------------|
| `openai`     | OpenAI-compatible endpoint                    |
| `ollama`     | Local Ollama endpoint with local-model checks |

Anthropic, Google Gemini and Groq are not implemented as built-in Huginn
inference adapters in the current runtime. Provider connection workflows and
turn-scoped routing are documented in [providers.md](providers.md),
[connections.md](connections.md), and ADR-0014.

The CLI's current legacy configuration uses `HUGINN_BASE_URL`, `HUGINN_MODEL`,
and `HUGINN_API_KEY`; consult the [Huginn configuration guide](README.md) for
current setup details.

## Related Documentation

- [README](README.md) — Usage guide and quick start
- [providers.md](providers.md) — Provider configuration
- [connections.md](connections.md) — Connection management
- [authoring.md](authoring.md) — Plugin authoring guide
