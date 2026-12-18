# Diseño: Completar la migración de Rook desde el piloto Laravel Rust comprometido

## Enfoque técnico

La implementación parte del commit `9779001b` en la rama apilada `feature/rook-laravel-rust-cut-1`. El snapshot contiene el servidor Axum y el dashboard legacy en `apps/rook`, además del piloto Laravel Rust en `apps/rook/laravel-rust`. El primer corte preservará el servidor y el dashboard en `apps/rook-old` y promoverá el paquete Laravel a `apps/rook`. El worktree original con cambios sin commit permanece intacto y no se usa como fuente de código.

Laravel Rust será la capa exterior de servidor, middleware y presentación en `apps/rook`. La migración conservará el dominio y los casos de uso independientes del framework: las rutas y handlers Laravel traducirán HTTP a entradas de aplicación; `rook-usecases` orquestará los contratos de `rook-core`; y los adaptadores de `crates/infrastructure/` mantendrán la persistencia, providers, cache y telemetría. No se combinarán dos routers ni se trasladarán reglas de negocio al frontend Inertia en `resources/js/pages`.

El candidato tiene una diferencia de persistencia que define la estrategia: el esquema Rook V0–V16 mantiene usuarios, sesiones, API keys, conexiones y auditoría con sus contratos actuales e IDs UUID; las migraciones Laravel crean estructuras incompatibles, incluso para nombres coincidentes como `users` y `sessions`, y usan IDs numéricos. Para conservar datos y permitir rollback, el esquema Rook será el formato operativo. La base fuente se copiará a una ruta destino con backup consistente, se validará y actualizará solo en esa copia. El importador que renombra tablas con `legacy_*` seguirá siendo un flujo de archivo y no se usará como preparación funcional de cutover.

La implementación se divide en cortes verticales. Primero se conserva y valida el runtime legacy, se actualizan las rutas de workspace y se registra la matriz de paridad; luego se integra la composición de casos de uso y autorización; después se migra el gateway y las capacidades de provider, routing y administración; se completa la UI Inertia con pruebas de interacción; y, por último, se valida la preparación de datos y el rollback. Cada brecha de comportamiento comienza con una prueba de contrato/regresión fallida (Red → Green → Refactor). La compatibilidad con Laravel Rust beta y el toolchain se comprueba durante el piloto, sin reducir gates del workspace.

## Decisiones de arquitectura

### Decisión: Laravel Rust como capa exterior

**Elección**: Promover el paquete Laravel Rust de `apps/rook/laravel-rust` a `apps/rook` y usar sus rutas, middleware, composición de servicios y soporte Inertia como adaptadores exteriores. `apps/rook` será el composition root y dependerá hacia `rook-usecases`, `rook-core` y los adaptadores necesarios.

**Alternativas consideradas**: Sustituir Laravel Rust por Axum; reescribir el dominio dentro del framework; ejecutar routers Laravel y Axum en paralelo.

**Justificación**: El piloto comprometido ya usa Laravel Rust y el framework se apoya en Axum/Tokio. Mantener una sola entrada HTTP evita duplicar middleware y contratos. El comportamiento de negocio ya tiene contratos y casos de uso en crates separados; conservarlos reduce la superficie de regresión y respeta la arquitectura hexagonal.

### Decisión: Reutilizar puertos y casos de uso como fuente de comportamiento

**Elección**: Añadir al grafo de composición de `apps/rook` `rook-usecases` y los adaptadores existentes cuando cubran el contrato. Las rutas y handlers de Laravel se limitarán a autenticar en el nivel de transporte, validar/decodificar requests, invocar casos de uso y serializar respuestas. La lógica de negocio que hoy reside en `apps/rook/src/gateway/`, `combos.rs`, `routing.rs` o handlers y consulta directamente `laravel::db` se trasladará al caso de uso o adaptador propietario de esa regla. Solo se ampliarán `rook-core` y `rook-usecases` cuando la matriz demuestre que falta un contrato o comportamiento.

**Alternativas consideradas**: Mantener toda la lógica en handlers y gateways Laravel; crear un trait o crate genérico para cada módulo; copiar el comportamiento de `rook-old` sin usar las capas existentes.

