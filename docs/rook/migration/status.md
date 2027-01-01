# Estado de la migración de Rook a Laravel Rust

Actualizado: 2026-12-17

## R00 — Congelar la referencia

| SHA base | SHA candidato | Hash de fixtures |
|---|---|---|
| `4cd7eb6a940edf5854d41a269666df61a2576297` | Igual al baseline; aún no hay cambios de candidato | N/A — fixtures se crearán en R01 |

### Entorno

- Host: macOS `Darwin arm64`.
- Rust/Cargo: `1.100.1`; Node: `v26.13.1`; pnpm: `12.23.0`; just: `1.59.0`.
- El worktree `feature/rook-laravel-rust-rewrite` estaba limpio al fijar la base; `main` conserva el mismo commit.
- No se sustituyó `HOME`; el aislamiento se hizo con `ROOK_CONFIG` y una base SQLite bajo el scratch de sesión, sin escribir en el home del usuario.
- Se revisó <https://laravel.com/rust>; el framework está en beta y está construido sobre Axum/Tokio. Las APIs exactas del paquete quedan sujetas a resolver e inspeccionar la versión bloqueada en R02.

### Verificado

- `pnpm --filter @dallay/rook-dashboard run build` — PASS; Vite 7.3.8 transformó 3.213 módulos y compiló el dashboard Vue existente.
- `cargo metadata --locked --format-version 1` — PASS; 555 paquetes y 50 miembros del workspace.
- `cargo build --locked --release -p rook` — PASS en 14,74 s.
- SHA-256 del binario base `target/release/rook`: `5d3b1447f05c3fa1921e6769661ef50d4ae0baef1c5bf8a0a377914bd002547a`.
- `rook --help`, `rook admin --help`, `rook db --help`, `rook init --help` — PASS; la CLI expone `init`, `admin`, `seed-admin` y `db`.
- `target/release/rook init --dir "$JUNIE_TMPDIR/rook-r00.NRsOk7" --no-codex` — PASS; config, SQLite y `.env` quedaron bajo el scratch; `.env` se creó con permisos `0600` y la base usa una ruta dentro del mismo directorio.
- El servidor inició en loopback desde un directorio de trabajo vacío, con `ROOK_CONFIG` aislado y `sandbox-exec` denegando `network-outbound`. No hay proveedores configurados ni se hizo una llamada externa.
- `rook db status` — PASS; muestra `V0` a `V16` aplicadas (17 migraciones) y versión actual 16.
- La instalación limpia informa `is_initialized=false` y `admin_user_exists=true`; las rutas protegidas responden `503 bootstrap_required` hasta completar el bootstrap.
- `GET http://127.0.0.1:3773/health` — HTTP 200.
- SIGTERM completó el cierre ordenado; no quedó ningún proceso del servidor.

### Fallos, bloqueos y pruebas pendientes

- La herramienta `defuddle parse https://laravel.com/rust --md` no pudo cargar el módulo global que falta. Se leyó la página oficial con el extractor URL disponible; esto no bloqueó el baseline.
- No se observó un fallo de build ni runtime en el smoke acotado R00. Ese checkpoint no cubrió login, providers ni gateway; R01 captura esos journeys con datos sintéticos y un upstream local. Los journeys completos de CLI siguen pendientes.
- El aislamiento de red se verificó con `sandbox-exec`; no se probó ninguna integración externa.

### Cambios de comportamiento

- Ninguno. Este checkpoint solo compiló y ejecutó el baseline en un worktree aislado y un store descartable.

### Evidencia y próxima tarea

- Este archivo registra resultados saneados; el store SQLite temporal y los secretos generados permanecen bajo `$JUNIE_TMPDIR/rook-r00.NRsOk7` y no se usarán como datos de migración.
- Próximo al cierre de R00: completar R01 con capturas reproducibles y, después, probar el framework candidato en R02.

## R01 — Crear el oráculo diferencial (completado para el baseline)

| SHA base | SHA candidato | Hash de fixtures base |
|---|---|---|
| `4cd7eb6a940edf5854d41a269666df61a2576297` | Sin cambios de candidato | `bd2e0172436f9d9b4229074a45af18f2f46e8135f3681eb1fdcf8a5dfd61e067` (`rook-baseline-core.json`) |

### Inventario y comportamiento observado

- `docs/rook/migration/parity.json` registra 20 grupos de rutas backend, 16 rutas Vue, CLI, ciclo de vida, precedencia de configuración y las 17 migraciones Refinery (`V0`–`V16`). Mantiene las discrepancias documentadas separadas del comportamiento real.
- Fixture de 14 probes capturada desde el binario base en dos stores SQLite independientes: C01/C06 registran health, bootstrap, CSRF, fallback HTML y redirect; C02 confirma management sin sesión y chat sin API key con `401`, sin filas de uso.
- C03 JSON y C04 SSE responden `200`; el upstream local recibe tres solicitudes autorizadas con `gpt-4o` resuelto a `gpt-4o-2024-05-13`. C05 recibe `500` del upstream, devuelve `503 all_providers_exhausted` y persiste un outcome `failure` sin tokens.
- La fixture redacciona IDs y timestamps dinámicos de cuerpos JSON/SSE; guarda solo headers permitidos, solicitudes sintéticas saneadas y campos estables de `usage_history`. No se llamó a proveedores externos.
- La respuesta pública de bootstrap contiene solo `is_initialized=false` y `admin_user_exists=true`; no incluye el setup token.
- El alias sembrado `gpt-4o` se resolvió a `gpt-4o-2024-05-13`; S06 confirmó que `alias` es clave primaria global y que `provider_id` es metadata de administración, no un filtro en la resolución de solicitudes. La discrepancia quedó documentada sin alterar el comportamiento observado por R01.
- Los cuerpos guardados contienen health y errores sintéticos; las respuestas HTML se comparan solo por status y `Content-Type`. El harness no persiste hashes/tamaños de cuerpo por defecto y limita las conexiones a loopback.
- El fallback API a `index.html` queda confirmado como defecto del baseline. R02 requiere que la API desconocida no devuelva el HTML de la SPA.

### Verificación

- `cargo test --locked -p transport-axum --test gateway_e2e` — PASS: 93 tests; upstreams de prueba locales y deterministas cubren JSON/SSE, protocolos, herramientas, fallos y accounting dentro del stack actual.
- `python3 dev/rook/capture_gateway.py --rook-binary target/release/rook --probes docs/rook/migration/probes.json --output "$JUNIE_TMPDIR/rook-r01-baseline.json"` — PASS: dos capturas de baseline con stores independientes, upstream local y evidencia SQLite equivalente.
- `python3 -m unittest discover -s dev/rook -p 'test_*.py'` — PASS: 15 tests; status/header, orden SSE, normalización/redacción, evidencia upstream y persistencia, restricción loopback, cobertura del inventario y aislamiento del entorno hijo.
- `python3 dev/rook/parity.py compare --cases docs/rook/migration/probes.json --inventory docs/rook/migration/parity.json --expected docs/rook/migration/fixtures/rook-baseline-core.json --actual "$JUNIE_TMPDIR/rook-r01-baseline.json"` — PASS: capturas equivalentes y gate de inventario aceptado.
- `python3 -m json.tool` para `parity.json`, `probes.json` y la fixture — PASS.
- `pnpm exec markdownlint-cli2 'docs/rook/migration/status.md' 'dev/rook/README.md' '.agents/rpi/plan/tasks/rook-laravel-rust-rewrite.md'` — PASS; exit 0, sin incidencias.

