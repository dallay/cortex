# Protocolo RPC de Huginn

`huginn rpc` abre un canal local y persistente por stdin/stdout. Cada mensaje
usa JSON Lines (JSONL); el protocolo no implementa ni promete compatibilidad con
el RPC de Pi.

## Framing y límites

- Cada solicitud es un objeto JSON UTF-8 por línea. Se aceptan LF y CRLF. EOF
  puede terminar el último registro sin LF.
- `id` debe ser un entero positivo y estrictamente creciente durante el proceso.
  Las solicitudes con IDs repetidos o fuera de orden se rechazan.
- Cada línea de solicitud tiene un máximo de 2 MiB. Un prompt tiene un máximo
  de 1 MiB. UTF-8 inválido o una línea demasiado grande genera un error y cierra
  el canal sin iniciar una inferencia nueva. JSON sintácticamente inválido
  genera una respuesta de error y permite continuar con la siguiente línea.
- El RPC permite una operación `prompt` activa. El cliente puede enviar
  `steer`, `follow_up`, `cancel` y `close` mientras esa operación está activa.
- Las colas existentes limitan steering y follow-ups a 8 mensajes de hasta
  4 KiB cada una. Huginn informa si un steering queda sin entregar y si un
  follow-up no se ejecuta.
- Cada frame de salida tiene un máximo de 1 MiB. Huginn usa una cola de salida
  acotada de 8 frames. Si un evento o una respuesta no terminal no cabe en la
  cola, Huginn cancela la operación activa y termina con un diagnóstico en
  stderr; el cliente debe consumir stdout continuamente. Los resultados
  terminales esperan espacio por un máximo de 5 segundos. Después, el escritor
  tiene 1 segundo para completar el cierre. Si stdout no progresa dentro de esos
  plazos, Huginn termina con error. La salida puede quedar incompleta, pero
  Huginn no descarta eventos silenciosamente ni permite crecimiento ilimitado
  de la cola.

## Solicitudes

Todos los comandos incluyen `id` y `command`.

### `prompt`

```json
{"id":1,"command":"prompt","prompt":"Explica el módulo actual"}
```

Huginn responde cuando acepta la operación. Antes de responder, persiste la
sesión; si falla su creación inicial, Huginn no devuelve un `session_id`, no
inicia el turno y termina el proceso. El `operation_id` es igual al ID de la solicitud;
`session_id` identifica la sesión persistida para usar después con `resume` o
`branch`:

```json
{"type":"response","id":1,"ok":true,"operation_id":1,"session_id":"<uuid>"}
```

Después, Huginn envía eventos correlacionados con `operation_id`:

```json
{"type":"event","operation_id":1,"event":{"type":"turn_started"}}
```

La operación termina con `operation_finished` y estado `completed`, `failed` o
`cancelled`:

```json
{"type":"operation_finished","operation_id":1,"status":"completed"}
```

Si falla el guardado de un turno posterior, Huginn emite
`operation_finished` con `status: "failed"` y vuelve al bucle de solicitudes.
El turno que falló puede no quedar persistido.

Si una plantilla del prompt no se puede expandir, la operación termina con
`status: "failed"` y `reason: "prompt_expansion_failed"`. El follow-up no se
envía al proveedor y Huginn informa que los follow-ups restantes no se
ejecutaron.

### `steer`

```json
{"id":2,"command":"steer","operation_id":1,"text":"Revisa primero los tests"}
```

Huginn recorta los espacios iniciales y finales y agrega el texto normalizado a
la cola de steering del turno activo. La respuesta
indica si lo agregó; luego envía `steering_result` con estado `delivered` o
`undelivered` y el mismo ID de solicitud.

### `follow_up`

```json
{"id":3,"command":"follow_up","operation_id":1,"text":"Después resume el diff"}
```

Huginn recorta los espacios iniciales y finales y pone el texto normalizado en
la cola de follow-ups. La respuesta indica que está
encolado. Si el turno actual termina con éxito, Huginn ejecuta el follow-up como
una operación nueva cuyo `operation_id` es el ID de la solicitud. Si el turno
actual falla o se cancela, Huginn emite un resultado terminal `cancelled` o
`not_run`; no repite automáticamente ningún efecto.

### `cancel`

```json
{"id":4,"command":"cancel","operation_id":1}
```

Huginn cancela solo la operación activa cuyo ID coincide. La cancelación no
revierte un efecto que ya comenzó; si su resultado es incierto, el historial y
el evento terminal reflejan la interrupción. Huginn no repite el efecto.

### `close`

```json
{"id":5,"command":"close"}
```

Huginn deja de aceptar comandos. Si hay una operación activa, la deja terminar
y procesa los follow-ups que ya aceptó; usa `cancel` para interrumpirla. EOF
tiene el mismo comportamiento de cierre ordenado.

## Errores y autorización

Los errores de protocolo usan una respuesta con `ok: false` y un código estable:

```json
{"type":"response","id":6,"ok":false,"error":{"code":"unknown_command","message":"The RPC command is not supported."}}
```

Un JSON inválido o UTF-8 inválido puede producir `id: null` porque Huginn no
puede leer un ID válido. El protocolo rechaza campos desconocidos; no acepta
`allow`, `approved` ni comandos de aprobación. Los permisos se fijan en el
host al iniciar el proceso y `HostPolicy` sigue siendo la única autoridad para
efectos. Una solicitud RPC no puede conceder permisos.

Los errores `invalid_json`, `invalid_request`, `request_id_order`,
`unknown_command`, `prompt_too_large`, `operation_not_active`,
`steering_rejected` y `follow_up_rejected` se limitan a la solicitud indicada;
el cliente puede corregirla y enviar un ID mayor al último aceptado. Los errores
`invalid_utf8`, `line_too_large` e `input_error` cierran el canal después de
informar el problema. Un fallo de stdout termina el proceso. Una falla al crear
la sesión inicial también termina el proceso, sin devolver un `session_id` ni
iniciar el turno; una falla al guardar un turno posterior se informa con estado
`failed` y el proceso vuelve al bucle de solicitudes.

stdout contiene solo frames JSONL del protocolo; los diagnósticos van a stderr.
El proceso usa la persistencia de sesiones configurada. `--no-session` no está
disponible con `rpc`; `resume`, `branch` y `sessions` tampoco son comandos RPC.