**Justificación**: El gateway OpenAI del piloto consulta la base mediante Laravel y la crate `rook-laravel` no depende actualmente de `rook-usecases`. El Rook anterior ya ensambla `RookUsecases` con puertos de autenticación, provider, API keys, routing y persistencia. Reutilizar esas fronteras conserva las reglas fuera del framework y evita duplicar adaptadores existentes.

### Decisión: Mantener el esquema SQLite Rook como contrato operativo

**Elección**: Usar las migraciones y repositorios Rook de `crates/infrastructure/db-migration/` y `crates/infrastructure/*-sqlite` para las tablas de producto. Las migraciones Laravel no crearán tablas Rook con nombres o responsabilidades duplicados; solo podrán administrar tablas exclusivas del framework que no sustituyan el estado del producto. Habrá una única autoridad de versión para cada tabla.

La preparación de cutover copiará la base legacy a un destino distinto con el mecanismo de backup SQLite online, verificará la copia y aplicará migraciones compatibles solo sobre el destino. Los datos se conservarán en sus tablas activas y con sus IDs existentes. Las nuevas migraciones de producto deberán ser aditivas y probar compatibilidad de lectura/escritura desde `rook-old` antes de permitirlas durante una ventana de rollback.

**Alternativas consideradas**: Convertir cada registro al esquema Laravel actual y mapear IDs UUID a enteros; archivar tablas legacy y reimportar registros; escribir en ambas bases durante el cutover.

**Justificación**: El importador actual archiva las tablas y no las activa. El esquema Laravel cambia estructuras de usuarios/sesiones y usa IDs numéricos, mientras que los repositorios existentes consumen el esquema V0–V16 y conservan IDs UUID. Mantener el formato de datos actual reduce la conversión de credenciales y relaciones, conserva contratos externos y hace posible probar rollback con la misma base destino. No se habilitará dual-write, porque introduce dos fuentes de verdad y estados parciales.

### Decisión: Mantener explícitos los contratos de autorización y sesión

**Elección**: Los middleware Laravel serán adaptadores de las políticas de Rook; no se asumirá que la autenticación, sesión o CSRF predeterminados del framework equivalen al contrato legacy. Se conservarán los niveles de autorización, las restricciones de API keys, la protección CSRF, los atributos de cookies y la limpieza/rechazo de headers `X-Authz-*`. Las solicitudes no autorizadas se rechazarán antes de acceder a providers o modificar estado.

Las sesiones interactivas copiadas se revocarán en la base destino y requerirán nuevo login, salvo que pruebas de contrato demuestren explícitamente que el formato y los controles son compatibles. Las cuentas, API keys y restricciones permanecerán activas; la base fuente original no se modificará.

**Alternativas consideradas**: Adoptar sin cambios las sesiones/autenticación del framework; conservar sesiones sin validar su formato; desactivar controles para evitar problemas de migración.

**Justificación**: La autenticación y CSRF son límites de seguridad. El candidato define tablas propias de usuario/sesión y el baseline tiene repositorios y contratos propios. La reautenticación es más segura que aceptar tokens de compatibilidad no verificada.

### Decisión: Conservar contratos de provider, IDs y protocolos

**Elección**: La composición utilizará los adaptadores existentes para cada provider soportado por `rook-old`. Los IDs del dominio y las respuestas externas conservarán los identificadores UUID legacy; los IDs internos de un modelo Laravel no se expondrán como reemplazo. Se mantendrán separadas la conexión OpenAI por API key y las cuentas OpenAI Codex por OAuth, así como Ollama local y Ollama Cloud. En particular, Ollama local no requiere credencial y Ollama Cloud envía la API key como Bearer.

**Alternativas consideradas**: Limitar la paridad a los providers ya conectados por el candidato; exponer IDs numéricos nuevos; mezclar Codex OAuth con el CRUD de conexiones proveedoras.

**Justificación**: La especificación exige paridad con todos los providers legacy y distingue las responsabilidades de CRUD, OAuth y routing. El candidato ya presenta una diferencia conocida entre IDs numéricos y UUID legacy, por lo que ocultar la traducción en el transporte o repositorio evita un cambio de contrato.