### Pendiente y próxima tarea

- La captura base R01 está completa para 14 probes. La paridad contra Laravel sigue pendiente hasta migrar los journeys correspondientes.
- S01 ya integra shell, bootstrap y auth en el composition root Laravel; S02–S09 deben completar las rutas cubiertas por el oráculo R01.

## R02 — Probar Laravel Rust (probe aislado validado; sin cutover)

### Resultado técnico

- En R02, `laravel-rust = "=0.1.1"`, `default-features = false`, solo era dev-dependency de `rook`; S01 lo promueve a dependencia normal. El package declara MSRV `1.99`; Rust `1.100.1` compila. La prueba no activa el adapter SQLite de Laravel; `cargo tree -p rook -i sqlx` confirmó que `sqlx` no está resuelto para Rook.
- No se añadió una dependencia directa `sha2`: Laravel comparte `sha2 0.11.1` con crates Rook existentes; el lock del workspace ya conserva además `sha2 0.10.9` de la tabla compartida.
- Durante R02, `apps/rook/tests/laravel_streaming.rs` montó una app Laravel aislada y probó por TCP `/health` y `/v1/chat/completions` con un upstream mock inyectado. En ese checkpoint no registraba rutas en el binario productivo ni cambiaba `main.rs`.
- `Streamed::new` entrega eventos incrementalmente; las pruebas dividen UTF-8 y delimitadores SSE entre chunks, conservan un frame malformado byte por byte y cancelan el productor al desconectar el cliente. `Streamed::channel` aplica backpressure después de 16 chunks; una prueba TCP adicional deja de leer tras abrir una respuesta de 32 chunks de 1 MiB y verifica que el productor se detiene y continúa al reanudar la lectura.
- Por TCP, la ausencia de stream devuelve `502` antes de headers SSE; el timeout de primer evento devuelve `504` y libera el receiver upstream. Un error posterior a un evento leído se observa como fallo de body en el siguiente read.
- Shutdown ordenado espera que un stream activo termine, drena el evento final, termina el servidor y rechaza nuevas conexiones.
- El build Vue completo se generó con Vite y `rust-embed` incorporó `dashboard/dist` al binario de prueba Laravel, tanto en modo debug como release. Desde un cwd temporal vacío, el test sirve un deep link y un bundle JavaScript; `/v1/unknown` devuelve `404` y no el body de `index.html`. Este artefacto es el ejecutable de prueba Laravel, no `target/release/rook`.

### Verificación

- `pnpm --filter @dallay/rook-dashboard run build` — PASS; Vite 7.3.8 construyó el dashboard completo.
- `cargo test --locked -p rook --test laravel_streaming` — PASS: 11 tests.
- `cargo test --release --locked -p rook --test laravel_streaming dashboard_is_embedded_and_served_from_empty_working_directory -- --exact` — PASS: 1 test en perfil release.
- `cargo fmt --all -- --check` — PASS.
- `cargo clippy --locked -p rook --test laravel_streaming -- -D warnings` — PASS.
- `bazel test //apps/rook:laravel_streaming --lockfile_mode=error --test_output=errors` — PASS: target compila y pasa; usó el `dashboard/dist` producido previamente por Vite.
- `bazel mod deps --lockfile_mode=error` — PASS.
- Comparación de locks: las 748 entradas de `Cargo.lock` también están en `Cargo.Bazel.lock`; Bazel solo añade el meta-paquete local `direct-cargo-bazel-deps`, no crates publicados adicionales.
- `pnpm exec markdownlint-cli2 'docs/rook/migration/status.md' '.agents/rpi/plan/tasks/rook-laravel-rust-rewrite.md'` — PASS: 0 issues.
- `git diff --check` — PASS.
- `cargo tree --locked -p rook --edges normal,dev -i laravel-rust` — PASS; Laravel aparece solo como dev-dependency.
- `cargo tree --locked -p rook -i sqlx` — confirmó que `sqlx` no está en el grafo; Cargo devuelve exit 101 cuando no encuentra el package solicitado.

### Resolución Bazel y cooldown

- `.cargo/config.toml` exige 14 días. Para evitar el repin de versiones recientes que aparecía desde el Bazel lock anterior, inicialicé `Cargo.Bazel.lock` desde el `Cargo.lock` resuelto bajo ese cooldown y ejecuté `just bazel-sync` sin cambiar la ventana.
- La resolución resultante mantiene `laravel-rust 0.1.1`, `jiff 1.0.3` y `gimli 0.34.0`; no selecciona `jiff 1.1.1` ni `gimli 0.34.1`. `third_party/dbus-secret-service/BUILD.bazel` también refleja `zeroize 1.9.1`, la versión del lock. Los locks de Bazel y el BUILD generado deben revisarse junto con los manifiestos.
- `bazel mod deps --lockfile_mode=error` valida los locks actuales. `just bazel-check` compara además los locks con `HEAD`; esa comparación seguirá viendo el cambio intencional mientras permanezca sin commit, y no se creó ningún commit.

### Estado de paridad

- R02 no cambió producción; S01 sí migró el arranque en `server.rs` al application builder Laravel. `transport-axum` queda como dev-dependency para tests legacy y no aparece en el grafo normal de `rook`.
- El baseline devuelve `200 text/html` para una API desconocida. El binario Laravel de S01 devuelve `404` y no el body de `index.html` para `/v1/unknown`.
- S01 está completado para bootstrap, autenticación, sesión, CSRF y shell; S02–S09 y la paridad global siguen pendientes.

## S01 — Integrar shell y autenticación Laravel (completado)

### Resultado técnico

- `apps/rook/src/server.rs` inicia `laravel::Application`, conserva la señal de shutdown y drena el servidor antes de cerrar SQLite y la tarea periódica de retención. El grafo normal de dependencias de `rook` ya no incluye `transport-axum`; las referencias restantes son pruebas legacy con `cfg(test)`.
- `apps/rook/src/app.rs` registra `/health`, `GET /api/bootstrap/status`, `POST /api/bootstrap/setup`, `GET/POST /login`, `GET /api/me`, `POST /logout` y los assets del dashboard. `/dashboard` redirige a `/dashboard/`; el fallback SPA solo se aplica a rutas del dashboard y APIs desconocidas conservan 404.
- El guard CSRF Laravel conserva formato, expiración, firma HMAC, binding a `auth_token` y cookies del guard anterior. Una prueba verifica tokens en ambas direcciones; auth y setup exigen double-submit cookie/header.
- Bootstrap valida que API keys estén habilitadas antes de escribir la contraseña. `set_password_hash_if_unset` usa un `UPDATE ... WHERE password_hash IS NULL` atómico en SQLite; solicitudes simultáneas producen un único 200 y un 409.
- El journey TCP comprueba setup, login, `/api/me`, expiración de sesión, logout y rechazo CSRF. Playwright prueba con Chromium desktop y Pixel 7 el login por teclado, acceso a `/dashboard/settings` y refresh directo; las seis capturas saneadas están en `docs/rook/migration/screenshots/s01/`.

