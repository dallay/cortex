# Propuesta: Completar la migración de Rook a Laravel Rust desde el piloto comprometido

## Intención

Completar la migración desde el snapshot comprometido `9779001b` de `feature/rook-laravel-rust-rewrite`, usando el piloto Laravel Rust que hoy está en `apps/rook/laravel-rust`. En ese snapshot, `apps/rook` todavía contiene el servidor Axum anterior y su dashboard Vue. Antes de promover el piloto a `apps/rook`, preservar el servidor y dashboard anteriores como `apps/rook-old`. La nueva rama `feature/rook-laravel-rust-cut-1` parte de ese commit. El worktree original con cambios sin commit permanece intacto y no se usa como base de implementación.

Laravel Rust es un framework nuevo, en beta y construido sobre Axum/Tokio. El objetivo no es reemplazar Axum como base de red ni reescribir todo el dominio dentro del framework.

## Alcance

### Incluye

- Continuar sobre el piloto comprometido en `apps/rook/laravel-rust`, promoverlo a `apps/rook` y no copiar cambios sin confirmar del worktree original.
- Preservar íntegramente el servidor Axum y el dashboard legacy de `apps/rook` en `apps/rook-old` antes de promover el piloto o reemplazar rutas.
- Crear una matriz de paridad entre `apps/rook-old` y el nuevo `apps/rook` que separe comportamiento migrado, parcial y pendiente; verificar G0/G1/G2 con código, pruebas e informes.
- Para cada funcionalidad faltante o parcial, escribir primero una prueba de contrato/regresión que falle, implementar el mínimo y refactorizar (Red → Green → Refactor). Reutilizar pruebas solo cuando expresen el contrato vigente; no copiar implementaciones a ciegas.
- Completar la integración del paquete promovido a `apps/rook` como composición de servidor: rutas, middleware, ciclo de vida, comandos, respuestas HTTP y UI Inertia.
- Cumplir la arquitectura hexagonal: mantener reglas en dominio/casos de uso y hacer que handlers/adaptadores implementen sus contratos. Revisar la concentración de handlers/gateways y acceso a DB en `apps/rook`; reutilizar puertos existentes sin introducir acoplamiento del dominio al framework.
- Integrar el dashboard Vue 3 y TypeScript mediante Inertia en `apps/rook/resources/js/pages`, conservando flujos, traducciones, accesibilidad y estados existentes; mantener el dashboard anterior en `apps/rook-old/dashboard` como referencia.
- Preservar todos los contratos de la API de gateway y administración, incluida autenticación, autorización, CSRF, streaming, rate limits, errores y formato de datos.
- Demostrar paridad de providers y variantes: OpenAI API key y el flujo OAuth de cuentas OpenAI Codex confirmado por el usuario, Ollama local y Ollama Cloud, además de todos los providers y funcionalidades que realmente ofrece `rook-old`.
- Definir y validar la migración funcional de datos requeridos por el nuevo runtime. El importador que archiva tablas como `legacy_*` es respaldo/archivo, no prueba de que usuarios, sesiones, API keys, conexiones, combos u otros registros sigan activos en el nuevo Rook.
- Inventariar y validar persistencia, configuración, migraciones, backup, recuperación y rollback antes de cualquier corte de tráfico.
- Actualizar la documentación, las pruebas de contrato y las instrucciones de desarrollo que cambien por la nueva integración.

### Excluye

- Cambiar o eliminar funcionalidades existentes, contratos HTTP, política de autenticación o el modelo de permisos sin aprobación explícita.
- Añadir nuevos providers, endpoints de producto o capacidades ajenas a la migración.
- Trasladar dominio, casos de uso, autorización de negocio o credenciales a componentes de UI o modelos específicos del framework.
- Reemplazar automáticamente el esquema SQLite actual por el ORM/migrador del framework antes de definir y probar una estrategia de compatibilidad.
- Hacer un corte big-bang, modificar datos persistentes de producción o retirar el servidor anterior antes de demostrar paridad y recuperación.

## Enfoque