### Decisión: Inertia y Vue solo manejan presentación

**Elección**: Mantener las páginas Vue 3/TypeScript del nuevo dashboard en `apps/rook/resources/js/pages` y servirlas mediante Inertia. El dashboard legacy permanecerá en `apps/rook-old/dashboard` como referencia. Los controllers entregarán view models/props derivados de casos de uso; las mutaciones continuarán por endpoints autorizados con cookie de sesión y CSRF. La UI no será fuente de autorización, reglas de provider ni persistencia.

**Alternativas consideradas**: Reescribir la UI como SPA con otro router; mover reglas de gestión al frontend; declarar paridad porque las páginas renderizan.

**Justificación**: El piloto ya integra Inertia y su instrucción local dirige las páginas a `resources/js/pages`. Los flujos deben preservar estados, traducciones, teclado y recuperación, no solo el render inicial.

### Decisión: Mantener el MSRV del framework acotado al paquete

**Elección**: Verificar `apps/rook` con Rust 1.99 o posterior, como declara el candidato y requiere Laravel Rust. Mantener el `rust-version` base del workspace para crates no dependientes del framework, salvo que CI o una dependencia compartida demuestren que debe cambiarse. CI debe compilar y probar el paquete Laravel con el toolchain fijado y conservar `unsafe_code = "deny"`, Clippy con `-D warnings` y los gates de seguridad.

**Alternativas consideradas**: Bajar el MSRV declarado del paquete; cambiar el MSRV de todo el workspace sin evidencia; relajar lints o gates.

**Justificación**: El root fija Rust 1.81, el paquete candidato declara 1.99 y el toolchain del proyecto es 1.100. Un requisito de la capa web no justifica afirmar un MSRV distinto para todas las crates ni debilitar controles.

## Flujo de datos

### Solicitud de API y gateway

```text
HTTP request
    → Laravel route / middleware
    → auth tier, CSRF, límites y validación de transporte
    → DTO de entrada
    → caso de uso en rook-usecases
    → puertos de rook-core
    → repositorio/cache/provider adapter
    → provider externo cuando corresponde
    → resultado de aplicación
    → respuesta JSON/SSE legacy-compatible
```

La autorización de cliente y las restricciones por API key deben completarse antes de la llamada upstream. Los errores internos se traducen a respuestas públicas sin credenciales ni detalles sensibles. Los streams conservan el protocolo, límites y reglas de terminación legacy, incluidos upstream fallido y desconexión del cliente.

### Dashboard Inertia

```text
Navegación autenticada
    → Laravel web route + sesión admin
    → caso de uso de lectura
    → props Inertia sin secretos
    → página Vue en apps/rook/resources/js/pages

Acción de operador
    → request con cookie y CSRF
    → Laravel API adapter
    → caso de uso + repositorios
    → resultado/errores seguros
    → estado visible y recuperable en Vue
```

Todos los textos visibles usan `vue-i18n` en `en.json` y `es.json`. Cada vista contempla carga, vacío, error y acceso denegado; la navegación por teclado y el foco se verifican en interacciones reales.

### Preparación y reversión de datos

```text
SQLite legacy + estado Codex requerido
    → preflight de versión, lectura y permisos
    → backup consistente verificado
    → copia destino aislada
    → validación de integridad / claves foráneas
    → migraciones Rook compatibles sobre destino
    → revocación de sesiones interactivas destino
    → verificación funcional con los repositorios nuevos
    → ready_for_cutover solo si todos los checks pasan
```

El proceso no escribe en el origen. El informe contiene versiones, conteos por tipo, relaciones verificadas, resultado de credenciales, sesiones que requieren reautenticación y fallos; nunca incluye valores secretos. Si una clave no puede verificarse con el material configurado, una relación no puede conservarse o el origen/backup falla, el destino no queda habilitado para cutover.

## Archivos afectados