### Verificación

- `cargo test --locked -p rook` — PASS: 212 tests pasaron, 5 ignorados, 0 fallos.
- `cargo test --locked --manifest-path crates/application/rook-usecases/Cargo.toml setup_allows_only_one_concurrent_initialization` y `cargo test --locked --manifest-path crates/infrastructure/auth-sqlite/Cargo.toml user_repository_initial_password_is_claimed_once_across_connections` — PASS.
- `cargo clippy --locked -p rook --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `pnpm --filter @dallay/rook-dashboard run typecheck` y Biome sobre los dos archivos Playwright — PASS.
- `pnpm --filter @dallay/rook-dashboard exec playwright test -c playwright.laravel.config.ts` con las URLs de prueba apuntando a `http://localhost:38122` y credenciales sintéticas — PASS: 2 tests; Desktop Chrome y Pixel 7.
- `cargo tree --locked -p rook --edges normal` — PASS; no contiene `transport-axum`.
- `cargo build --locked --release -p rook` y `bazel build //apps/rook:rook_bin --lockfile_mode=error` — PASS.
- `bazel test //apps/rook:laravel_auth --lockfile_mode=error --nocache_test_results --test_output=summary` — PASS: 1/1 target.

### Estado actual y próxima tarea

- S01 no afirma paridad de APIs no migradas. S02 completa el ciclo de una conexión OpenAI con API key y S03 el ciclo de claves de cliente; S04–S09 y la comparación global de R01 siguen pendientes.
- Próximo: iniciar S04, conectando un cliente real local con una clave y un modelo configurados en Laravel.

## S02 — Gestionar conexiones de proveedor (completado para OpenAI API-key)

### Resultado técnico

- `apps/rook/src/providers.rs` registra catálogo y rutas CRUD/test cuando `usecases.manage_connections` está disponible. Las lecturas requieren una sesión válida; las mutaciones también requieren CSRF. Con `provider_crud.enabled = false`, las rutas no se montan.
- El adapter convierte los DTOs existentes y delega validación, cifrado, persistencia y actualización del registro a `ManageConnections`. Las respuestas conservan `credentials: {}` y omiten campos OAuth opcionales cuando no aplican.
- El health check guardado busca el provider dinámico por `ConnectionId`: `build_provider_from_connection_with_policy` registra el adapter con ese UUID. El test RED con el lookup previo por `provider_runtime_id` devuelve HTTP 404; el mismo test pasa después de la corrección.
- El dashboard mantiene el ciclo del formulario inerte mientras carga la conexión y los descriptores; al guardar una edición, `ProviderDetailsView` actualiza la fila antes de cerrar el diálogo.
- El test TCP cubre autorización, CSRF, catálogo, credenciales 401/200 sin persistencia previa, create/test/edit/desactivar, conflicto por timestamp obsoleto, credencial cifrada y recuperación tras reiniciar. También verifica delete y el gate de `provider_crud`.
- Playwright completa el journey en Chromium desktop y Pixel 7. Captura el catálogo vacío antes de crear, la conexión desactivada después y su visibilidad en el catálogo. Las capturas están en `docs/rook/migration/screenshots/s02/`.

### Verificación

- `cargo test --locked -p rook -p rook-usecases` — PASS; todas las suites de ambos paquetes, incluidas las pruebas TCP de Laravel. La prueba de feature gate pasa 1/1; con el gate temporalmente retirado falla con 401 en vez de 404.
- `cargo clippy --locked -p rook --all-targets -- -D warnings` y `cargo fmt --all -- --check` — PASS.
- `pnpm --filter @dallay/rook-dashboard run build` y `pnpm --filter @dallay/rook-dashboard run typecheck` — PASS; `pnpm --filter @dallay/rook-dashboard exec vitest run src/components/AddProviderDialog.spec.ts src/views/ProviderDetailsView.spec.ts` — PASS: 60 tests.
- Biome sobre los seis archivos Vue/TypeScript afectados — PASS.
- `pnpm --filter @dallay/rook-dashboard exec playwright test -c playwright.laravel.config.ts` — PASS: 2 journeys, Chromium desktop y Pixel 7.
- `bazel test //apps/rook:laravel_providers --nocache_test_results --lockfile_mode=error` — PASS: 1/1 target; se proporcionaron variables de cifrado sintéticas para el test aislado.
- `git diff --check` — PASS.

### Límites y siguiente checkpoint

- El upstream de prueba solo acepta loopback y claves sintéticas; no hubo llamadas a proveedores reales ni datos persistentes de usuario.
- El spec intercepta `GET /api/codex/accounts` para aislar S02; la ruta Codex, OAuth y otros journeys de proveedores siguen pendientes de S05. S04–S09 y la paridad global de los 14 probes R01 siguen abiertos.

## S03 — Administrar claves de cliente en Laravel (completado)

### Resultado técnico

- `apps/rook/src/api_keys.rs` registra el catálogo de modelos y las seis rutas de claves cuando `usecases.manage_api_keys` está disponible. Lecturas requieren una sesión válida; mutaciones también requieren CSRF.
- El adapter convierte DTOs y delega CRUD, scopes, tiers, expiración, restricciones de modelos/proveedores, hash y rotación a `ManageApiKeys`. Solo create/rotate devuelven `plaintextKey`; list/detail/update no exponen el secreto ni su hash. La paginación limita `limit` a `1..=100` y normaliza `offset` a cero o más.
- `GET /v1/models` autentica `Bearer` y `X-API-Key`, exige `chat:read` o `admin`, filtra por restricciones permitidas y aplica el bucket de minuto por key ID y tier. Incluye aliases `rook/*` que `visible_combo_aliases` autoriza y marca su fuente como `combo_alias`. Las respuestas HTTP incluyen `x-ratelimit-limit`, `x-ratelimit-remaining` y `x-ratelimit-reset`; al agotar el bucket responde `429`, `Retry-After` y el cuerpo legado `RATE_LIMITED`.
- La capacidad por tier coincide con el limiter legado. `requests_per_day` sigue reservado y no se aplica; la administración independiente de reglas en `/api/rate-limits` no forma parte de S03.
- Playwright completa desde Vue la creación, scopes/tier, edición, rotación y revocación. Un defecto reproducido cerraba el diálogo y borraba el secreto nuevo al rotar; el diálogo ahora permanece abierto hasta que el usuario confirma `Done`.

### Verificación