Usar la aplicación Laravel Rust ya iniciada en `apps/rook/laravel-rust` (`laravel-rust = 0.2.0`, Vue/Inertia y SQLite) como servidor nuevo y promover sus archivos a `apps/rook` después de preservar el servidor Axum y el dashboard actuales en `apps/rook-old`. El README del piloto documenta paridad parcial, entre ella rutas de salud y administración, gestión de API keys, provider CRUD opt-in, cuentas Codex y partes de routing/gateways; esa lista debe confirmarse contra la implementación y las pruebas. Actualizar los manifiestos y referencias de workspace sin alterar el comportamiento legacy.

Comparar el candidato con el comportamiento real de `apps/rook-old`, las pruebas y las especificaciones actuales. El candidato concentra parte de la aplicación en `apps/rook/laravel-rust/src/http`, `routes` y `gateway`, y su manifiesto no depende de `rook-usecases`; el diseño debe resolver cómo establecer los límites de dominio, casos de uso y adaptadores sin perder las capacidades ya migradas. Completar las brechas en cortes verticales, usando TDD por funcionalidad.

El importador existente crea una base destino y archiva los datos legacy; su prueba de CLI valida importación/restauración de esquema, no paridad funcional de los registros. Decidir y probar la migración de datos activos por separado. Usar copias aisladas de SQLite; no ejecutar migraciones destructivas sobre la base existente.

La paridad se medirá contra la implementación actual, sus pruebas y las especificaciones vigentes. Las especificaciones que no reflejen los provider kinds actuales deberán reconciliarse antes de usarlas como única fuente de aceptación.

## Áreas afectadas

| Área                                                                                        | Impacto                | Descripción                                                                                                                                                                 |
|---------------------------------------------------------------------------------------------|------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `apps/rook/laravel-rust` → `apps/rook`                                                      | Promovido              | Convertir el piloto comprometido en el runtime nuevo y completar las brechas medidas.                                                                                       |
| `apps/rook` → `apps/rook-old`                                                               | Preservado             | Reubicar el servidor Axum anterior y su dashboard sin cambios para servir como baseline y rollback.                                                                         |
| `apps/rook/src/**`                                                                          | Revisado/refactorizado | Confirmar paridad y restablecer límites hexagonales donde la lógica de negocio o persistencia esté acoplada a Laravel.                                                      |
| `crates/domain/rook-core`, `crates/application/rook-usecases` y `crates/infrastructure/*`   | Integrado              | Reutilizar contratos y adaptadores existentes sin hacer que dominio/casos de uso dependan del framework; evaluar qué adapters ya se usan en el candidato.                   |
| `apps/rook/resources/js/pages` y `apps/rook-old/dashboard`                                  | Migrado                | Completar el port Vue/Inertia y validar interacciones, estados y rutas frente a la UI fuente.                                                                               |
| `crates/infrastructure/db-migration` y SQLite de `apps/rook`                                | Modificado/validado    | Separar el archivo legacy de la migración funcional de datos; mantener backup/restore comprobables.                                                                         |
| `apps/rook/tests`, pruebas de `apps/rook-old`, CI y documentos                              | Actualizado            | Añadir/portar pruebas de contrato y TDD; actualizar la matriz de paridad y los gates de aceptación.                                                                         |
| `apps/rook/Cargo.toml`, `apps/rook-old/Cargo.toml`, `Cargo.toml`, `pnpm-workspace.yaml`, CI | Revisado               | El candidato declara `rust-version = 1.99`, el workspace conserva `1.81` como valor base y el toolchain fijado es `1.100`; actualizar miembros y rutas sin debilitar gates. |
| `.agents/sdd/specs/` y `docs/rook/`                                                         | Actualizado            | Reconciliar requisitos de API, providers, seguridad, configuración, persistencia y despliegue.                                                                              |

## Riesgos