| Archivo                                                                                                                                           | Acción                          | Descripción                                                                                                                                                                  |
|---------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `apps/rook/src/app.rs`                                                                                                                            | Modificar                       | Componer el runtime Laravel con `RookUsecases`, adaptadores Rook y middleware/ciclo de vida verificados.                                                                     |
| `apps/rook/Cargo.toml`                                                                                                                            | Modificar                       | Declarar `rook-usecases` y los adaptadores que use la composición; mantener el requisito Rust del paquete conforme a Laravel Rust.                                           |
| `apps/rook/src/routes/**` y `apps/rook/src/http/**`                                                                                               | Refactorizar                    | Dejar rutas, middleware, validación de transporte y serialización como adaptadores; mantener contratos HTTP.                                                                 |
| `apps/rook/src/gateway/**`, `apps/rook/src/combos.rs`, `apps/rook/src/routing.rs` y módulos de gestión                                            | Refactorizar                    | Mover orquestación/reglas y acceso directo a Laravel DB hacia casos de uso y puertos; conservar funcionalidad ya migrada mediante tests.                                     |
| `crates/application/rook-usecases/src/**`                                                                                                         | Integrar/modificar              | Reutilizar casos de uso de auth, API keys, conexiones, routing y demás capacidades; añadir solo comportamientos ausentes demostrados por la matriz.                          |
| `crates/domain/rook-core/src/**`                                                                                                                  | Revisar/modificar si hace falta | Reutilizar puertos y tipos actuales; añadir contratos de dominio solo cuando no exista uno que represente la capacidad.                                                      |
| `crates/infrastructure/{auth-sqlite,provider-sqlite,combo-sqlite,alias-sqlite,audit-sqlite,cache-memory,providers-*,db-migration}/src/**`         | Integrar/modificar              | Reusar repositorios y providers contra el esquema Rook; añadir migraciones aditivas con compatibilidad de lectura/escritura verificada.                                      |
| `apps/rook/database/migrations/**` y `apps/rook/src/models/**`                                                                                    | Revisar/modificar               | Evitar modelos/migraciones Laravel que dupliquen tablas Rook; conservar únicamente almacenamiento exclusivo del framework que sea necesario y no cambie la fuente de verdad. |
| `crates/infrastructure/db-migration/src/cutover.rs`                                                                                               | Crear                           | Preparar una copia activa del esquema legacy, validar el destino y producir un informe seguro; mantener separado el importador archivístico existente.                       |
| `apps/rook/src/main.rs` y `apps/rook/src/data_migration.rs`                                                                                       | Modificar/crear                 | Exponer un comando offline explícito de preparación de datos y coordinar SQLite con el estado Codex requerido; no iniciar cutover HTTP implícito.                            |
| `apps/rook/tests/**`                                                                                                                              | Modificar/crear                 | Probar rutas, autorización, errores, IDs, JSON/SSE y equivalencia frente a fixtures del baseline.                                                                            |
| `crates/infrastructure/db-migration/tests/**` y pruebas de adapters/usecases                                                                      | Modificar/crear                 | Cubrir backup, integridad, estado funcional, reintentos, fallos parciales y compatibilidad del esquema con fixtures temporales.                                              |
| `apps/rook/resources/js/pages/**`                                                                                                                 | Modificar                       | Completar páginas y flujos Inertia con convenciones existentes, textos bilingües y estados accesibles.                                                                       |
| `apps/rook/resources/js/**/*.spec.ts`                                                                                                             | Modificar/crear                 | Probar interacciones observables, errores, estados vacíos, permisos y recuperación.                                                                                          |
| `apps/rook-old/**`                                                                                                                                | Crear y preservar               | Reubicar el servidor Axum y su dashboard antes de cambiar referencias de workspace; mantenerlos ejecutables como baseline y rollback.                                        |
| `Cargo.toml`, `pnpm-workspace.yaml`, `pnpm-lock.yaml`, workflows CI y scripts de desarrollo                                                       | Modificar                       | Actualizar las rutas del servidor/dashboard legacy y mantener registrado el paquete Laravel Rust.                                                                            |
| `apps/rook/README.md`, `apps/rook-old/README.md`, `docs/rook/{api,configuration,providers,deployment}.md` y documentación de desarrollo aplicable | Modificar                       | Documentar contratos, paridad, datos, configuración, límites del framework beta, corte y rollback.                                                                           |

