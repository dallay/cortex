# Tareas: Completar la migración de Rook desde el piloto Laravel Rust comprometido

## Pronóstico de revisión

| Campo                        | Valor                                                                         |
|------------------------------|-------------------------------------------------------------------------------|
| Presupuesto                  | 400 líneas cambiadas por unidad de revisión                                   |
| Carga estimada               | Alta: sistemas, datos y UI                                                    |
| PRs encadenados recomendados | Sí                                                                            |
| Estrategia de cadena         | `feature-branch-chain`; `main` → `feature/rook-laravel-rust-rewrite` aprobada |
| Balance                      | Ocho cortes verificables                                                      |

Decision needed before apply: No
Chained PRs recommended: Yes
400-line budget risk: High

## Límite aprobado para esta aplicación

| Campo          | Valor                                            |
|----------------|--------------------------------------------------|
| Corte asignado | Corte 1: Respaldo legacy y línea base de paridad |
| trunk          | `main`                                           |
| parent_branch  | `feature/rook-laravel-rust-rewrite`              |
| base           | `feature/rook-laravel-rust-rewrite` (`9779001b`) |
| branch         | `feature/rook-laravel-rust-cut-1`                |
| position       | 2                                                |
| Issue / Linear | Sin referencia provista                          |

## Corte 1: Respaldo legacy y línea base de paridad

- [ ] 1.1 Capturar la línea base antes de mover archivos: `cargo test -p rook --locked` y Vitest/typecheck del dashboard legacy.
- [ ] 1.2 Preservar el servidor Axum y su dashboard moviendo `apps/rook` a `apps/rook-old`; promover después el subproyecto Laravel `apps/rook-old/laravel-rust` a `apps/rook`.
- [ ] 1.3 Actualizar miembros Cargo, pnpm/lockfile, Bazel, CI y scripts para que `apps/rook-old` siga siendo ejecutable y el nuevo paquete Laravel use `apps/rook`.
- [ ] 1.4 Registrar en `apps/rook/README.md` la matriz de rutas, capacidades, providers, UI y G0/G1/G2 con fuente y evidencia del baseline.
- [ ] 1.5 Verificar después del movimiento `cargo test -p rook --locked`, `cargo test -p rook-laravel --locked`, Vitest del dashboard con `--maxWorkers=4` y typecheck; no afirmar paridad sin evidencia.

## Corte 2: Piloto de composición y propiedad del esquema

- [ ] 2.1 RED: añadir pruebas en `apps/rook/tests/api.rs` para arranque, esquema, migraciones duplicadas y apagado limpio.
- [ ] 2.2 GREEN: integrar `rook-usecases` y adaptadores en `apps/rook/src/app.rs` y `Cargo.toml`; impedir que el migrador Laravel cree tablas de producto duplicadas.
- [ ] 2.3 REFACTOR: asignar y cancelar tareas/listeners del ciclo de vida.
- [ ] 2.4 VERIFY: ejecutar `cargo test -p rook-laravel --locked` y resolver incompatibilidades del piloto.

## Corte 3: Autorización y operaciones administrativas

- [ ] 3.1 RED: en `apps/rook/tests/api.rs`, probar tiers, sesión, CSRF, `X-Authz-*` falsos y rechazo previo a mutación/upstream.
- [ ] 3.2 GREEN: adaptar auth y API keys en `apps/rook/src/http/**` y `src/routes/**` usando contratos existentes.
- [ ] 3.3 REFACTOR: preservar CRUD/contratos legacy y ocultar secretos en respuestas, errores y telemetría.
- [ ] 3.4 VERIFY: correr pruebas API/seguridad y actualizar `docs/rook/api.md`.

## Corte 4: Gateway y variantes de providers

- [ ] 4.1 RED: probar JSON/SSE OpenAI/Anthropic, fallos/desconexión, OpenAI key/Codex OAuth, Ollama local sin clave/Cloud Bearer y demás providers.
- [ ] 4.2 GREEN: completar gateway/rutas y `crates/infrastructure/providers-*/src/**` vía puertos, preservando IDs y errores.
- [ ] 4.3 REFACTOR: separar Codex del CRUD, ocultar secretos en logs y actualizar `docs/rook/providers.md`.
- [ ] 4.4 VERIFY: correr pruebas focalizadas con dobles deterministas y sin credenciales reales.

## Corte 5: Routing, combos y capacidades de gestión

- [ ] 5.1 RED: probar allowlists, default/model routing, combos/failover, aliases, uso/costo/audit/provider-signals, cache/límites, cuotas y circuitos.
- [ ] 5.2 GREEN: integrar `rook-usecases`, `rook-core` y adaptadores SQLite; completar módulos de routing y handlers bajo `apps/rook/src/**`.
- [ ] 5.3 REFACTOR: verificar atribución y no-contacto al provider tras rechazo; actualizar docs de API/configuración.
- [ ] 5.4 VERIFY: correr pruebas de casos de uso, adaptadores y contratos HTTP.

## Corte 6: Flujos del dashboard Inertia

- [ ] 6.1 RED: añadir pruebas de interacciones para providers, API keys, combos/aliases, modelos, uso/costos, cache, límites, settings y estados carga/vacío/error/denegación/recuperación.
- [ ] 6.2 GREEN: completar `apps/rook/resources/js/pages/**` con props de casos de uso y mutaciones con sesión/CSRF.
- [ ] 6.3 REFACTOR: validar i18n `en`/`es`, teclado/foco, secretos y documentar cambios en `apps/rook/README.md`.
- [ ] 6.4 VERIFY: ejecutar Vitest/typecheck/build y E2E solo con los prerrequisitos documentados.

## Corte 7: Migración funcional SQLite y rollback

- [ ] 7.1 Confirmar migradores, secretos/Codex, sesiones y lectura de `rook-old` tras escrituras; bloquear corte sin evidencia.
- [ ] 7.2 RED: en `crates/infrastructure/db-migration/tests/**`, probar backup, origen intacto, datos/relaciones/IDs, secretos, sesiones, reintentos y fallos con SQLite temporal.
- [ ] 7.3 GREEN: implementar `crates/infrastructure/db-migration/src/cutover.rs` y comando offline en `apps/rook/src/main.rs` / `data_migration.rs`.
- [ ] 7.4 REFACTOR: validar integridad, lectura, rollback e informe sin secretos; usar solo bases temporales.
- [ ] 7.5 VERIFY: correr pruebas de migración; todo mismatch debe dejar `ready_for_cutover = false` y origen intacto.

## Corte 8: Preparación de release y corte autorizado

- [ ] 8.1 Documentar backup, preflight, canary y rollback en `docs/rook/deployment.md`; mantener `apps/rook-old` intacto.
- [ ] 8.2 VERIFY: ejecutar gates de formato, Clippy, tests, auditoría, dashboard y protocolo; registrar evidencia G0/G1/G2 y pendientes.
- [ ] 8.3 Bloquear tráfico/cutover y retiro de `rook-old` hasta demostrar paridad, datos recuperables y rollback; exigir autorización operativa.

## Orden y decisión previa

Completar cortes 1–7 antes del 8. Aprobado: `feature/rook-laravel-rust-rewrite` parte de `main`; esta aplicación usa `feature/rook-laravel-rust-cut-1` apilada sobre el commit `9779001b`. Preservar intactos los cambios locales del worktree original.
