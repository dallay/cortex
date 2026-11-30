# Tasks: Providers externos WASM para Huginn

## Review Workload Forecast

| Field | Value |
|-------|-------|
| Review budget | 400 changed lines |
| Estimated workload | High |
| Chained PRs recommended | No |
| Chain strategy | `size-exception` aprobada por el usuario (2026-11-29) |
| Work-unit balance | Tres slices acoplados end-to-end: WIT/adapter/host/CLI. |

## Slice 1: Contrato WIT, loader y catálogo

- [x] 1.1 Antes del código, crear e indexar `docs/huginn/adr/0021-external-wasm-provider-adapters.md`; registrar la excepción y aprobación del usuario (2026-11-29) del riesgo residual de CPU. No alterar ADR-0013/0014.
- [x] 1.2 VERIFY: `pnpm exec markdownlint-cli2 "docs/huginn/adr/README.md" "docs/huginn/adr/0021-*.md"`; confirmar ADR-0013/0014 intactos antes de codificar.
- [x] 1.3 RED: `wasm_providers.rs` y `support/wasm_component.rs`: tests de imports/version, metadata, colisiones y recursos.
- [x] 1.4 GREEN: añadir WIT, bindings/fixture y loader offline que registre el `ProviderAdapter` validado en `runtime/src/wasm/provider.rs`.
- [x] 1.5 REFACTOR: separar validación y publicación; conservar aislamiento y carga offline.
- [x] 1.6 RED: probar rutas adversariales, origen, HTTPS/loopback y auth inválida antes del socket.
- [x] 1.7 GREEN: validar ruta/endpoint/auth host-side; no pasar endpoint ni secreto al guest.
- [x] 1.8 REFACTOR: simplificar validación; mantener pruebas verdes.
- [x] 1.9 VERIFY: `cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_providers` (requiere `wasm32-unknown-unknown`).
- [x] 1.10 RED: symlinks ancestro/`..`/final; loader original tuvo 2 fallos esperados. Desviación de orden documentada.
- [x] 1.11 GREEN: `engine.rs` root handles/no-follow, archivo regular ≤16 MiB; macOS/Linux (ADR-0004), unidad 7/7.
- [x] 1.12 VERIFY: outline 16/16, output validation 9/9, providers 11/11 y runtime serial pasaron; fmt, Clippy, arquitectura, Markdown y diff pasaron. Run paralelo falló en shell sentinel; aislado/serial pasaron sin relajar asserts.

## Slice 2: Request, transporte host y streams SSE

> **Estado:** implementación y verificación completadas; Slice 3 sigue pendiente. `Config.timeout_secs` (default 120, rango `1..=3600`) se pasa desde `main.rs` en Slice 3; no añadir a `ConnectionSettings`.
>
> **TDD:** RED→GREEN ejecutado para framing SSE con `CR` aislado, Bearer del host y cancelación directa de `WasmStreamState`. Los tests de request/cuotas ya estaban en el árbol al retomar Slice 2; se validaron como caracterización, sin afirmar RED histórico nuevo para esos casos.
>
> **Verificación:** suite completa `huginn-runtime` con `experimental-wasm`, formato, Clippy, arquitectura Huginn y `git diff --check` pasaron. Una prueba quedó ignorada porque requiere Keychain macOS o Secret Service Linux.

- [x] 2.1: validar JSON canónico sin secretos, límites de request/cuerpo codificado 24 MiB exacto/+1 y timeout `1..=3600` s.
- [x] 2.2: serializar/limitar request en `crates/huginn/runtime/src/wasm/provider.rs` usando `wire_message` (`crates/huginn/runtime/src/model.rs`).
- [x] 2.3: conservar imágenes/tools/resultados y validar su representación en el wire JSON.
- [x] 2.4: validar SSE incremental y límites exacto/+1: 1 MiB/evento, 16 MiB HTTP, 16384 eventos, 1 MiB codec/evento, 16 MiB agregado; finish/usage/tool fragments.
- [x] 2.5: aplicar framing/cuotas/cancelación host-side; ensamblar tools antes de emitir y no hacer fallback.
- [x] 2.6: aislar estado por stream, sanitizar errores y preservar cancelación local; añadir cobertura de CR, CRLF dividido y cancelación directa.
- [x] 2.7: suite runtime, `cargo fmt --all -- --check`, Clippy con `-D warnings`, `just huginn-architecture` y `git diff --check`.

## Slice 3: CLI, lifecycle y guía de uso

- [ ] 3.1 RED: en `apps/huginn/tests/wasm_providers.rs`, probar `chat`/`run`/`resume`, feature deshabilitada, selección persistida sin carga explícita y precedencia estática.
- [ ] 3.2 GREEN: integrar flag en `apps/huginn/src/main.rs`; cargar preinteracción; sin login/OAuth/discovery.
- [ ] 3.3 REFACTOR: preservar composición/precedencia estática.
- [ ] 3.4 RED: en `crates/huginn/runtime/tests/wasm_providers.rs`, probar revocación/cancelación HTTP/guest sin deltas tardíos, nueva generación ni fallback.
- [ ] 3.5 GREEN: conectar lifecycle en `crates/huginn/runtime/src/wasm/provider.rs`.
- [ ] 3.6 REFACTOR: consolidar cancelación local; no afirmar cancelación remota.
- [ ] 3.7 Actualizar `docs/huginn/authoring.md`, `docs/huginn/inference-adapters.md`, `justfile`: datos visibles al guest, límites de confianza, validación.
- [ ] 3.8 VERIFY: `cargo test --locked -p huginn --features experimental-wasm --test wasm_providers`, `cargo test --locked -p huginn --test wasm_providers`, `just huginn-architecture` y `pnpm exec markdownlint-cli2 "docs/huginn/authoring.md" "docs/huginn/inference-adapters.md" "docs/huginn/adr/README.md" "docs/huginn/adr/0021-*.md"`.

**Detener tras cada slice para revisión del orquestador antes de continuar.**