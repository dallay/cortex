# Huginn implementation specification

## Crate boundaries

| Crate                        | Responsibility                                                                           |
|------------------------------|------------------------------------------------------------------------------------------|
| `huginn-core`                | Typed ports, events, session model and service composition kernel                        |
| `huginn-application`         | Standard loop, context/compaction, output policy and trusted host authorization          |
| `huginn-runtime`             | HTTP/SSE, native/MCP tool plugins, SQLite, filesystem instructions and adapter factories |
| `huginn-presentation`        | Replaceable presentation contract, Ratatui driver, UI state and scoped contributions     |
| `huginn-plugin-api`          | Versioned author-facing contribution contract with no terminal dependencies              |
| `huginn-reference-extension` | Separately authored example extension composed statically by the CLI                     |
| `huginn`                     | Configuration, composition root, terminal approvals and CLI                              |

The application depends only on core ports and general-purpose libraries; runtime adapters depend inward. The CLI composes the application, runtime and presentation. None depends on Rook. [ADR-0012](adr/0012-hexagonal-application-and-plugin-lifecycle.md) records the enforced boundaries and lifecycle rules.
Ports use async traits and typed errors. ModelProvider yields a stream of deltas;
AgentLoop accepts a session, prompt, approval policy, event sink and cancellation
token. The standard loop is registered through LoopService, so another native
implementation can replace it without changing the supervisor.

> **Naming note (2026-10-10):** Crate names in this table are the canonical
> Huginn names. The previous `agent-core` / `agent-runtime` / `cortex-agent`
> crates are the same code under their new names; see
> [ADR-0011](adr/0011-huginn-product-naming.md).

## Ratatui-first interactive frontend contract (ADR-0010)