- `cargo test --locked -p rook --test laravel_api_keys` — PASS: 1 journey TCP cubre autorización/CSRF, CRUD, saneamiento de respuestas, scope `403`, clave antigua `401`, headers de límite y respuesta `429`. La prueba unitaria en `api_keys.rs` confirma que se publican solo los aliases visibles permitidos.
- `cargo test --locked -p rook -p rook-usecases` con `ENCRYPTION_PASSPHRASE` y `ENCRYPTION_SALT` sintéticos — PASS; todas las suites de ambos paquetes.
- `cargo clippy --locked -p rook --all-targets -- -D warnings` y `cargo fmt --all -- --check` — PASS.
- `bazel test //apps/rook:laravel_api_keys --lockfile_mode=error --nocache_test_results --test_output=summary` — PASS: 1/1; Bazel emitió una advertencia no bloqueante sobre el tamaño de timeout declarado para tests.
- `pnpm --filter @dallay/rook-dashboard run build`, `run typecheck` y Biome sobre los archivos Vue/Playwright afectados — PASS.
- Playwright `laravel-api-keys.spec.ts` — PASS: 2/2, Desktop Chrome y Pixel 7. El servidor usa loopback y `tmp/rook-s03-verify.db` aislado.

### Límites y siguiente checkpoint

- `/v1/models` se probó con el store sin conexiones para comprobar auth, scopes, cuerpo OpenAI-compatible y rate-limit headers; el filtrado de aliases permitidos tiene prueba unitaria. La consulta de catálogo físico con un proveedor conectado y los endpoints JSON/SSE de generación pertenecen a S04.
- No se migraron `/api/rate-limits`, las cuotas diarias reservadas, ni los journeys de S04–S09. La comparación completa del candidato con los 14 probes R01 sigue pendiente.

## S04 — Enrutar chat y exponer accounting en Laravel (completado para Chat Completions)

### Resultado técnico

- `apps/rook/src/gateway.rs` monta `POST /v1/chat/completions` en Laravel. Exige una API key válida y scope `chat:write` (o `admin`), aplica el limiter por tier, adjunta restricciones a `CompletionRequest` y conserva el adapter OpenAI compartido.
- JSON y SSE responden desde el router activo. El streaming conserva frames OpenAI, entrega `[DONE]`, incluye usage de stream y se cancela al desconectarse el cliente antes de que el upstream envíe headers.
- Los errores del provider conservan status/código OpenAI pero usan mensajes públicos estáticos; el texto arbitrario del upstream no se devuelve al cliente.
- `apps/rook/src/usage.rs` monta `GET /api/usage`, `/api/usage/summary` y `/api/usage/cost`, todos protegidos por sesión administrativa y con filtros/paginación compatibles. `RookUsecases` recibe el mismo `UsageRecorder` SQLite que usa el gateway.
- `openai-compat-transport` comparte DTOs y conversiones de wire OpenAI entre Laravel y `transport-axum`, sin importaciones de source entre paquetes ni dependencia del adapter Axum.
- El recorrido TCP configura desde Laravel una conexión OpenAI `o1-preview`, habilita un grant loopback ligado al UUID de conexión, crea una clave sintética y verifica el catálogo, chat JSON/SSE, fallo upstream y accounting. La prueba confirma 2 requests exitosos y 1 fallido; la llamada cancelada mientras esperaba headers no crea una fila.
- El dashboard existente muestra usage, tokens y costos desconocidos; no se modificó la UI. La fixture no declara precio para `o1-preview`, así que `/api/usage/cost` informa 0 costos conocidos y 2 desconocidos en la comprobación previa al fallo.

### Verificación

- `cargo test --locked -p transport-axum openai_adapter_tests` — PASS: 8 tests sobre el adapter OpenAI compartido.
- `cargo test --locked -p rook --test laravel_gateway` — PASS: 3 tests TCP, incluyendo auth, catálogo conectado, JSON/SSE, fallo y cancelación.
- `cargo clippy --locked -p rook -p rook-usecases -p transport-axum -p openai-compat-transport -p oauth-callback-page --all-targets -- -D warnings` y `cargo fmt --all -- --check` — PASS.
- `bazel test //apps/rook:laravel_gateway --lockfile_mode=error --nocache_test_results --test_env=ENCRYPTION_PASSPHRASE=… --test_env=ENCRYPTION_SALT=…` — PASS: 1/1; locks sincronizados bajo el cooldown configurado.
- `pnpm --filter @dallay/rook-dashboard exec vitest run` — PASS: 572 tests en 56 archivos; typecheck y Biome PASS.
- `python3 dev/bazel/generate_build_files.py --check` — PASS: 52 paquetes generados sin drift.

### Límites y siguiente checkpoint

- El upstream de prueba fue Wiremock en loopback con respuestas/credenciales sintéticas; no se contactaron proveedores externos. La verificación de costo es de señal “desconocido”, no de una tarifa real.
- S04 cubre `/v1/chat/completions`; otros protocolos, fallos tras emitir frames y la paridad de los 14 probes R01 siguen pendientes. No se ejecutó `just ci-local` ni la CI completa.
- S05 está completado; S06 se registra a continuación y S07 es el siguiente checkpoint.

## S05 — Integrar OAuth y cuentas Codex en Laravel (completado)

### Resultado técnico

- `apps/rook/src/oauth.rs` registra autorización, estado de flujo/conexión, refresh, disconnect y callback. Las operaciones de gestión requieren sesión administrativa y CSRF en mutaciones; el callback es público porque el redirect externo no envía la cookie `SameSite=Strict`, y el use case valida `state` de un solo uso y PKCE antes de procesar el código.
- OAuth responde `Cache-Control: no-store`; el callback también envía CSP restrictiva, `Referrer-Policy: no-referrer` y `X-Content-Type-Options: nosniff`. Solo sirve una página HTML estática; no refleja query parameters ni tokens.
- `apps/rook/src/codex.rs` registra lista, inicio, cancelación y desconexión de cuentas. Todas las rutas requieren sesión; mutaciones requieren CSRF; respuestas `no-store` y errores usan códigos estáticos sin secretos.
- Los adapters reutilizan `ManageConnections` y `CodexAccountsPort`. `oauth-callback-page` comparte el callback accesible entre transportes; `openai-compat-transport` conserva un solo adapter OpenAI para Laravel y Axum.
- El test de Authorization Code usa Wiremock loopback para token y userinfo de Azure; el override de userinfo rechaza hosts remotos y solo acepta HTTP loopback. La prueba cubre exchange, userinfo, cifrado de tokens/client secret/email, DTOs redactados y desconexión sin contactar proveedores externos; el refresh concurrente consume un solo refresh token en un endpoint loopback demorado.
- Las pruebas HTTP también cubren sesión/CSRF ausentes, callback cancelado, replay de state, OAuth pending/connected, cuenta Codex deshabilitada y el ciclo Codex start/poll/cancel/disconnect con un puerto fake. RED→GREEN: sin `codex::register`, la lista devuelve `404` en lugar de `401`; al restaurar la ruta, la suite Laravel pasa 5/5. No se llamó a proveedores externos.
- El diálogo del provider ahora recibe `providerKind` también al crear desde una vista de detalle; antes se abría el formulario genérico sin el tipo seleccionado. Vite conserva el `Host` `localhost` del navegador al proxyear, porque el backend rechaza el `Host` loopback del target reescrito.