| Riesgo                                                                       | Probabilidad | Mitigación                                                                                                                                                              |
|------------------------------------------------------------------------------|--------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Cambios incompatibles del framework antes de 1.0                             | Alta         | Fijar y revisar versiones; aislar dependencias del framework en la capa exterior; hacer un piloto antes de migrar rutas.                                                |
| El worktree anterior tiene cientos de cambios locales sin confirmar          | Alta         | Mantenerlo intacto; partir únicamente del commit `9779001b` en la nueva worktree apilada y no copiar cambios locales de origen no revisados.                            |
| Comportamiento duplicado en handlers/gateways sin límites hexagonales claros | Alta         | Definir puertos/casos de uso en diseño y exigir pruebas de contrato antes de extraer o reubicar lógica.                                                                 |
| Regresión de autorización, CSRF o exposición de credenciales                 | Alta         | Conservar los contratos de seguridad; probar solicitudes no autorizadas, headers falsificados, CSRF, respuestas, logs y llamadas upstream.                              |
| Datos archivados pero no activos después de la importación legacy            | Alta         | Probar migración funcional de cada agregado necesario y verificar conteos/relaciones, credenciales cifradas y autenticación con fixtures; el respaldo/archivo no basta. |
| Diferencias entre especificaciones y providers implementados                 | Media        | Construir una matriz de paridad desde código, API, dashboard y pruebas; corregir contratos antes de declarar cobertura.                                                 |
| MSRV declarado incompatible con el framework                                 | Media        | Validar compilación con el toolchain del proyecto y ajustar `rust-version` solo con evidencia; mantener alineación con CI.                                              |
| Pérdida de comportamiento de streaming o límites de recursos                 | Media        | Mantener pruebas de contrato y pruebas de rendimiento/concurrencia en las rutas afectadas.                                                                              |

## Plan de reversión

Conservar `apps/rook-old` ejecutable y una copia verificada de la base/configuración anterior durante la transición. Validar el candidato con copias aisladas de SQLite y fixtures; no ejecutar un corte mientras la paridad, la migración funcional y la restauración no estén demostradas. Si falla la paridad, volver a iniciar `rook-old` y enrutar el tráfico a esa versión. Si el nuevo servidor ya aceptó escrituras, detener el corte y reconciliar los datos con un procedimiento probado; no borrar ni restaurar encima de datos persistentes a ciegas.

## Dependencias

- Laravel Rust, actualmente en beta; su documentación oficial exige Rust 1.99 o posterior y documenta soporte para SQLite e Inertia con Vue.
- El usuario confirmó que “OpenAI OAuth” significa el flujo de cuentas OpenAI Codex; la especificación de Provider Connections excluye OAuth como responsabilidad de ese CRUD.
- Compatibilidad comprobada con el workspace Cargo, el sistema de dependencias, las políticas de publicación y los workflows CI actuales.
- Acceso a fixtures y copias seguras de bases SQLite representativas para probar preservación, importación y recuperación sin tocar datos persistentes reales.

## Criterios de éxito

- [ ] Rook compila y ejecuta bajo Laravel Rust con el toolchain y las gates de CI aprobadas; no se debilitan los lints ni las comprobaciones de seguridad.
- [ ] Una matriz completa basada en `rook-old` identifica estado y evidencia por capacidad; G0/G1/G2 y los gates de protocolo solo se declaran completos con pruebas/informes verificados.
- [ ] Las pruebas de contrato demuestran compatibilidad de rutas, DTOs, errores, streaming y configuración frente al servidor actual.
- [ ] Las pruebas cubren autenticación, autorización, CSRF, API keys, headers adversariales y ausencia de llamadas upstream no autorizadas.
- [ ] Las pruebas de provider cubren OpenAI API key y OAuth de cuentas Codex, Ollama local y Ollama Cloud, más todos los providers que ya soporta Rook; no requieren credenciales reales.
- [ ] Cada funcionalidad no migrada o parcial queda identificada frente a `rook-old` y se completa mediante una prueba fallida previa, implementación mínima y refactor con pruebas verdes.
- [ ] El dashboard integrado conserva las operaciones actuales de providers, API keys, modelos, combos, aliases, uso/costos, cache, rate limits y configuración, con interacciones y estados accesibles verificados.
- [ ] Los datos requeridos para operar siguen activos tras la migración funcional, y la compatibilidad de SQLite, backup, restauración y reversión se demuestra con copias antes de cualquier corte.
- [ ] Se puede volver al servidor previo sin pérdida o corrupción de datos, y la documentación refleja el procedimiento de corte y recuperación.