## Interfaces y contratos

- **Caso de uso**: el transporte invoca los servicios existentes de `rook-usecases` (incluido `RookUsecases`) y convierte sus resultados a respuestas HTTP. Los tipos `laravel::Request`, `Response`, modelos y errores del framework no cruzan a `rook-core` ni a `rook-usecases`.
- **Puertos**: reutilizar los contratos de `rook-core` para repositorios de API keys, usuarios/sesiones, conexiones/providers, combos/aliases, uso, cache y providers. Los adaptadores SQLite implementan esos puertos y conservan la semántica y los IDs UUID legacy.
- **Seguridad de transporte**: mantener las rutas, auth tier, métodos, estados, campos, headers, contenido JSON/SSE y efectos observables de `apps/rook-old`. Las claves y tokens nunca aparecen en respuestas de lista, errores o telemetría.
- **Providers**: Codex OAuth es un flujo/account store separado del CRUD general. Ollama local permite ausencia de credencial; Ollama Cloud usa API key Bearer. Las pruebas usan dobles/fixtures y no requieren credenciales reales.
- **Informe de migración**: el nuevo resultado debe identificar huella/versiones de origen, conteos de registros requeridos, conteos activos en destino, checks de integridad/relaciones, estado de credenciales, política de sesiones y `ready_for_cutover`. No contiene tokens, passwords, claves ni datos sensibles; cualquier registro requerido sin mapeo o verificación mantiene `ready_for_cutover = false`.
- **Compatibilidad de esquema**: el destino de cutover conserva las tablas e IDs Rook existentes y solo admite cambios aditivos cuya compatibilidad con la versión de rollback esté probada. El comando archivístico `db:import-legacy` no satisface este contrato.

## Estrategia de pruebas

| Capa                      | Qué probar                                                                                                | Enfoque                                                                                                                                                                                                          |
|---------------------------|-----------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Dominio y casos de uso    | Invariantes de routing, restricciones, API keys, combos, autorización y presupuesto                       | Tests unitarios deterministas; por cada brecha de comportamiento, demostrar RED antes de implementar y GREEN/REFACTOR después.                                                                                   |
| Adaptadores y composición | Wiring de puertos, configuración, startup, apagado, tareas de retención y Codex listener                  | Tests aislados con repositorios/provider doubles; comprobar que no queden tareas activas ni acceso a providers tras autorización denegada.                                                                       |
| Contrato HTTP             | Rutas, auth tier, DTO, status, headers, errores, límites, SSE y efectos                                   | Comparar `rook-old` y candidato con configuración, base/fixtures y respuestas upstream controladas; comparar semántica y excluir valores dinámicos no contractuales.                                             |
| Seguridad                 | Sesión, CSRF, headers adversariales, scopes, restricciones, filtrado de secretos                          | Casos no autorizados y malformados; afirmar rechazo antes de upstream I/O o mutación y ausencia de secretos en cuerpo/logs/informe.                                                                              |
| SQLite y datos            | Backup, origen intacto, tablas activas, filas/relaciones, IDs, secretos, sesiones, reintento y rollback   | Bases temporales `tempfile`; verificar `integrity_check`, claves foráneas, lectura real con repositorios y compatibilidad de `rook-old` tras escrituras de prueba. Inyectar fallos sin tocar datos persistentes. |
| Providers y protocolos    | OpenAI API key/Codex OAuth, Ollama local/Cloud, demás providers legacy, JSON/SSE, errores y desconexiones | Transportes de prueba o fixtures deterministas, sin cuentas/credenciales reales; demostrar límites y terminación del stream.                                                                                     |
| Dashboard                 | Flujos de providers, API keys, combos, aliases, modelos, uso/costos, cache, rate limits y settings        | Vitest de interacciones/fallos, typecheck y Playwright sobre Laravel/Inertia con auth/CSRF. Verificar teclado, foco, i18n y estados carga/vacío/error/denegado.                                                  |
| Gates de release          | Toolchain, formatos, lint, test, auditoría y G0/G1/G2                                                     | Ejecutar checks focalizados por crate durante TDD y luego los gates CI aplicables; informar cada gate omitido como pendiente, nunca como aprobado.                                                               |

