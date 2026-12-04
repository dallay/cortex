# ADR-0023: Modelo de proyección de contexto y checkpoint de sesión

- Status: Accepted
- Date: 2026-12-04
- Product: Huginn
- Decision basis: Resolución autorizada del prerrequisito de #812 (S1); esta decisión refina ADR-0008, ADR-0019 y ADR-0022.

## Contexto

Huginn conserva los mensajes y eventos originales de una sesión y arma por separado
los mensajes que envía al modelo. Hoy la sesión guarda el resumen actual en
`summary` y su límite exclusivo en `summary_through`; SQLite marca el formato de
sesión como versión 2. S1 necesita procedencia por contribución y un informe
determinista sin convertir el contexto proyectado en historial conversacional ni
adelantar el trabajo de checkpoints completos de S3.

## Decisión

1. **Registro canónico y proyección.** `Session.messages` y `Session.events`
   continúan siendo el registro canónico. La aplicación construye una proyección
   temporal y ordenada para cada solicitud al modelo a partir de contribuciones
   tipadas. S1 conserva los roles, el orden, el contenido y el framing que reciben
   hoy las solicitudes equivalentes. Los mensajes sintéticos de contexto no se
   guardan como turnos ni se envían a `SessionStore`.
2. **Informe de contexto.** Cada solicitud al modelo tiene un `ContextReport`
   neutral respecto del cliente, también para solicitudes de resumen/compactación.
   El informe contiene contribuciones consideradas con categoría, origen estable,
   clase de autoridad, hash del contenido, estado y motivo de inclusión o exclusión;
   incluye estimaciones por contribución y categoría, identificando el estimador y
   su versión. Registra descriptores de salidas generadas, no vuelve a generarlas
   para comparar informes y no confunde estimaciones con uso informado por el
   proveedor. El informe no se envía al modelo, no se persiste en el historial y no
   incluye cuerpos, credenciales ni rutas absolutas. Sus hashes también se tratan
   como metadatos sensibles: no se registran en logs sin redacción.
3. **Checkpoint activo único.** El registro persistido de sesión v3 contiene cero
   o un `context_checkpoint` activo. El objeto guarda el resumen una sola vez, su
   límite `covered_through` (índice exclusivo de `messages`) y los metadatos de
   linaje: `checkpoint_id`, `parent_checkpoint_id` opcional, `source_session_id`,
   el rango de mensajes fuente `[from, through)` y `source_digest`. El digest
   identifica el contenido exacto de la solicitud de resumen, incluido el
   checkpoint previo y los mensajes fuente normalizados. El checkpoint no
   sustituye ni trunca los mensajes o eventos canónicos. No se conserva una cadena
   de cuerpos de checkpoints anteriores.
4. **Ramas.** Una rama conserva el checkpoint si su `covered_through` no excede el
   límite de mensajes seleccionado, de acuerdo con ADR-0019. Si se genera un nuevo
   checkpoint en la rama, su linaje identifica la rama como sesión fuente y enlaza
   el identificador del checkpoint anterior cuando exista. Ninguna proyección,
   resumen o checkpoint crea ni reproduce eventos de autorización.
5. **Migración.** El formato SQLite avanza transaccionalmente de versión 2 a 3.
   El lector acepta los registros v1/v2 existentes y convierte `summary` y
   `summary_through` a `context_checkpoint.summary` y
   `context_checkpoint.covered_through`. Como esos registros no contienen linaje
   verificable, la migración deja ausentes `source_session_id`, los identificadores
   y digests desconocidos; no los inventa. No reescribe todas las filas al abrir la base: la
   siguiente escritura de cada sesión guarda el formato v3 y no vuelve a escribir
   las claves antiguas. Los binarios que solo aceptan v1/v2 rechazan la base v3;
   no se admite downgrade, en línea con ADR-0019. Esta decisión no autoriza
   eliminar la superficie pública Rust de `summary` y `summary_through`; cualquier
   ruptura de ese contrato requiere autorización y versionado explícitos.
6. **Límite de alcance.** Se guarda solamente el checkpoint actual. Retención de
   checkpoints anteriores, recuperación desde checkpoints, compactación atómica y
   políticas completas de ciclo de vida siguen pendientes de S3.

## Alternativas consideradas

- Persistir mensajes sintéticos en `Session.messages`: rechazado; mezcla la
  proyección con el registro canónico y contradice ADR-0022.
- Reemplazar o truncar mensajes originales por el resumen: rechazado; contradice
  ADR-0008 y debilita la auditoría y la creación de ramas.
- Guardar informes completos o todos los checkpoints: rechazado para S1; duplica
  contenido potencialmente sensible y adelanta retención y recuperación de S3.
- Mantener solo `summary` y `summary_through` sin linaje: rechazado; no permite
  identificar la fuente ni comprobar qué entrada produjo el checkpoint.

## Consecuencias

- La composición permanece separada de la persistencia, y el historial original
  sigue disponible para ramas y auditoría.
- El formato v3 requiere lectura de compatibilidad para filas antiguas y bloquea
  downgrades a binarios que no reconocen esa versión.
- Las pruebas de S1 deben verificar procedencia, límites exclusivos, linaje,
  migración v1/v2, determinismo con salidas grabadas y equivalencia de los mensajes
  enviados al modelo.
- Un informe expone hashes y orígenes, no contenido. Los consumidores locales deben
  mantener el informe fuera de logs y proveedores y limitar su exposición a la
  superficie autorizada.

## Seguimiento y evidencia

Resuelve el prerrequisito de modelo de proyección/checkpoint de [#812](https://github.com/dallay/cortex/issues/812)
para S1. ADR-0022 sigue gobernando autoridad y confianza; ADR-0008 conserva el
historial original y ADR-0019 gobierna los cortes de ramas. Esta decisión define
el contrato de datos; no implementa S1 ni el ciclo completo de checkpoints de S3.