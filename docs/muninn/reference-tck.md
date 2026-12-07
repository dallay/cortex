# Oracle TCK baseline

## Scope and result

The pinned TCK tests ran against Agent Memory 0.8.0, Neo4j Community 5.26.32,
and controlled components. **This is not a run against Muninn.** Neither upstream
repository nor the six official test files were modified. Their hashes and the
local runner files appear in each report.

- `adapted` profile: **189 collected**, 166 passed, 9 failed, and 14 skipped.
  Overall result `FAIL`; runner exit code **2**.
- Adapted Bronze: **93/93 passed**.
- Adapted Silver: **64 passed and 3 failed**, out of 67.
- Adapted Gold: **9 passed, 6 failed, and 3 skipped**, out of 18.
- Adapted Platinum: **11 skipped**. These are not passes.
- `native-delete` profile: **13 selected** out of 189, 176 deselected; **1 passed and 12 failed**, without skips. All selected cases are Bronze.
  Result `FAIL`; exit code **2**. This profile does not run the rest of the TCK.

Thus, the adapter's passing Bronze does not demonstrate native Bronze for the
Python package: the official adapter replaces deletion. It also certifies no
Muninn tier.

## Reproducible evidence

- [Adapted report](../../.agents/rpi/plan/tasks/muninn-h1-delivery/evidence/tck-adapted.json).
- [Native deletion report](../../.agents/rpi/plan/tasks/muninn-h1-delivery/evidence/tck-native-delete.json).
- [Cases, clauses, tiers, results, and sources](specs/tck-baseline.csv).
- [Preparation and commands](../../dev/muninn/README.md).

The CSV preserves **202 historical results**: 189 from the adapted profile and
13 from the native profile. It adds **230 current product-profile results** on
the normative `b6c72c36bb7486881b87053ee1610f2caf972fb6` baseline. Profiles
overlap: these are not 432 distinct scenarios or 432 implemented capabilities.
The general `parity-matrix.csv` retains its `no_implementado` states: these
results describe the oracle, not a Rust implementation.

The report normalizes owned fields (`owner_id`, `session_id`, `id`, `msg_id`,
`message_id`, and `conversation_id`) to `<namespace>`. Assertions, scores, and
exception types remain unchanged. These JSON files describe execution, not
reusable golden contract values.

## Adapter mediation

The official Bolt adapter:

1. Deletes `TEXT INDEX message_content` and converts logical IDs to UUIDs.
2. Replaces `delete_message` with a direct Cypher deletion that returns `True`
   even when no node exists.
3. Uses a constant `[1.0, 0.0, ...]` embedding for every text and an LLM with
   fixed JSON responses.
4. Injects metadata manually and, when necessary, emulates session deletion
   and namespace clearing.

The local instrumentation records these hooks and overrides. The explicit
`clear_session` wrapper removes only data under the supplied owner/session;
it does not resolve all adapter failures.

## Observed gaps

- The native deletion subset confirms that native `delete_message` does not
  remove the node in these scenarios. The implementation contains two
  consecutive `WHERE` clauses; the method catches the exception and returns
  `False`. The reference is not changed to conceal that discrepancy.
- Silver: the deterministic LLM extractor does not reproduce expected entity
  and preference structures. This requires characterizing the LLM contract,
  not assuming model equivalence.
- Gold: relationships between entities and selected-message clearing differ.
- Skip reasons: 3 advanced retrieval cases, 5 PostgreSQL pgvector cases,
  4 experimental NAMS/GenAI cases, and 2 framework integrations.

## Pending gates

No tier, embedding semantics, graph retrieval, PostgreSQL, NAMS/GenAI, or
framework integration is claimed. A later functional acceptance run requires
real components or a fixture policy with explicit limits; the adapted result
does not satisfy that gate.

## Current Muninn product runner

The product runner is separate from the historical oracle above. It uses
the [pinned TCK][normative-tck] with a disposable Neo4j instance, the Muninn
bridge bound to loopback, and the deterministic hash embedder. It does not
exercise semantic model quality, NAMS hosting, or the upstream SDK surfaces
outside the selected tests.

The fixture gives the running bridge distinct random owner and administrator
tokens. The runner uses the administrator token only for the Cypher console.
Platinum scenarios that explicitly create a conversation for a synthetic owner
use a bridge configured for that owner before running the scenario. The
identity comes from a manifest of pinned test IDs, not request payloads.
The runner starts and stops those bridges in the parent process. The pytest
child receives only loopback HTTP origins and ephemeral tokens for the
selected profile, not a binary path or the Neo4j credentials.
Neither this fixture nor the corpus changes production authentication.

With the pinned TCK checkout and validated Python environment ready:

```sh
cargo build --locked -p muninn
python dev/muninn/product_tck.py --binary target/debug/muninn \
  --sources PATH_TO_PINNED_TCK --output PATH_TO_NEW_REPORT \
  --profile bronze --profile silver-long-term --profile silver-reasoning \
  --profile gold-cross-memory --profile platinum
```

The pinned Platinum conversation test accesses `TCKConversation.user_id`, but
the [pinned response model][conversation-model] lacks the field and the
[pinned HTTP decoder][conversation-decoder] discards it. Keep the unmodified
decoder run for evidence. Run Platinum again in a separate output directory
with `--preserve-conversation-owner` to validate the same assertion against
the actual `user_id` returned by Muninn, not the value from the test request.
The receipt records the decoder used. It never replaces the raw result.

[normative-tck]: https://github.com/neo4j-labs/agent-memory-tck/tree/b6c72c36bb7486881b87053ee1610f2caf972fb6
[conversation-model]: https://github.com/neo4j-labs/agent-memory-tck/blob/b6c72c36bb7486881b87053ee1610f2caf972fb6/tck/adapters/base_adapter.py#L56-L64
[conversation-decoder]: https://github.com/neo4j-labs/agent-memory-tck/blob/b6c72c36bb7486881b87053ee1610f2caf972fb6/tck/adapters/http_bridge.py#L95-L104
