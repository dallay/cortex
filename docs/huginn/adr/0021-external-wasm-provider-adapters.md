# ADR-0021: Adaptadores externos de providers WASM

- Status: Accepted — excepción experimental acotada
- Date: 2026-11-29
- Product: Huginn
- Decision basis: Aprobación explícita de la persona usuaria el 2026-11-29 para la excepción de tamaño del cambio completo y aceptación del riesgo residual de CPU durante la compilación.
- Relates to: [ADR-0013](0013-authorable-plugin-contract-and-loading.md), [ADR-0014](0014-builtin-providers-and-turn-scoped-model-routing.md)

## Context

ADR-0013 conserva la decisión histórica de diferir capacidades WASM distintas de tools y hooks. ADR-0014 mantiene la composición de providers y el enrutamiento bajo control del host, y difirió la carga dinámica. Un adapter WASM de inference requiere una excepción separada y delimitada; no cambia retroactivamente esas decisiones ni autoriza carga general de plugins.

El componente procesa datos de conversación para traducir requests y eventos de respuesta. Esos datos pueden incluir prompts, imágenes, definiciones y resultados de tools, y contenido devuelto por el provider. Por tanto, la carga debe ser explícita y las capacidades de red, credenciales y autorización deben permanecer en el host.

## Decision

Se autoriza un adapter experimental de provider WASM que se carga solo por selección explícita. El componente usa el contrato versionado `huginn:external-providers/provider@0.1.0`, no importa interfaces del host y publica metadata estática junto con codecs JSON. La publicación usa el `ProviderCatalog` existente y conserva su registro por generación, rechazo de colisiones, revocación y pinning de turno.

El guest puede observar el JSON de conversación que procesa y los payloads JSON de eventos de respuesta. No recibe el endpoint, la ruta de workspace, secretos, estado de aprobación, filesystem, WASI, sockets ni otras capacidades del host. El host conserva la validación del endpoint y de la ruta relativa, HTTP, TLS, la excepción explícita de HTTP a loopback literal, redirects deshabilitados y autenticación. Solo se permiten `none` y la API key existente; el host envía esta última como Bearer y nunca la expone a WIT o al guest. No se autoriza OAuth, headers arbitrarios, auto-discovery, instalación, hot reload ni fallback a otro provider.

La implementación queda sujeta a los límites confirmados en la spec y el diseño: archivo de componente de hasta 16 MiB; memoria guest de hasta 64 MiB; 100000000 unidades de fuel con yield cada 10000; una invocación guest concurrente por componente y máximo cinco segundos por llamada guest. La metadata se limita a 64 KiB, 1024 modelos, IDs y nombres de hasta 256 bytes y ruta relativa de hasta 512 bytes. Las cuotas de request, codec y stream permanecen definidas en la spec y el diseño.

La lectura del archivo regular, sin seguir symlinks y con el límite de 16 MiB, y la compilación síncrona de `Component::new` se ejecutan en `tokio::task::spawn_blocking`. Esto protege los workers async, pero no limita ni cancela el CPU de compilación. El límite de tamaño del archivo no garantiza duración acotada, y el deadline de cinco segundos aplica solo a llamadas guest, no a compilación. La persona usuaria aceptó explícitamente este riesgo residual el 2026-11-29. Esta aceptación no representa aislamiento de proceso, garantía de seguridad o deadline de compilación; no se autoriza afirmar que exista un límite duro de CPU.

## Alternatives considered

- Extender el contrato de tools o hooks: rechazado porque inference tiene otro ciclo de vida y otra superficie de datos.
- Dar al guest imports de transporte o pasarle endpoint y credenciales: rechazado porque ampliaría su autoridad y expondría secretos.
- Compilar en un proceso aislado con timeout duro: fuera del alcance aprobado; requeriría una frontera de proceso que el runtime actual no ofrece.

## Consequences

- La capacidad permanece experimental, opt-in y limitada a providers; los adapters built-in y la composición estática existente conservan su comportamiento y prioridad.
- El guest procesa contenido potencialmente sensible, aunque no recibe secretos ni capacidades del host. La selección del componente requiere confianza explícita en quien lo suministra.
- La compilación local puede consumir CPU sin un límite temporal o cancelación. `spawn_blocking` evita bloquear directamente el executor async, pero no reduce ese riesgo residual.
- Una falla o revocación no autoriza cambiar de generación, credencial o provider automáticamente. La cancelación local no demuestra que el servidor remoto haya detenido el trabajo o la facturación.

## Follow-up and evidence

La especificación y el diseño aprobados para esta entrega están en [spec](../../../.agents/sdd/changes/huginn-external-wasm-providers/specs/huginn-external-wasm-providers/spec.md) y [design](../../../.agents/sdd/changes/huginn-external-wasm-providers/design.md). Esta decisión registra el alcance autorizado; no afirma que la capacidad esté implementada, verificada o aceptada como producto. ADR-0013 y ADR-0014 permanecen sin cambios por esta decisión.