### Verificación

- `cargo test --locked -p rook --test laravel_gateway --test laravel_oauth` — PASS: 3 + 5 tests TCP.
- `cargo test --locked -p rook-usecases --test oauth_flows` — PASS: 27 tests; `cargo test --locked -p transport-axum openai_adapter_tests` — PASS: 8; `cargo test --locked -p transport-axum oauth_callback::tests` — PASS: 12.
- `cargo clippy --locked -p rook -p rook-usecases -p transport-axum -p openai-compat-transport -p oauth-callback-page --all-targets -- -D warnings` y `cargo fmt --all -- --check` — PASS.
- `bazel test //apps/rook:laravel_gateway //apps/rook:laravel_oauth --lockfile_mode=error --nocache_test_results --test_env=ENCRYPTION_PASSPHRASE=… --test_env=ENCRYPTION_SALT=…` — PASS: 2/2 con valores sintéticos.
- `pnpm --filter @dallay/rook-dashboard exec vitest run` — PASS: 572 tests; typecheck y Biome PASS.
- Playwright Chromium: los 9 tests previos de `providers.spec.ts` pasan; el nuevo test `opens the selected provider's OAuth form from its detail view` pasa 1/1 con backend Laravel aislado.
- `python3 dev/bazel/generate_build_files.py --check`, Markdownlint de API/ledger/RPI y `git diff --check` — PASS; 52 paquetes generados, sin drift ni errores.

### Límites y siguiente checkpoint

- Los endpoints OAuth provider/token/userinfo/revoke se interceptaron en loopback con credenciales sintéticas; Codex usa un fake `CodexAccountsPort`, no el listener real de `127.0.0.1:1455`.
- El callback público es una excepción limitada a un flujo iniciado por una sesión administrativa: no lee ni modifica recursos sin validar state y PKCE. No se ejecutó `just ci-local` ni la CI completa.
- Próximo: S06; continuar después la paridad global de los 14 probes R01.

## S06 — Integrar aliases, combos y resiliencia en Laravel (completado)

### Resultado técnico

- `apps/rook/src/aliases.rs` monta el CRUD de aliases de modelo; `apps/rook/src/combos.rs` monta CRUD de combos, aliases virtuales `rook/*`, lectura de resiliencia y reset de circuit breaker. Las lecturas requieren sesión administrativa; las mutaciones requieren sesión y CSRF.
- Los DTOs mantienen el contrato Axum: aliases camelCase, lista de combos bajo `combos`, campos de step camelCase, alias virtuales snake_case y estado de circuito `circuit_states`. Se conservan validaciones de UUID, estrategia `priority` case-insensitive, alias reservado, errores de conflicto y códigos HTTP.
- S06 confirmó que `model_aliases.alias` es clave primaria global; `provider_id` se conserva como metadata de administración y no restringe la resolución de requests, que ocurre antes de seleccionar provider. El contrato quedó alineado en el modelo, repositorio, use case y `docs/rook/api.md`.
- El journey TCP configura dos conexiones OpenAI con grants loopback por UUID, falla el upstream primario y comprueba la respuesta del secundario por combo; además verifica alias de modelo, atribución del modelo canónico, métricas de fallo y reset. No se conectó a proveedores reales.
- Playwright recorre las pantallas existentes de alias, combos y resiliencia en Desktop Chrome y Pixel 7 usando API mock; las pruebas TCP separadas validan el backend Laravel real. Se añadió cobertura Vitest de refresh tras reset.

### Verificación

- `cargo test --locked -p rook --test laravel_gateway` — PASS: 6/6; incluye CRUD/auth/CSRF, failover primario→secundario, consulta de métricas y reset.
- `cargo fmt --all -- --check` y `cargo clippy --locked -p rook -p rook-usecases -p transport-axum -p alias-sqlite --all-targets -- -D warnings` — PASS.
- Vitest focal de `CombosView`, `ModelAliasesView` y `ResilienceView` — PASS: 22 tests; dashboard typecheck y Biome — PASS.
- Playwright `laravel-s06.spec.ts` — PASS: 2/2, Desktop Chrome y Pixel 7.

### Límites y siguiente checkpoint

- El browser test intercepta las APIs con datos sintéticos; la ruta HTTP real y el failover se comprueban en el test TCP con Wiremock loopback. No se ejecutó `just ci-local`, Bazel ni CI completa.
- Próximo: S07; continuar después la paridad global de los 14 probes R01.

## S07 — Validar usage, costos, auditoría, cuotas y telemetría (completado)

### Resultado técnico

- `GET /api/usage`, `/summary` y `/cost` conservan sesión administrativa, filtros existentes y paginación. El filtro rechaza fechas invertidas con HTTP `400 INVALID_DATE_RANGE` y el envelope legado `{error, code}`.
- Laravel monta `GET /api/providers/quota` detrás de sesión y mantiene el DTO existente: conteos por provider/ventana, costos conocidos/desconocidos, umbrales locales, observaciones upstream y tendencia. Sin conexiones, las ventanas informan `no_data`; con tráfico S04 informan tres requests y costo desconocido porque la fixture no incluye tarifa.
- Laravel monta `/api/telemetry/summary`, `/{provider}` y `/{provider}/latency` con sesión administrativa, como exige la clasificación Management del runtime Axum; la vista consume el mismo DTO. Cuando telemetry está deshabilitada devuelve HTTP `501`; sin observaciones para un provider devuelve `404`.
- `/api/rate-limits` ofrece CRUD/status bajo sesión y CSRF en mutaciones. El store y sus contadores son in-memory como en el adapter legacy; las reglas se aplican tras autenticar en `/v1/models` y `/v1/chat/completions`, con `429`, `Retry-After` y headers administrativos.
- Las pruebas reconcilian tres requests S04 con historial, filtros, summary/cost, cuota, telemetría y tres filas audit. El journey S06 produce dos filas audit con `combo_step_index` 0/1 y ahora registra telemetry para fallo primario y éxito secundario.
- La auditoría no tiene endpoint ni vista en el contrato legado; se verifica por filas SQLite y no se añadió una API nueva. El sweep existente elimina registros de uso y quota observations antiguos; una prueba integrada confirma que elimina los dos vencidos y conserva los dos recientes.

### Verificación

