# Optional Providers UI

> Status: implementation reviewed and tested with doubles. Cancellation of `/model`
> during saving and safe form cancellation during an incomplete paste (Ctrl+C; Esc
> begins the protocol delimiter) were fixed. Remote adapters, the user's Keychain /
> Secret Service, and onboarding acceptance (P0.5 integration) were not validated;
> this is not equivalent to full CI.

`builtin.providers.ui` provides four commands over the headless
`agent:connections@1` service and catalog. It does not provide terminal, focus,
keyboard, or rendering capabilities to adapters.

## Usage

- `/login`: choose a provider and authentication method; enter the endpoint, model,
  and, when applicable, the key in a host-owned secret field.
- `/providers`: inspect connection status, select a model, update configuration or
  credentials, or disconnect.
- `/model`: choose the connection and model for the **next turn**.
- `/reasoning`: configure `reasoning_effort` (`off`, `low`, `medium`, `high`) for
  verified OpenAI Chat Completions reasoning models (`o1`, `o1-2024-12-17`,
  `o3`, `o3-2025-04-16`, `o3-mini`, `o3-mini-2025-01-31`, `o4-mini`,
  `o4-mini-2025-04-16`, `gpt-5`, `gpt-5-2025-08-07`, `gpt-5-mini`,
  `gpt-5-mini-2025-08-07`, `gpt-5-nano`, `gpt-5-nano-2025-08-07` on
  `https://api.openai.com/v1`) for the **next turn**; Responses-only models (`o3-pro`, `o3-deep-research`, `o4-mini-deep-research`, `gpt-5-pro`,
  `gpt-5-codex`, `o1-pro`) and non-reasoning aliases (`o1-mini`, `o1-preview`,
  `gpt-5-chat-latest`) are rejected explicitly without advertising unavailable
  options.
- Image paste in the composer: press `Ctrl+V` to attach an image from the OS
  clipboard (macOS/Linux) or paste/drag a local PNG, JPEG, or WebP file path.
  Attached images appear as preview chips above the composer (`Alt+Backspace` or
  `Backspace` on an empty draft removes the last attachment). Limits: 5 MiB per
  image, 4 images per message, and 16 MiB total in-memory per active session.
  Images are supported on verified OpenAI Chat Completions vision models (`gpt-4o`, `gpt-4o-mini`, `chatgpt-4o-latest`, `gpt-4.1`, `gpt-4.1-mini`,
  `gpt-4.1-nano`, `o1`, `o3`, `o4-mini`, `gpt-5`, `gpt-5-mini`, `gpt-5-nano`,
  and their verified dated snapshots on `https://api.openai.com/v1`; excluding
  `o3-mini`, Responses-only models such as `o3-pro` and `gpt-5-pro`, and
  audio/realtime/TTS variants), are kept in memory for subsequent turns in the
  active session only, and are never persisted as binary blobs in `sessions.db`.
- `/logout`: confirm local revocation and credential cleanup; for `chatgpt-siwc`,
  also invoke the OIDC-discovered remote revocation endpoint and explicitly
  report whether remote revocation succeeded or only local cleanup occurred.

In settings forms, Tab or the vertical arrows move between fields; the horizontal
arrows change options. In provider search, the vertical arrows move between
matching providers. Enter submits; Esc goes back when a prior stage exists,
otherwise it cancels. During an incomplete paste, Esc is interpreted as part of
the paste delimiter. Use Ctrl+C to cancel without
waiting for that delimiter. Ctrl+C inside the form cancels the local action, not
the process. Secret fields use a constant mask and never pass through the
conversation editor or JSON events.

Secure storage does not automatically fall back to ephemeral storage when it
fails. Ephemeral mode requires an explicit choice and loses credentials when the
process exits. After restart, the connection retains its metadata but reports
missing credentials rather than implying availability.

## Contract and limits

To learn the current compatibility with authentication methods, see the
[OAuth compatibility matrix and SIWC vertical slice contract](oauth.md).
`/login` offers **Sign in with ChatGPT (OAuth)** only on the dedicated
`chatgpt-siwc` adapter behind explicit consent (browser PKCE loopback on
`127.0.0.1`, strict `OsSecrets` storage, and Responses API text-only streaming).
For all other adapters (`openai`, `ollama`, `ollama-cloud`, and any other
OAuth-only adapter), `/login` and `/providers` continue to report OAuth as
unsupported without offering OAuth token fields; API-key and local forms remain
unchanged.

`huginn-plugin-api::v1::Workflow` describes fields and an asynchronous operation.
The synchronous callback only returns that description. The host captures public
and secret fields separately in `FormInput` and runs the future outside the input
loop. The original registration is retained throughout the chain; a replacement
contribution is never looked up by name.

The host keeps a single active action/form. Closing, cancelling, or revoking the
contribution discards buffers and cancels the task. This does **not prove**
rollback of a durable write or remote cancellation, billing stoppage, or
revocation. After errors, check the actual state before retrying.

Changing the model does not rotate authorization. A started turn retains its
connection/model; revocation or credential updates block subsequent inference in
that turn. Explicit configuration takes precedence at startup; an interactive
choice is an intentional change for later turns.

Static catalog models are shown as searchable options. For adapters with a
connection-scoped catalog (Custom OpenAI-compatible, Ollama local, and Ollama
Cloud), `/model` discovers models from the saved connection under host authority (`ConnectionManagement::discover_models`) without asking for credentials again
or exposing secrets to presentation.

