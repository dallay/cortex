# Huginn Linux daily-use checklist

This checklist records a real coding session against a tool-capable Chat
Completions endpoint on a Linux host. It is the manual acceptance step.
Each step has a fixed command and a one-line
note you paste into the daily record.

Target: **10–15 minutes** of focused use per session, with at least one session
recorded per day across several days. The point is to expose rough edges that
deterministic fixtures cannot, not to validate reasoning quality.

## Prerequisites

- Linux host, user account, network access to the configured endpoint.
- Rust 1.89 toolchain (`rustup install 1.89` or the workspace's toolchain file).
- A clean checkout of this repository.
- Environment: `HUGINN_BASE_URL` (must end in `/v1`), `HUGINN_MODEL`,
  `HUGINN_API_KEY`. Set `api_key_env = ""` in the config for a local
  endpoint without authentication. The legacy `AGENT_*` variables are
  still accepted as a fallback; prefer the `HUGINN_*` names for new installs.

## Before the session

```bash
# 1. Smoke — verifies the install on this Linux host. Does not contact a model.
./scripts/huginn-linux-smoke.sh
```

If the smoke fails, fix the local install before continuing. The record below
only counts sessions that started on a green smoke.

## Workflow — copy, paste, annotate

Run each step in order, in a real repository of your choice (any small project
works). Replace the example workspace with an absolute path.

```bash
WS="/absolute/path/to/disposable-repository"
huginn --workspace "$WS" doctor
```

Set `HUGINN_BASE_URL`, `HUGINN_MODEL` and the credential environment variable in
the invoking shell before starting. Keep credentials out of the acceptance record.
`doctor` checks local configuration; it does not establish endpoint compatibility.

**Note:** _doctor result here (services green / red, what was missing)._

```bash
huginn --workspace "$WS" run "List the files in src/ and summarise their purpose."
```

**Note:** _response quality, latency to first token, any tool errors._

```bash
# Start an interactive session for edits and commands requiring approval.
huginn --workspace "$WS" chat
# Prompt: In README.md, fix the first typo you find.
```

Use a disposable repository or branch with a known typo. Approve the displayed
diff when prompted. `run` denies effects without explicit `--allow` grants;
use `chat` here to exercise individual approval prompts.

**Note:** _diff rendered correctly? Approval
flow clear? File written atomically?_

```bash
# In the same chat, request a test appropriate to this repository.
# For a Rust project: Run 'cargo fmt --check' and report the result.
```

**Note:** _approval asked before execution? Output truncated sensibly? Exit
code returned to the model? Ctrl+C cancelled the process group?_

```bash
# In the same chat, give it another prompt and press Ctrl+C mid-turn.
# Then enter /quit to leave the chat and restart the process for the resume check.
```

**Note:** _did the session save cleanly? Was the in-flight tool call marked as
unknown completion rather than auto-replayed?_

```bash
# Resume — confirm the interrupted state is visible, not silently re-run.
huginn --workspace "$WS" sessions
huginn --workspace "$WS" resume <paste-uuid-here>
```

**Note:** _did resume show the unfinished work? Did the next turn require a
fresh approval for any effectful action?_

```bash
# Context — drive a longer conversation that should trigger compaction.
huginn --workspace "$WS" chat
# Continue with substantive prompts and varied tool calls until compaction occurs.
# Use --json before chat to observe the 'compacted' event.
```

Prompt count alone does not guarantee compaction. If the default context budget
is too large for a short acceptance run, use a separate TOML configuration with
a smaller `context_tokens` budget that satisfies the ADR-0024 input-budget
formula:

```toml
context_tokens = 8192
max_output_tokens = 2048
context_headroom_tokens = 2048
```

This leaves `8192 - 2048 - 2048 = 4096` input tokens, which is above the
1,024-token minimum. Configurations that passed the former half-window rule can
now fail validation. For example, `context_tokens = 4096` and
`max_output_tokens = 2000` leave only `4096 - 2000 - 2048 = 48` input tokens
with default headroom, below the 1,024-token minimum. The example previously
passed because `2000 < 2048` under the half-window rule. Lower
`context_headroom_tokens` to 1024 or increase `context_tokens`; with 1024
headroom, the example leaves 1072 input tokens. Record the selected values and
whether compaction actually occurred.

```bash
# Manual compaction — type /compact at the huginn> prompt; /summarize is an
# alias. The CLI asks for explicit confirmation before running the same
# real-model summarizer the threshold would call. Originals remain in the
# SQLite session.
huginn> /compact
Compact session now? Older history will be summarized; original messages remain in session history. [y/N] y
Context compacted; original history retained.
```

**Note:** _did compaction fire? Did the original history stay intact (re-run
`huginn sessions` and inspect, or query the SQLite record directly)? If
compaction failed, did the turn stop without losing the originals?_

## After the session

Append a one-line entry per session under a "Linux daily-use record" heading,
in this exact shape:

```
- YYYY-MM-DD host=<hostname> rustc=<version> endpoint=<provider/model>
  steps=<which steps completed 1–7> result=<ok|degraded|failed>
  notes=<one-line summary or "see issue #N">
```

Then commit both this checklist's *edits* and the validation update in the
same change so the record travels with the code.

## What "degraded" and "failed" mean

- **ok** — every completed step behaved as documented. UX rough edges are
  fine; correctness regressions are not.
- **degraded** — at least one step completed but with a workaround (e.g.
  approval wording unclear, diff truncated but visible, output truncated but
  sufficient).
- **failed** — at least one step did not complete; record the symptom and the
  closest log line.

Five consecutive `ok` sessions across at least two different repositories are
the bar for closing this item. Anything short of that keeps
the item open.