- `cargo test --locked --offline -p rook --test laravel_gateway` — PASS: 8/8; cubre usage vacío/filtrado/rango inválido, cuota vacía y con tráfico, telemetry disponible/deshabilitada/no encontrada, CRUD/enforcement de rate-limit y tráfico/audit/telemetry del fallback.
- `cargo test --locked --offline -p rook -p rook-usecases` — PASS; todas las suites reportadas pasaron, incluidos tests de retención y uso; algunos tests están intencionalmente ignorados.
- `cargo build --locked --offline -p rook`, rustfmt y Clippy `-D warnings` sobre `rook`, `rook-usecases`, `transport-axum` y `alias-sqlite` — PASS.
- Vitest focal de ocho vistas S06/S07 — PASS: 45 tests; typecheck y Biome — PASS. Playwright S06 — PASS: 2/2 (Desktop Chrome, Pixel 7), con APIs interceptadas; backend se verifica por TCP separado.
- Markdownlint, validación JSON, BUILD generator (52 paquetes, sin drift) y `git diff --check` — PASS.

### Límites y siguiente checkpoint

- Las pruebas de provider usaron solo Wiremock loopback y valores sintéticos; no hubo llamadas externas. Los tests del dashboard usan mocks de API. No se ejecutó `just ci-local`, Bazel test ni la CI completa.
- R01 aún requiere comparar la fixture completa de 14 probes con Laravel.

## S08 — Migrar el cache y su administración (completado)

### Resultado técnico

- `apps/rook/src/cache.rs` registra en Laravel las cinco rutas Axum de estadísticas, listado/detalle de firmas, invalidación individual y limpieza total. Las lecturas requieren sesión administrativa; las mutaciones requieren sesión y CSRF. `cache.enabled = false` conserva las rutas y usa `NoOpCache`, con métricas/listado vacíos y limpieza idempotente.
- `CacheKey` usa la firma semántica como identidad de entrada e incluye `api_key_id` y providers permitidos; el `request_id` se conserva para trazabilidad, pero no impide hits entre solicitudes equivalentes. El modelo, los mensajes y los parámetros también componen la firma.
- `RouteRequest` recibe el TTL de `config.cache.ttl()`. En un hit conserva el contenido y genera el ID de respuesta de la solicitud actual; el objeto almacenado no se modifica.
- El journey con provider Wiremock loopback verifica stream bypass, dos fallos sin cachear, miss/hit, expiración real, aislamiento entre dos claves, detalle y eliminación de firmas, invalidación idempotente y clear-all. El hit incrementa métricas, pero no agrega usage/audit; stream y cancelación no agregan entradas, y el tráfico previo/seguido reconcilia nueve filas usage y nueve audit.
- Playwright recorre la vista `/cache` en Desktop Chrome y Pixel 7: inspección, cancelación de confirmación, invalidación individual y limpieza total.
- `cache.signature_cache.enabled` y `cache.signature_cache.inspection_endpoints` se parsean y validan, pero no tienen efecto runtime en el contrato Axum actual. Se preservó esa conducta; `cache.enabled` es el switch efectivo de implementación.

### Verificación

- `cargo test --locked -p rook --test laravel_gateway` — PASS: 10/10; incluye RED→GREEN para cache por API key, identidad por firma/TTL y el ID de respuesta por hit.
- Suites focales de `cache-memory`, `rook-core` y `rook-usecases`, Clippy con `-D warnings` y `cargo fmt --all -- --check` — PASS.
- Vitest focal de `CacheView`, typecheck y Biome — PASS. Playwright `laravel-s08.spec.ts` — PASS: Desktop Chrome y Pixel 7 (2/2).
- Validación de `parity.json`, Markdownlint y `git diff --check` — PASS.

### Límites y siguiente checkpoint

- Se usaron SQLite descartable, claves sintéticas y un upstream loopback; no hubo llamadas externas. La prueba Playwright intercepta API, mientras que el journey TCP valida la API Laravel real.
- No se ejecutó `just ci-local`, Bazel tests ni CI completa. R01 todavía requiere la comparación candidato/base de los 14 probes.
- La implementación de S09 continuó después de este checkpoint; su evidencia y pendientes aparecen a continuación. R01 y los gates globales siguen pendientes.

## S09 — CLI, release y producto empaquetado (gates locales completos; matriz de release parcial)

### Resultado técnico

- `rook --version` ahora deriva la versión de `CARGO_PKG_VERSION`, como exige el release workflow. `db rollback` no modifica la base y da instrucciones válidas de migración hacia delante; `db migrate` y `db status` rechazan un historial con checksum ausente, no numérico o distinto al de las migraciones embebidas.
- No se añadió una migración de esquema. Se probó idempotencia sobre una copia SQLite y un checksum dañado: el CLI y el startup del contenedor fallan antes de escribir; la copia conserva el SHA-256. El rollback con el binario anterior no se ejecutó porque el esquema no cambió.
- `apps/rook/Dockerfile` usa el CLI real sin subcomando, `ROOK_CONFIG=/app/config/rook.toml`, el volumen `/app/data` y puerto `3773`; su healthcheck envía `Host: localhost`. `Dockerfile.dev` incluye `.cargo/config.toml` y compila con `--locked`; `.dockerignore` excluye `tmp/` para no enviar bases ni fixtures al daemon.
- El release workflow instala Node/pnpm antes de `cargo build --locked`; el `build.rs` genera y embebe el dashboard. Los assets HTML usan `no-cache`, los nombres con hash usan un año `immutable`, y otros assets usan un TTL de una hora. Assets desconocidos y endpoints API desconocidos devuelven 404, no `index.html`.
- `.github/workflows/ci.yml` ahora ejecuta en PR los builds release de Linux AMD64 y Windows/MSVC. También construye la imagen de producto `linux/amd64` y valida arquitectura, usuario no-root, versión, health, dashboard y 404 de API con configuración mínima sintética; el gate `CI / Required` exige estos resultados cuando hay cambios de backend.
- La imagen Linux ARM64 arrancó como usuario no-root desde un cwd vacío. Con un volumen persistente y una copia de DB sintética, autenticó, mantuvo la conexión cifrada y devolvió credenciales redactadas. El mock registró `/models` con un Bearer no vacío, lo que confirma que el secreto almacenado se descifró. El contenedor sobrevivió stop/start y el checksum dañado produjo un fallo controlado.
- El smoke empaquetado anterior observó `409 CONFLICT` en `POST /api/providers/{id}/test`, pero los artefactos de esa ejecución ya no están disponibles para atribuir su causa con certeza. Se reprodujo una causa compatible: una fila SQLite legacy con `updated_at` terminado en `Z` se cargaba como UTC y el CAS comparaba el texto normalizado `+00:00`, devolviendo `StaleUpdate` sin escritura concurrente. El repositorio ahora compara el instante bajo transacción inmediata y usa el texto almacenado exacto como condición atómica; el CAS para versiones realmente obsoletas sigue activo.
- Playwright ejecutó los cinco specs Laravel contra el `target/release/rook` actual y SQLite nueva, con datos sintéticos: Desktop Chrome y Pixel 7, 10/10. El smoke HTTP comprobó health 200, dashboard/deep link, assets cacheados y API 404.
- Se corrigió el harness E2E: las llamadas administrativas envían `Host: localhost`, el setup y Playwright comparten `LARAVEL_AUTH_STATE_PATH`, el runner fija la URL del dashboard que inicia y aísla cookies/logs/resultados temporales. `test-results-laravel/` ahora está excluido de Git/Biome como artefacto generado.