This section governs **new** interactive behavior. The first vertical slice is implemented in `crates/huginn/presentation`. Terminal eligibility is not a terminal-compatibility certification; the broader smoke/resize matrix remains in [DALLAY-665](https://linear.app/dallay/issue/DALLAY-665).

- **Presentation plugin:** Ratatui + Crossterm + Tokio run behind a first-party plugin/service boundary. The composition root selects one terminal owner before initializing input. No Ratatui types in `huginn-core` or `huginn-runtime`.
- **Default selection:** `chat` and interactive `resume` select Ratatui when both stdin/stdout are TTYs, `TERM` is set and non-dumb, and the initial size is at least 20×8. Unsupported initialization fails with a recovery hint, never silently switches readers. `--line-mode` selects the explicit recovery adapter, including piped recovery input. `run`, `resume --prompt`, `sessions` and `doctor` do not open a presentation. `--json` preserves the existing line/NDJSON adapter and never opens Ratatui or emits ANSI UI output.
- **Plugin model:** all non-kernel features, including view/prompt functionality, commands, tool-result renderers and status contributions, register through kernel-managed services. Contributions are declarative and host-rendered; registration and cleanup belong to the plugin generation. User-authored plugin extensibility is a roadmap requirement, but a public dynamic ABI is not implied by the first built-in implementation.
- **Focus/input:** host owns raw mode, stdin, keymap context, modal priority and terminal restoration. The legacy `Input::new()` is never constructed for TUI mode. One Tokio driver uses bounded, zero-timeout Crossterm polling at 33 ms intervals; no competing EventStream reader runs during stock inline cursor queries. Modal paste/repeat events are ignored. The approval modal is armed only after drawing and a quiet input handoff; input owned by the prior focus cannot authorize it. Left/Right selects a visible policy choice, Enter confirms that choice only while the current modal is armed, and Esc rejects. Input alone does not grant authorization.
- **Approvals:** Both adapters implement `ApprovalPrompt`; the application-owned `HostPolicy` implements `ApprovalPolicy` and applies exact invocation grants. Presentation never receives `--allow`. Shared numbering and `Effect:` summaries live in `huginn-presentation::approval`. Approval views show the requested action and target/effect summary before the decision, distinguish pending vs decided, bind to the request ID and reject stale confirmations; only policy grants authority. The TUI starts with Reject selected and shows only choices allowed by policy. Ctrl+F opens optional details; users can inspect and scroll the complete preview. Rejecting never requires review. A positive choice is valid only after review: a complete single-line `native.shell` command in the collapsed panel, or the expanded preview rendered through its last line (shell previews advance one row per painted frame). Enter on a positive choice that has not been reviewed grants nothing, keeps the request open and
  shows a "review all details" notice until the review is complete; it never silently rejects. Programmatic resolution (`resolve_modal`) stays fail-closed and finalizes an unreviewed acceptance as Reject. Plugin views are never authorities. The line adapter confirms with one-time yes/no; the TUI confirms the selected choice with Enter after the modal is armed.
- **Streaming state:** `EventSink::emit` remains synchronous; it synchronously projects typed events into TUI-owned state with short critical sections and emits a coalesced dirty-frame signal. Token deltas fold into the mutable `tail`; the retained event log keeps only non-text authoritative transitions, so there is no unbounded token-to-frame queue. Renderers read snapshots. Persisted session messages and permissions are authoritative, unfinished tokens are ephemeral, and tool/approval transitions must not be silently dropped. If this contract proves inadequate, evolve `EventSink` explicitly with tests rather than hide overload losses.
- **Scrollback:** preserve native history semantics. Keep mutable Markdown blocks/tables/code fences in a streaming tail until safe to commit; once committed, do not duplicate them on resize. PTY tests must cover cursor query races and Windows/SSH/tmux claims separately.
- **Lifecycle:** `presentation.ratatui` requires the typed `agent:loop@1` capability and provides `agent:presentation@1` and `agent:ui-contributions@1`. `PresentationService` wraps a replaceable trait. A Supervisor-owned cleanup task stops and waits for active drivers on unload. Connection destruction synchronously restores raw mode/paste/cursor under a terminal-I/O lock; failed initialization and panics also restore. No alternate screen is entered.

### Initial keymap and contribution surface

- Enter submits when idle and steers the active turn while work is running. Alt+Enter while busy queues a text-only follow-up for a new turn; each queue holds at most 8 messages of up to 4096 bytes. Follow-ups run FIFO only after successful completion. Cancellation or failure restores undelivered messages to the composer; they remain process-local and are lost after an abrupt exit. Shift+Enter (where encoded by the terminal), Ctrl+J or bracketed paste insert newlines. Left/Right/Home/End/Up/Down, Backspace and Delete edit UTF-8 text. The three-line visible editor scrolls to its cursor.
- Esc cancels an active turn or denies a modal. Ctrl+C cancels an active turn (including MCP startup/compaction) and exits when idle. `/quit` and `/exit` exit. A modal has priority over the composer; when approval details are expanded, Up/Down/PgUp/PgDn scroll the wrapped preview and Home/End jump to its ends.
- `/compact` and `/summarize` use the registered loop and a host-owned confirmation modal. The normal effect `--allow` grants remain invocation-scoped. Resume projects saved messages and warns about interrupted effects; nothing is automatically replayed.
- `presentation.conversation` registers `/help` and a fallback tool-result renderer through `huginn-plugin-api::v1`: exact tool selectors win over a single `*` fallback, duplicate/reserved command names are rejected, and commit-gated visibility plus Drop-owned leases remove every registration on failure, removal, shutdown or supervisor drop. Retained handles fail closed. Contributions may use cheap synchronous callbacks for commands, per-tool views, selection dialogs and status widgets; the host sanitizes and bounds their output, converts callback panics into errors without disturbing the terminal, and keeps approval/TTY authority. See [DALLAY-666](https://linear.app/dallay/issue/DALLAY-666), the [authoring guide](authoring.md) and [ADR-0013](adr/0013-authorable-plugin-contract-and-loading.md).
- Completed authoritative session messages are inserted once into stock `Viewport::Inline` history. In-flight Markdown remains a mutable tail (basic heading/fence coloring, not a complete Markdown engine). Terminal escape/control bytes are filtered. Large previews remain scrollable without truncating payloads. Comprehensive scrollback/rapid-resize, SSH/tmux and native-terminal certification remain DALLAY-665 work.

## Services and effects

Services use explicit `name@major` identifiers, one provider per service and one
scope. Plugins declare provided and required services. Activation resolves only
declared dependencies, stages registrations, verifies the manifest and publishes
atomically. Failed activation cancels owned tasks and discards staged registrations.
Missing dependencies block; ambiguity and cycles fail explicitly. Removal stops
transitive consumers before their provider. Cleanup and deactivation have deadlines;
diagnostics preserve generation, state and errors. Native plugins are trusted and
must register owned tasks through PluginContext. Hot reload and a public SDK are
outside this contract.

Each production native tool and MCP server activates through a plugin and owns generation-scoped tool registrations. Staged tools are invisible until activation commits; rollback/unload removes registrations and invalidates retained handles. MCP discovery never publishes a partial server batch.

Tools expose definitions, prepare a payload and optional approval preview, then
execute. The loop persists the assistant tool call before execution and persists
approval outcomes before effects. Calls execute sequentially. Permission policy
runs outside model/provider code and cannot be changed by repository text. The
interactive presentation shows the requested action, target/effect summary, and
policy-allowed choices before the decision. The complete preview remains
available as expanded details. A positive choice requires review: a complete
single-line `native.shell` command is approvable from the collapsed panel, while
every other request must have its expanded preview rendered through the last
line. In the TUI, an unreviewed acceptance keeps the request open and shows a
notice; rejection never requires review. Programmatic resolution (`resolve_modal(true)`), a cancelled decision and a disallowed decision close
the request as Reject. Explicit `--allow` grants apply only to
that CLI invocation. Approval previews must identify the
target/location, requested change or arguments, and relevant external-effect or
sandboxing risk. MCP tool previews identify the server and remote tool, show the
arguments sent, and warn that effects depend on the server; MCP startup previews
identify command, arguments, working directory, environment names, host privileges
and lack of sandboxing. Native effect denial must occur before mutation.
The terminal's exact action grants last only for the current invocation.

The line-adapter policy numbers each approval within a turn. The header reads
`Approval for <action> (request #N this turn):`, followed by a single
`Action: <action>` line and, when the preview starts with a known prefix, a
single `Effect: <one-line summary>` line above the full preview. The counter
resets to 0 at the start of each new turn so each turn's first approval is
numbered one. The prompt text is
`Approve this exact change? [y/N]`.

The chat loop also accepts `/compact` (with `/summarize` as a deprecated
alias) to compact all complete finalized turns in the current session. The line adapter
prints `Compact session now? Older history will be summarized; originals stay
in the database. [y/N]` and reuses the same `Input` reader used for approvals.
After confirmation it calls the registered loop's `compact(session, output,
cancel)` capability, so Ctrl+C reaches the active summary request and JSON mode
receives the persisted `Event::Compacted` event. Manual and automatic paths use
the same summary request, budget validation, result validation, persistence,
and event-emission helper; automatic compaction still preserves the newest
complete turn when trimming to fit the configured context.

## HTTP and event contract

OpenAI-compatible Chat Completions POSTs to `base_url/chat/completions` with tools,
streaming and usage enabled. Requests use rustls, configured deadlines and no
redirects. URLs cannot embed credentials, query strings or fragments. Errors omit
provider response bodies and credential values. SSE parsing supports fragmented
UTF-8 and function arguments. Tools are dispatched only after a valid finish marker
and complete object arguments. Invalid or truncated streams fail the turn.

JSON events use a `type` discriminator: turn_started, text, steered, tool_started,
approval_requested, approval_resolved, tool_finished, usage, compacted,
turn_finished and error. Follow-ups are normal separate turns, not `steered`
events. Event variants and fields are defined in `huginn-core`.
Text is incremental; approval and tool events include their identifiers.
Text deltas are emitted directly to the live sink, not appended to persisted events.

## Persistence and context

SQLite format version 2 uses `sessions(id TEXT PRIMARY KEY, data TEXT NOT NULL,
updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)`. `data` is a serialized Session
with original messages, events, workspace, separate summary and exclusive summary
boundary, and optional `parent_id`/`forked_at_turn` lineage. Version 1 records load
with absent lineage and migrate by advancing `user_version` transactionally. Unknown
future and negative versions are rejected; version 1 binaries cannot open a version
2 database after migration. `save` is an atomic UPSERT; branch creation uses
insert-only `create`, which never replaces an existing ID. Cross-process advisory
lock files protect active sessions and release automatically after a crash.

Completed assistant responses are saved as messages before any tool execution;
resume and context assembly use those messages, not replayed text events. Text
delta count does not increase session saves. Partial text from incomplete, failed,
cancelled or crashed turns is live-only and intentionally lost on reload. Existing
stored text events remain readable; new streams do not persist them. Usage,
turn/error, compaction, tool and approval persistence boundaries are unchanged,
including saving approval outcomes before effects and tool results after execution.

An unfinished tool call is paired with an unknown-completion recovery result rather
than replayed. Stored summaries must end on a user-turn boundary. Context assembly
includes current instructions, the summary and unsummarized original messages.
At 80% of the conservative budget, older complete turns are summarized by the same
provider with tools disabled. The last two user turns remain verbatim. Summary
failure or overflow stops with original history intact. Serialized byte counts,
including tool definitions and output reservation, are conservative token estimates.
If an inference adapter recognizes the structured error code/type
`context_length_exceeded`, the loop may summarize one safe prefix before the active
turn and retry the same inference step once. The active prompt, tool calls/results,
approvals and effects stay outside that summary. Non-2xx error bodies are read up to
16 KiB; the body is not logged or returned. Unrecognized provider errors do not
trigger compaction, and a missing overflow code is not inferred from message text.

## Native and MCP limits

- UTF-8 file reads and writes: 1 MiB per file; complete approval diffs: 64 KiB.
- Tool output: 64 KiB with a visible truncation marker; content search and glob find: 100 matches.
- File listing: 100 entries with a visible limit marker; select a narrower path for more.
- Glob find: 1024-byte relative pattern; rejects absolute paths and `..` components. It does not apply `.gitignore` rules.
- Traversal: at most 20,000 enumerated entries, counted while reading; skip `.git`, `target`, `node_modules`, `.pnpm-store`, `.cache`, and symlinks. Check cancellation during traversal.
- Read tools resolve containment; new writes require an existing contained parent.
- Writes compare prepared paths and original content, then use a temporary file and
  atomic rename. On Unix, existing destination permissions are read before opening
  the temporary file and used as its creation mode; new files use mode `0666`, allowing
  the kernel to apply the process umask. Non-Unix creation behavior follows platform
  defaults. Concurrent hostile filesystem mutations are outside the trust model.
- Native tool execution dispatches each operation to a focused handler to keep the
  orchestration path readable; blocking workspace traversal runs on Tokio's blocking pool.

```mermaid
flowchart TD
    A[Dispatch native operation] --> B{Operation kind}
    B -- read --> C[Read bounded file range]
    B -- list/find/search --> D[Traverse workspace on blocking pool]
    B -- write/edit --> E[Validate approved content and destination]
    E --> F{Destination exists?}
    F -- Yes --> G[Read and retain existing permissions]
    F -- No, Unix --> H[Select creation mode 0666]
    F -- No, non-Unix --> I[Use platform-default creation permissions]
    G --> J[Create temporary file with existing mode]
    H --> K[Create temporary file; kernel applies umask]
    I --> L[Create temporary file]
    J --> M[Write contents, sync, then atomic rename]
    K --> M
    L --> M
```

- Shell uses POSIX sh, null stdin, PATH-only environment and supervised process groups.
  Timeout, cancellation and dropped execution kill the group; stdout/stderr are drained
  with bounded retained output. Nonzero exit status is returned to the model.
- SSE events: 1 MiB; at most 64 calls, each argument string at most 256 KiB.
- Instructions: 64 KiB per document and 128 KiB combined, reloaded each iteration.
- MCP uses official rmcp 3.5.1, pinned for Rust 1.89, local stdio only.
- MCP discovery: 128 tools per server, 16 KiB per schema. Names are
  `mcp_SERVER_INDEX`; approval identity includes the remote tool name.
- MCP launch uses only configured literal environment values and named env_from
  sources. Startup and each call need approval. SDK transport closure and process
  groups bound teardown; failed or timed-out calls may have unknown external effects.

## Acceptance evidence

Separate deterministic tests exercise kernel lifecycle/rollback, edit approval and
stale diffs, shell execution and descendant cleanup, path containment, interruption
and resume, scoped instructions, compaction, HTTP and MCP transports, and CLI JSON.
Public endpoints and Rook have not been asserted compatible. macOS deterministic
checks do not establish Linux daily-use acceptance. Record full gate results;
real-model and Linux checks remain manual acceptance.