El selector `/model` omite los modelos cuyo catálogo marca explícitamente como
incompatibles con tool calling. Mantiene los modelos con capacidad desconocida
porque el adaptador no puede afirmar su incompatibilidad; si el proveedor falla,
el error aparece al usar el modelo. Si no queda ningún modelo compatible, la
selección actual no cambia y la UI informa que no hay modelos con tools.
El adaptador `chatgpt-siwc` declara sus modelos incompatibles con tools porque su
implementación de Responses API solo admite texto. `/login` y `/logout` siguen
disponibles, pero `/model` no selecciona SIWC para el loop del agente.

The `/model` searchable picker supports catalogs larger than the 256-option
limit of ordinary choice fields, up to `MAX_DISCOVERED_MODELS` (16,384) models
within the bounded 4 MiB catalog budget, using incremental case-insensitive
filtering, windowed viewport rendering, and Up/Down/PageUp/PageDown/Home/End
navigation.

When `/model` is cancelled, returns an empty catalog, encounters authorization,
transport, credential, or invalid-catalog errors, or is invalidated by
revocation, the current selection remains unchanged and the error is shown
explicitly. Only Custom (OpenAI-compatible) connections retain explicit manual
model entry when remote discovery genuinely returns `ModelCatalog::Unsupported`
(HTTP 404/405/501); authorization, transport, and invalid-catalog errors never
fall back to manual entry. Automated tests use controlled doubles and local HTTP
fixtures; they do not certify real providers or native OS credential stores.

## Manual test on macOS

The TUI requires a real terminal. From the PR checkout, in a Terminal or iTerm
window:

```sh
cargo run -p huginn --
```

You should enter the conversation and see a prompt to configure a model. First
try the flow without external credentials:

1. Type `/login` and press Enter. Browse providers and authentication methods;
   cancel with Esc. You do not need to save anything to inspect the form.
2. If you have local Ollama and an already-downloaded model, start Ollama and
   continue `/login` with endpoint `http://127.0.0.1:11434`, explicitly allowing
   HTTP only for loopback. Use the identifier of an installed local model. Do not
   download anything for this test.
3. Alternatively, if you choose to use a test account, enter the key only in the
   masked secret field. Do not put it in CLI arguments, the prompt, the
   configuration file, screenshots, logs, or comments. The UI does not validate
   remote availability here; avoid production keys.
4. In `/providers`, inspect the status and change the model; `/model` should
   indicate that the selection applies to the next turn. Verify that `/logout`
   confirms local revocation without claiming to invalidate the provider key.
5. Try Ctrl+C during a form and paste incomplete text if your terminal supports
   bracketed paste. The form should cancel without displaying the pasted content
   or closing the TUI. Esc during an incomplete paste belongs to the framing; use
   Ctrl+C to cancel.
6. Exit with `/quit`. Restarting lets you inspect persisted status, but not
   ephemeral mode unless you explicitly select it and accept losing the key on
   exit.

The local Ollama test does use a real adapter, but it does not validate the user's
Keychain / Secret Service or P0.5 onboarding. Automated tests use controlled
doubles; PTY captures verify that sentinel secrets, errors, and panics do not
appear in output.

## Automated checks

```sh
cargo test -p huginn-plugin-api
cargo test -p huginn-presentation --features test-driver
cargo test -p huginn-application
just huginn-architecture
```

## Searchable transient onboarding

`/login` opens four host-owned stages: provider search, implemented authentication
method, connection settings, and local configuration result. Type a
case-insensitive provider query. Up/Down moves the highlighted result; Enter
continues. Empty results do not submit. Unsupported-only providers remain visible,
but cannot start OAuth or create a connection.

Esc returns to the previous stage and clears secret fields. Only public unsaved
settings survive backward navigation within the active workflow. Ctrl+C discards
the entire workflow. During saving, cancellation retains the existing manager
fences and reconciliation rules. A completed save clears backward history so that
a result cannot reopen a submitted credential form.

When a provider already has connections, choose **Manage existing connections** or **Add another connection** explicitly. Connection rows include the connection ID
and storage mode. Adding a connection never implicitly replaces another record.

The result reports local configuration separately from remote authorization and
model discovery. Saving does not change the active model. Choose **Select model (/model)**, **Manage connections**, or **Close**. The four stages and Close do not
add conversation messages. A remote discovery error remains an editable form
error; it is not a successful configuration result.

### Terminal acceptance checklist

Automated doubles do not certify native credential stores or human terminal use.
Record the terminal, dimensions, OS, credential backend, and outcome for each run:

- Mixed-case search, no matches, row navigation, and cancel with conversation intact.
- Back from settings restores public edits but never restores the API key.
- API-key save with a sentinel secret absent from screen, scrollback, logs and events.
- Local no-auth setup with explicit literal-loopback HTTP consent; reject other HTTP.
- Two connections for one provider: update or revoke only the selected ID.
- Save while another model is active; activate only through explicit model selection.
- Cancel an incomplete secret paste with Ctrl+C; resize to a small terminal.
- Cancel delayed discovery/save; verify authoritative state before retrying.
- Restart with ephemeral credentials; missing keys must not appear usable.
- Repeat secure-mode save/restart on real macOS Keychain and Linux Secret Service.

Manual acceptance and real OS-backend results must be reported separately from
fixture tests. Live SIWC acceptance is tracked in [oauth.md](oauth.md);
`huginn auth login` remains separate from the interactive TUI SIWC flow.