### Verificación

- `cargo test --locked --quiet -p db-migration` — PASS: 10/10. `cargo test --locked -p rook --test laravel_gateway --test laravel_auth` — PASS: 13/13 y 5/5. La prueba HTTP del provider modifica `updated_at` a una representación legacy `Z` antes de llamar a `/test`; pasa con el CAS corregido. `cargo test --locked -p provider-sqlite --lib updates_connections_with_legacy_utc_z_timestamps` — PASS: 1/1; `laravel_providers` — PASS: 2/2.
- `cargo build --locked --release -p rook` — PASS; `file` confirmó Mach-O arm64 y el binario devolvió `rook 0.0.1`. SHA-256 actual: `770bb58211b6b9568ffdadef49ab43890672fe7aa3381edfda21fd5d5ec1ed2c`. `just build-targets` compiló `x86_64-apple-darwin` (SHA-256 `a7b4046f751c29de9185434f0d7a10d6f20e642eb4bd061f65297ac23858df30`) y se detuvo en Linux x86-64 por falta de `x86_64-linux-gnu-gcc`.
- En un contenedor Debian bookworm ARM64 con Rust `1.100.1` y `gcc-x86-64-linux-gnu`, `cargo build --locked --release -p rook --target x86_64-unknown-linux-gnu` y `cargo build --locked --release -p rook --target aarch64-unknown-linux-gnu` — PASS. `file` confirmó ELF x86-64 y AArch64; SHA-256: `8f6e202eac7092b016d93374bfed1793191b2cf4fa98f8e2ebf7ab524b4ceaf0` y `fbfaa64cc50b97a297d8beed9139ebdec7b0b4a3f2693c6405d43851dd3497e3`, respectivamente. El binario AArch64 ejecutado en Linux informó `rook 0.0.1`.
- `docker buildx build --platform linux/arm64 --load -t rook:s09-arm64-20261216 -f tmp/rook-s09-docker-arm64-20261216/Dockerfile tmp/rook-s09-docker-arm64-20261216` — PASS; imagen `linux/arm64`, ID `sha256:977d2b8259870919c53e83bc713775d22037bf6d3f3b4281caddb60851a4ec35`. Smoke con volumen SQLite descartable: health 200/healthy, deep link y asset hashed 200, API desconocida 404, bootstrap, reinicio, login y `/api/me` 200; `docker stop` terminó con exit code 0.
- `docker run --rm --platform linux/amd64 -v "$PWD/target/x86_64-unknown-linux-gnu/release:/artifact:ro" debian:bookworm-slim /artifact/rook --version` — PASS (`rook 0.0.1`). El servidor ELF AMD64 también respondió health 200, deep link 200, asset hashed 200 y API 404 bajo emulación Debian; el contenedor terminó con exit code 0.
- `docker buildx build --platform linux/amd64 --load -t rook:s09-amd64-20261216 -f tmp/rook-s09-docker-arm64-20261216/Dockerfile tmp/rook-s09-docker-arm64-20261216` — BLOCKED en `apt-get update`: BuildKit devolvió `Unknown error executing apt-key`, repositorios no firmados y RPC EOF antes de copiar o ejecutar el binario. No se modificó el Dockerfile.
- `python3 dev/rook/capture_gateway.py --rook-binary target/release/rook --probes docs/rook/migration/probes.json --output tmp/rook-s09-20261217/rook-r01-candidate-current.json --repetitions 2` — PASS: 14 probes repetidas en stores independientes contra el release SHA `770bb582…1ed2c`. SHA-256 de la captura: `c729d9607a1687d9b596bcdc3649d3fcef7a62bd3a755cc388b08b098c7e7c81`.
- `python3 dev/rook/parity.py compare --cases docs/rook/migration/probes.json --inventory docs/rook/migration/parity.json --expected docs/rook/migration/fixtures/rook-baseline-core.json --actual tmp/rook-s09-20261217/rook-r01-candidate-current.json` — PASS: solo unknown API `200→404` y `Content-Type` `text/html→text/html; charset=utf-8`, ambas excepciones exactas requeridas por R02.
- Suites de `cache-memory`, `rook-core` y `rook-usecases`, Clippy `-D warnings` y `cargo fmt --all -- --check` — PASS.
- Typecheck, Biome focal, Vitest `CacheView` (2/2), build Vite, Playwright (10/10), BUILD drift check (53 paquetes), inventory `334/340`, Markdownlint, JSON y `git diff --check` — PASS en los checkpoints previos.
- Bazel `laravel_auth`, `laravel_gateway`, `cli_commands` y `db_migration_unit_test` con `--lockfile_mode=error` — PASS: 4/4. Bazel informó una advertencia no bloqueante sobre tamaños de timeout.
- Gitleaks focal sobre los archivos nuevos/modificados de tests, generador y BUILD — PASS: no encontró secretos.
- `just ci-local` — PASS en 1888 s; cobertura Rust 93,08 %, 571 tests Vitest y E2E 102/102 en Chromium, Firefox y WebKit. La instalación emitió un aviso no bloqueante de aprobación pendiente para `@tanstack/vue-table`.
- `cargo test --locked -p muninn-core --all-features` — PASS: 117 tests; `cargo test --locked -p rook --test laravel_providers` — PASS: 2/2. También pasaron 30 tests del checker Semgrep, `check-repo-invariants.py`, `check-workspace-deps.py`, TypeScript, Biome y Clippy focal.
- `node --test .github/scripts/ci-*.test.cjs` — PASS: 536 tests; validan el contrato de los nuevos jobs de plataforma, su inclusión en `CI / Required` y las condiciones para PR. Parseo YAML de `ci.yml`, Markdownlint y `git diff --check` — PASS. La compilación Windows/Linux y el smoke Docker quedan pendientes de la ejecución remota en GitHub Actions.

### Límites y siguiente checkpoint

- Se verificaron `aarch64-apple-darwin`, `x86_64-apple-darwin`, los binarios ELF Linux AMD64/AArch64 y el smoke de la imagen Linux ARM64; el ELF AMD64 también ejecutó smoke HTTP bajo emulación. `ci.yml` ya programa en PR los builds Linux AMD64 y Windows/MSVC, además del smoke del contenedor Linux AMD64 en runner compatible, pero esos jobs aún no se han ejecutado en GitHub Actions. `just build-targets` no puede continuar en este macOS porque falta `x86_64-linux-gnu-gcc`; el host tampoco tiene `cl.exe` ni `link.exe`. `just ci-local` pasó, pero no se ejecutaron Bazel completo ni CI de release.
- No se añadió esquema, por lo que rollback con un binario anterior no aplica; la idempotencia y el fallo controlado de checksum ya se probaron sobre una copia sintética. La regresión con timestamp `Z` confirma un mecanismo capaz de producir el `409`, pero no demuestra que esa fuera la representación concreta del smoke histórico.

## Final integration — R01 comparison and protocol completion (in progress)

### Resultado técnico

