# Apply progress: muninn-parity-0-9-foundation

## Slice 1: Overlay join and validation (2026-12-24)

Layer: `feat/muninn-parity-e0-1-overlay`, position 1 of 6. Trunk is `main` and so is its base and parent. No issue or Linear reference yet.

### Files

| File | Action | Lines |
|---|---|---|
| `dev/muninn/parity_status.py` | Created | 355 |
| `dev/muninn/tests/test_parity_status.py` | Created | 338 |

### TDD evidence

| Task | RED | GREEN |
|---|---|---|
| 1.1/1.2 overlay join | 5 errors: module missing (`FileNotFoundError`) | 5/5 OK |
| 1.3/1.4 integrity and canonical load | 9 failures and 4 errors (validation and `load_overlay` missing) | 18/18 OK |
| 1.5/1.6 resolvers | 11 errors (`resolve_test_id` missing) and 2 failures | 31/31 OK |
| 1.7 refactor, plus 2 new cases (link types; overlaps reported with the other errors) | 2 failures | 33/33 OK |

### Commands run

- `python3 -m unittest dev/muninn/tests/test_parity_status.py`: exit 0, 33 tests OK.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 910 tests, exit 1, with 20 failures, 30 errors and 10 skips.
  The failures are **pre-existing**. The same run with this slice's files stashed gives an identical set of 14 failing modules
  (`test_gm01_runner_review` 22, `test_minilm_cpu_oracle` 8, `test_api_test_traceability` 3, `test_ddl_inventory_audit` 3,
  among others). None touch `parity_status`.

### Design notes

- The open question on TCK tiers is resolved. Markers are static class decorators in the pinned TCK
  (`@pytest.mark.bronze`, `silver`, `gold` and `platinum`), so the AST lookup suffices and no fallback is needed.
- Two TCK receipt rules are enforced. A node counts only from `native` profiles: a `valid` profile in which the node does not appear in
  `nonpassing_cases`. A profile that reports `failed > 0` without listing the failing cases is rejected.
- Diagnostic results never count.
- Every status except `implementado` requires a `reason`, `no_implementado` entries included.

### Budget

The slice comes to 693 lines, against a 400-line budget; about half of them are tests. A split is proposed in the report: resolvers in their own layer.