Los comandos del dashboard nuevo se toman de sus instrucciones: `pnpm --filter @dallay/rook-laravel run types:check` y `pnpm --filter @dallay/rook-laravel run build`; el dashboard legacy se valida con `pnpm --filter @dallay/rook-dashboard exec vitest run` y su typecheck. El E2E requiere los prerrequisitos documentados. Los checks Rust incluyen `cargo test -p rook`, `cargo test -p rook-laravel` y la validación del workspace que aplique al cambio. No se ejecutan pruebas contra la base del usuario ni se resetea persistencia compartida.

## Migración y despliegue

1. **Inventario y baseline**: enumerar cada ruta, capacidad, provider, estado UI, contrato de datos y gate legacy; registrar evidencia y versión de código. Resolver diferencias entre especificaciones y comportamiento ejecutado antes de declarar cobertura.
2. **Piloto sin datos persistentes**: demostrar que Laravel Rust puede arrancar con la composición de casos de uso y que su mecanismo de migraciones no reclama las tablas Rook. Probar auth/CSRF personalizados, ciclo de vida del servidor, startup/shutdown y assets Inertia con bases temporales.
3. **Preparación de datos aislada**: crear y verificar backup consistente; preparar una copia destino sin renombrar tablas; ejecutar migraciones compatibles solo en destino; revocar ahí las sesiones interactivas; validar conteos, relaciones, lectura de credenciales y workflows representativos. El origen permanece sin cambios.
4. **Canary sin corte**: ejecutar el candidato con fixtures/copias aisladas y tráfico de prueba controlado. No habilitar escrituras reales hasta tener paridad de contratos, G2, conformidad de protocolo, migración y rollback aprobados con evidencia.
5. **Cutover autorizado**: detener escrituras durante la preparación, conservar la copia fuente y apuntar un único runtime a la base destino verificada. `rook-old` permanece disponible. Después de habilitar escrituras nuevas, el rollback reutiliza la misma base destino solo si las migraciones y efectos siguen siendo compatibles con `rook-old`; nunca se restaura encima de escrituras nuevas.
6. **Bloqueo de reversión**: si el Rook anterior no puede leer y operar de forma segura sobre la base destino luego de las escrituras del candidato, no se permite el cutover hasta diseñar y probar una reconciliación/reversión de datos. No hay dual-write ni rollback destructivo como atajo.

No se ejecutará una migración sobre producción ni se eliminará `apps/rook-old` dentro de esta fase. El importador `db:import-legacy` puede seguir utilizándose para archivo/restauración aislada, pero no marca destino funcional ni autoriza tráfico.

## Preguntas abiertas

- [ ] ¿El arranque/migrador de Laravel Rust 0.2 puede coexistir con la gestión de tablas Rook por `db-migration` sin crear, renombrar o migrar tablas duplicadas? Este piloto bloquea la implementación de datos y cualquier cutover.
- [ ] ¿Qué versiones exactas de esquema/configuración y claves secretas existen en los despliegues que se migrarán, y verifican los repositorios legacy API-key hashes y credenciales sin revelar material? Si la verificación falla, el cutover se bloquea.
- [ ] ¿Qué archivos/formatos y permisos de `ROOK_CODEX_STATE_DIR` deben respaldarse para mantener las cuentas Codex OAuth operativas en el nuevo runtime? Confirmar el contrato antes de copiar o reescribir ese estado.
- [ ] ¿El binario `rook-old` arranca y opera con una base destino actualizada por el candidato, incluidas migraciones aditivas y escrituras? La reversión tras la primera escritura depende de esta prueba; si no pasa, se requiere una estrategia de reconciliación probada.
- [ ] ¿Qué hooks ofrece Laravel Rust 0.2 para cancelación y apagado ordenado de tareas de retención y listeners OAuth? No dejar tareas background sin propietario/cancelación; validar el API real en el piloto.
- [ ] ¿Qué informes vigentes prueban G0/G1/G2 y conformidad de protocolo en la rama candidata? El README informa G2 abierto; solo evidencia reproducible puede cambiar ese estado.