- Se restauró el snapshot de `/health`, la prioridad del gate de bootstrap, los errores de autenticación/provider y `Content-Type` HTML. El capturador R01 envía `Host: localhost`, necesario para obtener la misma clasificación de rutas que usa el servidor en producción.
- Se amplió R01 con autenticación, JSON y SSE black-box de `/v1/responses` y `/v1/messages`. `rook-baseline-full.json` registra 20 casos y el baseline se capturó dos veces en stores independientes desde el commit base `4cd7eb6a940edf5854d41a269666df61a2576297`; SHA-256 del binario base reconstruido `4db25adbd3ef411f7c17c07fab159ae013ee84c43aa72996b3641110e874c85f`; SHA-256 de la fixture `8514e60f1e2d625fb436fe815ae5b43f52dffae728d40639c5a78b94f40cbf0d`.
- La fixture R00 `rook-baseline-core.json` y sus 14 casos originales permanecen intactos. El cotejo estructural confirma que esos 14 casos y los 17 casos de la captura completa anterior no cambiaron. La captura temporal anterior conservada en `tmp/rook-s10-responses-baseline.json` tiene SHA `72304b5f…` y sus 17 respuestas coinciden; el checksum histórico declarado `fdd496f3…` no corresponde a ese archivo y la fixture con esos bytes no está archivada en este worktree. La reconstrucción usa el mismo commit y Rust/Cargo `1.100.1`, pero su hash binario (`4db25a…`) difiere de la reconstrucción anterior (`0c8401…`) y del artefacto R00 (`5d3b14…`); la causa no está confirmada. `parity.json` registra los artefactos conservados y el hash verificado de la fixture core (`bd2e0172…`).
- Responses y Messages JSON/SSE comparan status, headers, cuerpo y orden de eventos; las solicitudes al upstream sintético y las filas de `usage_history` coinciden entre Axum y Laravel. Las respuestas aleatorias se comparan con campos ID redactados; los probes sin API key verifican `401` y no generan requests upstream ni filas de usage.
- Laravel ahora sirve `/v1/responses` JSON/SSE desde `openai-compat-transport` y `/v1/messages` JSON/SSE desde el nuevo `anthropic-compat-transport`. Los codecs son framework-neutral y `transport-axum` reexporta los mismos módulos; los journeys verifican autenticación, bootstrap, errores, streaming incremental y accounting con upstream loopback.
- La comparación diferencial Anthropic cubre `x-api-key`, `anthropic-version`, respuesta JSON, frames SSE, upstream y accounting; no implica que la matriz completa de providers/protocolos o rendimiento esté cerrada.
- `cargo tree --locked --workspace -i transport-axum --edges normal,dev,build` muestra `transport-axum` solo como `dev-dependency` de `rook`, no en el grafo normal. Se conserva mientras sus adaptadores y suites legacy no tengan un mapa de cobertura y reemplazos revisados.
- Para la prueba manual se inició el binario release en `127.0.0.1:3773` con config, SQLite, clave de cifrado y secreto de API key aislados en `tmp/rook-manual-20261217`; provider CRUD y API keys están habilitados, Codex y proveedores externos no están configurados. El dashboard queda en bootstrap para que el usuario establezca la contraseña de administrador.

### Verificación

- `cargo test --locked -p rook -p provider-sqlite -p anthropic-compat-transport -p openai-compat-transport -p transport-axum` — PASS; suites Laravel, regresión del timestamp legacy y contratos existentes de los dos codecs.
- `bazel test //crates/infrastructure/anthropic-compat-transport:anthropic_compat_transport_unit_test //apps/rook:laravel_gateway --lockfile_mode=error` — PASS: 2/2 targets (resultados reutilizados de caché). Cargo/Bazel tienen exactamente los mismos 696 paquetes registry; no se añadieron releases externas al lock.
- `python3 -m unittest discover -s dev/rook -p 'test_*.py'` — PASS: 21 tests; la regresión del catálogo Anthropic se confirmó RED→GREEN.
- Captura black-box baseline y candidata, repetida dos veces por binario en stores independientes — PASS; el baseline coincide con la fixture en 20 resultados y toda la evidencia upstream/usage, sin excepciones. `parity.py compare` sobre Laravel — PASS: 20 casos y solo las dos diferencias R02 aceptadas (`R01-C06-UNKNOWN-API`). Artefactos de esta ejecución: `tmp/rook-final-messages-baseline-20261217.json` y `tmp/rook-final-messages-candidate-20261217.json`.
- Smoke local del release — PASS: `GET /health`, `GET /api/bootstrap/status` y `/dashboard/` respondieron `200`; `is_initialized` es `false`, el servidor solo escucha en loopback y la instancia sigue activa para prueba manual.
- El cotejo de los 14 casos R00 y los 17 casos completos anteriores — PASS; Messages añade probes para auth, JSON y SSE con evidencia upstream y usage. La validación también confirma 20 IDs de probes y 20 resultados en la fixture canónica.
- Release x86_64-apple-darwin, generator check (53 paquetes), inventory `334/340`, rustfmt y Clippy `-D warnings` pasaron en los checkpoints documentados.
- Markdownlint, validación JSON y `git diff --check` pasaron con el ledger actualizado.

### Límites y siguiente checkpoint

- El plan no define S10: después de S09 continúa “Final integration”. Responses y Messages ya comparan baseline/candidato; S09 sigue abierto hasta obtener los resultados GitHub Actions para Linux AMD64, Windows/MSVC y el smoke Docker AMD64. También faltan Bazel completo, CI de release, rendimiento (concurrencias 1/16/64, tres pares) y la matriz completa de providers/protocolos. La causa de la variación de hash entre reconstrucciones del baseline sigue sin determinar; la migración global no está cerrada.

## Retirement of `crates/infrastructure/transport-axum`

- Se retiró por completo el crate `crates/infrastructure/transport-axum` y todas sus referencias activas en `Cargo.toml`, `apps/rook/Cargo.toml`, `apps/rook/BUILD.bazel`, `dev/bazel/cargo_inventory.json`, scripts de CI y documentación.
- Se auditaron los 32 archivos de integración bajo `crates/infrastructure/transport-axum/tests/` y se migraron todas las aserciones únicas a `apps/rook/tests/` ejecutando contra `apps/rook::server::build_application` (`laravel::Application`), además de limpiar el wiring `#[cfg(test)]` de `transport_axum` en `apps/rook/src/di.rs`, `apps/rook/src/server.rs`, `apps/rook/src/server_tests.rs` y `apps/rook/src/csrf.rs`.
- Se consolidaron los helpers de conexiones compartidos por `apps/rook/src/providers.rs` y `apps/rook/src/oauth.rs` en `apps/rook/src/connection_helpers.rs`.
- Los comandos de prueba ahora apuntan a `cargo test --locked -p rook` (por ejemplo `cargo test --locked -p rook --test gateway_e2e`, `cargo test --locked -p rook --test gateway_perf`, `cargo test --locked -p rook --test capability_contract`).
