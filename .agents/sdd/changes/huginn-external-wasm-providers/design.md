# Diseño: Providers externos WASM para Huginn

## Enfoque técnico

Implementar un adapter de inference en `huginn-runtime` que cargue un componente WASM local solo cuando la CLI reciba `--experimental-wasm-provider <path>`. El componente exporta metadata estática y dos codecs JSON bajo el contrato nuevo `huginn:external-providers/provider@0.1.0`; no importa interfaces del host. El adapter implementa el `ProviderAdapter` existente y se registra en el `ProviderCatalog` existente. El host conserva la conexión, endpoint, autenticación, HTTP, framing SSE, validación de deltas y ciclo de vida.

La composición ya ofrece el seam necesario: `ProviderAdapter::descriptor`, `create_connection_model` y `ProviderCatalog::register` soportan modelos estáticos, material de conexión y registro por generación. `Providers::stage_adapter` ya rechaza IDs duplicados y limita el catálogo a 1024 modelos. `ModelRouter` fija la conexión y la generación por turno, y propaga revocación y cancelación. No se planea cambiar `huginn-core` ni `huginn-application`; solo se reconsideran si una prueba demuestra un gap de contrato.

## Decisiones de arquitectura

### Decisión: Contrato WASM aislado y separado

**Elección**: Añadir el paquete WIT `huginn:external-providers@0.1.0`, exportar solo `provider` y declarar un world sin imports. Rechazar imports, exports adicionales o ausentes, versión incompatible y archivos que excedan el límite existente de 16 MiB.

**Alternativas consideradas**: Añadir exports al contrato de tools/hooks; importar capacidades de transporte desde el host.

**Fundamento**: El adapter de inference tiene un ciclo de vida y una superficie de datos distintos de tools/hooks. Reusar esos contratos mezclaría capacidades. Un world sin imports mantiene HTTP, filesystem, WASI y secretos fuera del guest.

### Decisión: El guest procesa eventos individuales; el host posee el estado de cada stream

**Elección**: `decode-event` recibe un payload JSON SSE y devuelve una lista JSON de deltas tipados. El decoder invitado es stateless por payload. `WasmProviderModel` mantiene un `StreamDecoderState` nuevo para cada request, ensambla allí los fragmentos de tool calls y descarta ese estado al terminar, cancelar o fallar.

**Alternativas consideradas**: Mantener una instancia guest viva durante todo el stream o solicitar al guest que conserve el ensamblaje entre llamadas.

**Fundamento**: No hay estado WASM compartido entre streams concurrentes. El estado por request en el host satisface el requisito funcional de ensamblar fragmentos antes de emitir una llamada completa y permite validar IDs, argumentos, finish y límites antes de exponerlos. El estado no vive en el componente ni se comparte entre requests.

### Decisión: Usar el catálogo y el lifecycle existentes sin ampliar contratos públicos

**Elección**: `WasmProviderPlugin::activate` resuelve `ProviderCatalogService` y registra un adapter con `catalog.register(ctx, ...)`. El registro, reserva, publicación, `RegistrationLease`, generación, pinning de turno, revocación y cancelación quedan en las implementaciones existentes.

**Alternativas consideradas**: Publicar un `ModelProvider` paralelo desde la CLI o cambiar los servicios de core/application para tratar componentes externos.

**Fundamento**: El adapter actual soporta metadata estática y conexión con secretos del host. `ProviderCatalog` ya rechaza colisiones sin reemplazar adapters y revoca el registro con su generación. No hay evidencia de un cambio requerido en core/application.

### Decisión: Mapear `api_key` al método existente `ApiKey` y enviar Bearer desde el host

**Elección**: Metadata declara una lista no vacía de métodos `none` y/o `api_key`; se mapean a `AuthenticationMethod::None` y `AuthenticationMethod::ApiKey`. `ConnectionSettings.requires_secret` selecciona el método de la conexión: `true` requiere que metadata permita `api_key` y que `ConnectionMaterial.secret` no esté vacío; `false` requiere que metadata permita `none`. Para `none`, el host ignora cualquier secreto opcional. Para `api_key`, el host añade `Authorization: Bearer <secret>`.

**Alternativas consideradas**: Añadir un nuevo método público de auth, permitir OAuth o headers arbitrarios, pasar la credencial al guest.

**Fundamento**: El contrato existente distingue los métodos `None`, `ApiKey` y `OAuth`; las conexiones ya almacenan secretos fuera del descriptor y solo los adapters reciben `ConnectionMaterial`. El Bearer es una regla del transporte de este adapter, no una nueva capability de auth.

### Decisión: Aplicar los límites numéricos aprobados

Los valores iniciales que la spec marcaba como candidatos quedan **confirmados** para este diseño. Los límites de bytes son inclusivos y se miden en bytes UTF-8 cuando el valor es texto.

| Recurso o campo                             |   Límite confirmado | Razón y ámbito                                                                                                                                          |
|---------------------------------------------|--------------------:|---------------------------------------------------------------------------------------------------------------------------------------------------------|
| Archivo del componente                      |              16 MiB | Reutiliza el límite de `load_component_bytes`; se valida antes de compilar.                                                                             |
| Descriptor JSON                             |              64 KiB | Incluye el JSON UTF-8 completo devuelto por `descriptor`; habilita validación antes de registro.                                                        |
| Modelos estáticos                           |                1024 | Coincide con el límite actual de `ProviderCatalog`. Debe haber al menos un modelo único.                                                                |
| ID de provider y de modelo                  |  256 bytes cada uno | Identificador no vacío con los mismos caracteres ASCII de `ConnectionSettings::validate`: `[A-Za-z0-9._:/-]`.                                           |
| Nombre visible                              |     256 bytes UTF-8 | Sin caracteres de control; no truncar ni normalizar.                                                                                                    |
| Ruta relativa                               |     512 bytes ASCII | Segmentos `[A-Za-z0-9._~-]+` separados por `/`; sin segmentos vacíos, `.` o `..`, `%`, `\\`, slash inicial, autoridad, esquema, query ni fragmento.     |
| JSON canónico de entrada                    |              24 MiB | Se mide antes de invocar el guest.                                                                                                                      |
| Cuerpo JSON codificado por el guest         |              24 MiB | Se mide antes de HTTP y se exige JSON válido de nivel superior objeto.                                                                                  |
| Payload SSE entrante por evento             |               1 MiB | Límite del payload de datos entregado al decoder, independiente del framing SSE y de la salida del codec.                                               |
| Respuesta HTTP entrante completa            |              16 MiB | Cuenta todos los bytes recibidos, incluido el framing SSE; lectura incremental, nunca buffer completo.                                                  |
| Salida JSON del decoder por evento          |               1 MiB | Se mide en bytes UTF-8 del string JSON devuelto por `decode-event`, antes de parsear deltas.                                                            |
| Salida JSON del decoder agregada por stream |              16 MiB | Suma de bytes UTF-8 de todas las salidas de `decode-event` del stream; contador separado del presupuesto HTTP y del límite por evento.                  |
| Eventos SSE con campo `data`                |               16384 | Cuenta `[DONE]`; comentarios y eventos sin `data` no cuentan.                                                                                           |
| Memoria guest                               |              64 MiB | Reutiliza `MEMORY_BYTES` del store WASM común. El límite de 16 MiB de tools es específico de tool extensions y no se reutiliza para providers.          |
| Fuel por llamada guest                      |           100000000 | Reutiliza `FUEL`.                                                                                                                                       |
| Yield de fuel                               | Cada 10000 unidades | Reutiliza `YIELD_FUEL`.                                                                                                                                 |
| Llamada guest                               |          5 segundos | Reutiliza `DEADLINE_SECS`; incluye metadata, encoder y decoder, no compilación.                                                                         |
| Invocaciones guest concurrentes             |    1 por componente | Un semáforo compartido entre metadata/encode/decode; rechazar ocupado siguiendo el patrón actual de tool extensions.                                    |
| Timeout HTTP + stream                       | `1..=3600` segundos | Un único deadline total, no renovable por chunk/evento; incluye el encode y limita cada operación guest al menor entre 5 segundos y el tiempo restante. |

La cuota de 24 MiB para request y cuerpo codificado se mantiene separada para cada lado del codec. La evidencia de imágenes es 16 MiB de bytes originales por sesión; Base64 ocupa aproximadamente 21.34 MiB, antes de JSON, mensajes, tools y metadata. Por tanto, 24 MiB deja solo margen limitado para el resto del contexto y **no** garantiza que imágenes máximas y contexto arbitrario quepan juntos. Huginn rechaza el exceso sin truncar ni cambiar de provider.

**Alternativas consideradas**: Reducir el límite a 16 MiB o aceptar cargas mayores y confiar en memoria/fuel.

**Fundamento**: 16 MiB no permite transportar las imágenes existentes después de Base64; un límite mayor aumenta la exposición a consumo de memoria y no está justificado por la evidencia. La cuota 24 MiB preserva una ruta para la carga máxima de imagen con margen limitado y rechazo determinista del exceso.

### Decisión: Limitar la salida agregada del decoder por stream

**Elección**: Aplicar una cuota inclusiva de `16 MiB` a la suma de las salidas JSON producidas por `decode-event` en cada stream de inferencia. Medir cada salida como los bytes UTF-8 del string JSON serializado devuelto por WIT, después de que `decode-event` retorna y antes de parsear el JSON o entregar cualquiera de sus deltas. Mantener esta cuota independiente de `1 MiB` por payload SSE entrante, `16 MiB` de bytes HTTP entrantes totales y `1 MiB` de salida JSON por evento.

**Alternativas consideradas**: Mantener solo el límite por evento y depender del máximo de eventos o del deadline; combinar entrada HTTP y salida de codec en un único contador.

**Fundamento**: El límite agregado iguala el presupuesto de bytes HTTP entrantes y previene que eventos compactos se expandan hasta GiB a través del stream, sin bufferizar la respuesta completa. Contar JSON serializado en bytes UTF-8 conserva la métrica de la spec; los límites separados impiden que una cuota sustituya o consuma el presupuesto de otra.

El contador se inicializa en cero al abrir cada stream. Para cada resultado del decoder, el host primero valida el límite de `1 MiB` por evento y luego suma la longitud UTF-8 con aritmética comprobada; acepta exactamente `16 MiB` y rechaza cualquier resultado que haga que la suma supere ese valor o que cause overflow aritmético. El rechazo ocurre antes del parseo de esa salida y de la entrega de sus deltas: el host aborta la lectura SSE local, cancela el trabajo guest pendiente, descarta los deltas de esa salida y no acepta deltas posteriores ni recurre a otro provider. Los deltas de eventos anteriores que ya se entregaron no pueden retirarse.

### Decisión: Recorrer la ruta del componente con descriptores y no-follow

**Elección**: Reemplazar la apertura ambiental del directorio padre en `engine::load_component_bytes` por un recorrido secuencial de capacidades `cap_std::fs::Dir`. Interpretar una ruta relativa desde el CWD actual: obtener el CWD, añadir los componentes de la ruta sin canonicalizar ni colapsar `..`, y recorrer el resultado absoluto desde su ancla. Para rutas absolutas, conservar el orden original de sus componentes. Derivar una ruta ancla segura de los prefijos de plataforma soportados y usar `Dir::open_ambient_dir` exclusivamente para abrir la raíz o volumen, nunca `path.parent()` ni el CWD. Rechazar cualquier formato o prefijo que no permita seleccionar un ancla segura; en Windows, esto incluye rutas drive-relative, namespaces device/verbatim y rutas root-relative si no se puede determinar su volumen sin ambigüedad.

Inicializar una pila de `Dir` con el descriptor de esa raíz o volumen y procesar los componentes en orden. `CurDir` es no-op. Para cada `Normal`, si queda después algún componente distinto de `CurDir`, abrirlo como directorio mediante `cap_fs_ext::DirExt::open_dir_nofollow` y apilarlo; si es el `Normal` final, abrirlo desde el descriptor superior con `OpenOptionsFollowExt` y `FollowSymlinks::No`. Para cada `ParentDir`, desapilar un descriptor, sin abrir `..`; si la pila solo contiene el ancla, permanecer en la raíz y nunca subir por encima. De este modo, un `Normal` seguido por `..` se valida primero como directorio: `link/../component.wasm` falla en `link` si es symlink, antes de desapilar. El recorrido incluye los componentes del CWD para rutas relativas, no vuelve a abrirlos por ambiente, y rechaza rutas sin un `Normal` final. Consultar `metadata()` del archivo final ya abierto, exigir que sea regular y leer desde ese mismo descriptor. `cap-std` y `cap-fs-ext` ya son dependencias de
`huginn-runtime`; no se agrega dependencia ni código `unsafe`.

**Alternativas consideradas**: Abrir `path.parent()` o el CWD con `Dir::open_ambient_dir`; ejecutar `open_dir_nofollow("..")` desde un descriptor cuyo capability root puede ser el CWD; eliminar `..` antes de inspeccionar los componentes; llamar `symlink_metadata` y luego abrir ambientalmente; canonicalizar y reabrir el resultado; implementar traversal con `unsafe` o una dependencia nueva sin necesidad demostrada.

**Fundamento**: La apertura actual protege solo el nombre final y permite que un ancestro symlink se resuelva antes de entrar al directorio. La pila conserva la semántica de `..` usando descriptores ya verificados y evita tratar `..` como una nueva apertura relativa que podría escapar del capability root. Abrir cada `Normal` intermedio con no-follow detecta symlinks en el momento de recorrerlos, incluso antes de un `ParentDir`, sin la ventana TOCTOU de una comprobación separada. El patrón existente de `snapshot.rs` y `prompts.rs` demuestra el uso local de `open_dir_nofollow`; a diferencia del validador de snapshots, el loader debe admitir rutas CLI relativas y absolutas y procesar `..` en su orden semántico. Antes de implementar, confirmar que la API y su backend garantizan este recorrido en cada OS soportado y para cada prefijo aceptado. Si no pueden garantizarlo, la lectura del componente debe fallar cerrada antes de leer o compilar bytes y la implementación queda bloqueada hasta
adoptar una API segura revisada o aprobar un cambio explícito de soporte; no se permite fallback ambiental, canonicalización con reapertura, comprobación de metadata como sustituto ni `unsafe` propio.

### Decisión: Compilar fuera de workers async sin afirmar un deadline de compilación

**Elección**: Compilar únicamente los bytes devueltos por la lectura descriptor-relative validada y limitada a 16 MiB; ejecutar lectura y `Component::new` síncronos en un `tokio::task::spawn_blocking`. Mantener el deadline de 5 segundos únicamente para llamadas guest. El nuevo camino permite solo un componente por invocación CLI.

**Alternativas consideradas**: Compilar directamente en el executor async; asumir que el deadline guest limita compilación; crear un proceso aislado con timeout duro.

**Fundamento**: `Component::new` actualmente compila de forma síncrona. `spawn_blocking` protege los workers async, pero no cancela ni limita el CPU de la compilación; un tamaño máximo de 16 MiB tampoco garantiza duración acotada. Un límite duro necesitaría aislamiento de proceso, fuera del alcance y no ofrecido por este runtime. El usuario seleccionó «Aceptar residual» el 2026-11-29: acepta que el componente local opt-in de hasta 16 MiB se compile síncronamente en `spawn_blocking`, lo que protege el executor async, pero no limita el CPU ni permite cancelar la compilación. ADR-0021 debe documentar este riesgo y la aceptación ya otorgada. No se debe documentar `spawn_blocking` como garantía de seguridad o deadline ni añadir un límite de CPU o un mecanismo de cancelación.

## Flujo de datos

### Carga y registro

1. `Cli::parse` lee el argumento opcional `--experimental-wasm-provider <path>`. Con `experimental-wasm` deshabilitado, el argumento no se compila en la CLI y Clap lo rechaza. Con la feature habilitada, `main.rs` rechaza el argumento para `auth`, `doctor`, `sessions`, `branch`, `skills` y cualquier otro comando; la ausencia de subcomando conserva el modo `chat` existente.
2. `WasmProviderPlugin::load` usa `engine::load_component_bytes`. Para paths relativos, obtiene el CWD y concatena la ruta sin colapsar `..`; abre con `Dir::open_ambient_dir` solo la raíz/volumen ancla del path absoluto resultante (o el path absoluto recibido), nunca `path.parent()` ni el CWD. Recorre los componentes desde esa ancla con una pila de `Dir`: `CurDir` no-op, cada `Normal` intermedio se abre mediante `DirExt::open_dir_nofollow`, `ParentDir` desapila sin abrir `..` y no sube sobre el ancla, y el `Normal` final se abre con `FollowSymlinks::No`. Rechaza symlinks en cada directorio, incluido un `Normal` seguido por `..`, y en el archivo final. Rechaza prefijos sin ancla segura y falla/bloquea antes de leer o compilar si la API no garantiza no-follow en un OS soportado. Comprueba que el descriptor final sea un archivo regular y lee como máximo `16 MiB + 1` bytes; rechaza el byte adicional antes de compilar. Solo esos bytes validados llegan a `Component::new`; después valida el
   world WIT sin imports y ejecuta `descriptor` bajo el límite de llamada guest. Valida todo el descriptor y su cuota de 64 KiB antes de construir el adapter. No hay actividad de red ni acceso a credenciales durante esta fase.
3. `build_native_with_connections_and_guards` ya inicia el supervisor y publica los servicios de `ProvidersPlugin`, incluido `ProviderCatalogService`. `apps/huginn/src/main.rs` registra después el plugin seleccionado en ese supervisor y vuelve a iniciar/activar plugins antes de llamar a `enable_connection_management` o entrar en la interacción. El manifest del plugin requiere el ID de catálogo existente.
4. `activate` registra el adapter por medio de `ProviderCatalog`. Una colisión, incluida una colisión posterior con un provider integrado, falla sin reemplazar el adapter; el supervisor revoca la generación parcial y no se envía HTTP.
5. Si se activa la gestión de conexiones, los flujos existentes de TUI usan ese catálogo. `run` y `resume` pueden resolver una selección persistida solo si el componente se vuelve a cargar explícitamente en esa invocación. La configuración estática explícita mantiene la precedencia actual y el componente no la sustituye.

La opción es global por convención de Clap, pero `main.rs` valida su alcance antes de cargar el archivo. No se añade a `huginn auth login`; esa composición continúa usando los adapters integrados.

### Inferencia

```text
ModelRouter (selección y generación fijadas)
  -> WasmProviderAdapter::create_connection_model(selection, ConnectionMaterial)
      -> valida provider/model/auth/endpoint + ruta relativa
      -> guarda Secret solo en el adapter host
  -> WasmProviderModel::stream(ModelRequest, CancellationToken)
      -> host crea JSON canónico (incluye imágenes)
      -> guest encode-request(JSON) -> body JSON del provider
      -> host POST endpoint + ruta, Authorization Bearer opcional
      -> HTTP/SSE incremental -> host enmarca cada evento `data`
      -> guest decode-event(payload JSON) -> string JSON serializado
      -> StreamDecoderState host cuenta bytes UTF-8 JSON por stream antes de parsear;
         luego valida y acumula tool fragments y usage
      -> host entrega ModelDelta; al terminador válido entrega tool calls completos + Finished
```

El endpoint base procede solo de `ConnectionMaterial.settings.endpoint`. El host concatena la ruta relativa validada con el path base configurado y verifica que el URL final conserve el mismo esquema, host y puerto. Conserva HTTPS o la excepción existente de HTTP a literal loopback con opt-in por conexión; usa `transport_client`, que deshabilita redirects y proxies para loopback. El guest nunca recibe el endpoint final, el secreto, headers, paths del workspace ni estado de aprobación.

El host envía `POST` con `Content-Type: application/json` y `Accept: text/event-stream`; solo acepta éxito HTTP y respuesta SSE. El request codificado debe ser objeto JSON y medir como máximo 24 MiB. El host verifica `Content-Length` cuando existe y cuenta el tamaño real de cada chunk; rechaza al exceder 16 MiB. La duración total desde el inicio de `stream` hasta el último evento no excede el timeout configurado. Errores HTTP no se entregan al guest ni se guardan en sesión/logs con cuerpos, URLs o secretos.

### Framing SSE, decoder y ciclo de stream

- El host procesa chunks HTTP incrementalmente. Ignora comentarios y eventos sin campo `data`; une varias líneas `data:` con `\n` como exige SSE. Un campo `data` presente cuenta como evento, aunque esté vacío; el decoder lo rechazará si no es JSON válido. `[DONE]` cuenta y el host no lo manda al guest.
- Las cuotas de entrada y salida son independientes: máximo de 1 MiB para cada payload SSE entrante, máximo de 16 MiB para todos los bytes HTTP recibidos (incluido framing/comentarios), máximo de 1 MiB para el JSON devuelto por `decode-event` por evento y máximo agregado de 16 MiB para todas esas salidas JSON durante el stream. Todos son inclusivos y se cuentan en bytes; el framing y los comentarios cuentan solo en el total HTTP, mientras que `[DONE]` cuenta como evento SSE de datos pero no se envía al decoder.
- `decode-event` devuelve un string que representa un arreglo JSON con solo `text`, `tool_call_fragment`, `usage` y `finish`. Antes de parsear ese string, el host mide `output.as_bytes().len()`, valida primero el límite por evento y luego comprueba con aritmética segura que la suma por stream no exceda 16 MiB. Solo después parsea con tipos estrictos y rechaza campos desconocidos, JSON inválido o valores que no cumplen el contrato.
- Si la salida del evento excede cualquiera de sus dos cuotas, el host no entrega ningún delta de esa salida. Aborta el consumo local de SSE y el trabajo guest pendiente, devuelve un error seguro y rechaza cualquier delta posterior; no hace fallback ni espera que se exceda el presupuesto HTTP. La cuota agregada se reinicia para cada stream y no requiere acumular el cuerpo HTTP completo.
- Usage conserva los valores `input_tokens` y `output_tokens` que entregue el evento y se convierte a `ModelDelta::Usage { semantics: UsageSemantics::Cumulative }`. No se suman valores acumulativos.
- El host acumula tool-call fragments por índice, con máximo 64 índices (0–63); un ID reiterado debe coincidir; nombre y argumentos se concatenan. Se conservan los límites ya usados por `SseParser`: ID y nombre no mayores de 256 bytes, argumentos no mayores de 256 KiB. Al finalizar, cada ID debe existir y ser único, el nombre no puede estar vacío y los argumentos deben parsear como objeto JSON. No se emiten fragments como `ToolCall`.
- Solo `stop` y `tool_calls` son finishes válidos. Un finish faltante, malformado o duplicado falla. Después del finish se rechaza texto o tool data; se permite un evento de usage acumulativo sin contenido, para conservar el patrón de usage final de la API compatible existente.
- `[DONE]` y EOF son terminadores, nunca sustitutos del finish. Solo después de finish válido y terminador se validan y emiten todas las tool calls completas y un `ModelDelta::Finished`. EOF con framing incompleto, tool fragments incompletos o sin finish falla. `[DONE]` antes del finish falla. Una llamada incompleta nunca queda ejecutable.

El host puede haber entregado texto antes de descubrir un error tardío del stream, como en el streaming existente; no puede retirar texto ya mostrado. En cambio, no entrega tool calls antes de validar el finish y terminador, por lo que un stream inválido no autoriza efectos.

### Cancelación, revocación y errores

El `CancellationToken` fresco que recibe `ModelProvider::stream` se usa para la solicitud HTTP, cada espera de chunk y cada invocación guest. Cancelar descarta la cola local, elimina el estado de ensamblaje del stream y hace drop del response, store y permiso guest. La revocación de conexión/generación continúa pasando por `ModelRouter`; el modelo fijado no adopta una nueva generación. No se implementa fallback a otro provider. Se conserva solo cualquier retry existente del mismo request ante un `AgentError::Inference` retryable; una colisión, cuota, error de codec, auth, invalidación o revocación no causa sustitución automática.

Los errores del guest se convierten en diagnósticos host genéricos; nunca se presenta su texto arbitrario. Errores de endpoint, status, SSE, cuota y guest no incluyen secreto, URL autenticada, cuerpo remoto ni JSON sensible. La cancelación detiene el trabajo local como mejor esfuerzo y no demuestra que el servidor remoto haya detenido procesamiento o facturación.

## Interfaces y contratos

### WIT nuevo

El archivo `crates/huginn/plugin-api/wit/experimental-providers/provider.wit` define el world sin imports siguiente:

```wit
package huginn:external-providers@0.1.0;

interface provider {
    enum codec-error {
        invalid-input,
        unsupported-shape,
        invalid-output,
    }

    descriptor: func() -> string;
    encode-request: func(request-json: string) -> result<string, codec-error>;
    decode-event: func(event-json: string) -> result<string, codec-error>;
}

world external-provider {
    export provider;
}
```

`descriptor` devuelve JSON UTF-8 estricto, con claves requeridas `id`, `display_name`, `inference_path`, `authentication` y `models`. `authentication` es una lista no vacía de valores `none` y/o `api_key`. Cada elemento de `models` tiene `id` y `supports_tools`. No se permiten claves desconocidas, IDs duplicados, auth desconocida ni modelos vacíos. `display_name` tiene máximo 256 bytes UTF-8 y no contiene controles. El tamaño completo del texto JSON, antes de parsear, no excede 64 KiB.

`encode-request` recibe el siguiente JSON canónico de Huginn y devuelve como string el JSON de request específico del provider:

```json
{
  "model": "<modelo seleccionado>",
  "messages": [
    {
      "role": "user",
      "content": "texto sin imágenes"
    },
    {
      "role": "assistant",
      "content": [
        {"type": "text", "text": "texto"},
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,<base64>"}}
      ],
      "tool_calls": [
        {"id": "call-id", "type": "function", "function": {"name": "tool", "arguments": "{\"x\":1}"}}
      ]
    },
    {"role": "tool", "content": "resultado", "tool_call_id": "call-id"}
  ],
  "max_tokens": 4096,
  "tools": [
    {"type": "function", "function": {"name": "tool", "description": "...", "parameters": {"type": "object"}}}
  ],
  "stream": true,
  "stream_options": {"include_usage": true}
}
```

`tools` se omite si no hay tools. `content` permanece string si el mensaje no tiene imágenes; si las tiene, es una lista de partes `text` y `image_url`. Se aceptan PNG, JPEG y WebP y se codifican con Base64 estándar. `tool_calls[].function.arguments` es texto JSON; resultados conservan `tool_call_id`. El request no contiene endpoint, ruta del workspace, secreto ni permisos. Su texto JSON UTF-8 no excede 24 MiB. El string devuelto por el encoder debe ser un objeto JSON UTF-8 válido de hasta 24 MiB.

`decode-event` recibe un único payload JSON de una o más líneas SSE `data:` unidas por `\n` (no incluye framing SSE, headers ni `[DONE]`) y devuelve un string JSON UTF-8 de hasta 1 MiB por evento. El valor debe ser un arreglo de objetos con uno de estos formatos exactos:

```json
[
  {"type": "text", "text": "fragmento"},
  {"type": "tool_call_fragment", "index": 0, "id": "call-id", "name": "tool", "arguments": "{\"x\":"},
  {"type": "usage", "input_tokens": 10, "output_tokens": 3},
  {"type": "finish", "reason": "tool_calls"}
]
```

En `tool_call_fragment`, `id`, `name` y `arguments` pueden faltar o ser `null`; si están presentes deben ser strings. En `usage`, cada contador puede faltar o ser `null`; si está presente debe ser un entero no negativo. `finish.reason` admite solo `stop` o `tool_calls`. No se aceptan otras variantes, finish reason ni campos. Los fallos devuelven un `codec-error`; el host no propaga mensajes creados por el guest.

Además del límite por evento, el host suma los bytes UTF-8 de cada string JSON devuelto por `decode-event` durante el stream, con un máximo inclusivo de 16 MiB. La medición se hace sobre el JSON serializado crudo devuelto por WIT, antes del parseo y antes de entregar deltas; no cuenta caracteres, deltas parseados ni bytes SSE. El contador pertenece a `StreamDecoderState`, empieza en cero por request y no se comparte entre streams. El host valida ambas cuotas antes de parsear: si la suma excede 16 MiB o hay overflow aritmético, aborta la respuesta local y cancela el trabajo guest pendiente sin exponer deltas de ese evento, sin aceptar deltas posteriores y sin fallback.

### Adaptación al host

Se añaden tipos privados en `huginn-runtime`: `ValidatedProviderMetadata`, `WasmProviderRuntime`, `WasmProviderAdapter`, `WasmProviderModel` y `StreamDecoderState`. `StreamDecoderState` mantiene un contador de bytes UTF-8 de salida JSON del decoder, inicializado a cero por stream; usa la longitud del string WIT antes de deserializarlo y solo autoriza el parseo y la entrega de deltas después de validar los límites por evento y agregado. Una suma que excede 16 MiB o desborda falla cerradamente antes de exponer los deltas de esa salida. El adapter publica un `ProviderDescriptor` con los IDs/nombre/modelos validados y métodos auth traducidos a `AuthenticationMethod` existente. `create_model` no acepta conexiones sin material; `create_connection_model` valida `ModelSelection`, `ConnectionMaterial`, endpoint, auth y ruta, y devuelve el `ModelProvider` ligado a esa conexión/modelo. El adapter no hace descubrimiento de modelos.

El runtime comparte `MAX_COMPONENT_BYTES`, `MEMORY_BYTES`, `FUEL`, `YIELD_FUEL` y `DEADLINE_SECS` de `wasm/mod.rs`/`wasm/engine.rs`. Usa un límite de store de 64 MiB y un máximo de una memoria invitada para que esa capacidad no se multiplique; el límite propio de tool extensions de 16 MiB no aplica. Todas las llamadas WIT usan el mismo semáforo de una plaza por componente, un store limitado nuevo por invocación y un deadline nuevo de máximo cinco segundos. El stream retiene únicamente el estado necesario para el framing y ensamblaje de ese request.

## Cambios de archivos

| Archivo                                                            | Acción                | Descripción                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
|--------------------------------------------------------------------|-----------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `crates/huginn/plugin-api/wit/experimental-providers/provider.wit` | Crear                 | Paquete WIT versionado, world sin imports y exports `descriptor`, `encode-request`, `decode-event`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `crates/huginn/runtime/src/wasm/provider.rs`                       | Crear                 | Loader, validación, runtime limitado, adapter, validación de ruta, HTTP/SSE y estado de decoder por stream.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `crates/huginn/runtime/src/wasm/mod.rs`                            | Modificar             | Registrar el módulo y reexportar `WasmProviderPlugin`; conservar las constantes actuales.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `crates/huginn/runtime/src/wasm/engine.rs`                         | Modificar             | Rehacer `load_component_bytes`: construir el path absoluto preservando `..`, abrir ambientalmente solo el ancla segura root/volume, recorrerlo desde ahí con una pila de `Dir`, abrir cada `Normal` intermedio no-follow, desapilar en `ParentDir` sin abrir `..`, y abrir el `Normal` final con `FollowSymlinks::No`. Validar archivo regular y aplicar 16 MiB sobre el descriptor abierto. Añadir pruebas locales de symlink en cada componente, incluido antes de `..`, y en el archivo final; bloquear la implementación si un OS soportado carece de garantías seguras, sin fallback. |
| `crates/huginn/runtime/src/model.rs`                               | Modificar mínimamente | Hacer visible dentro del crate `wire_message` para reutilizar la conversión existente de roles, imágenes y tool data sin duplicarla. No cambiar el comportamiento de `OpenAiProvider`.                                                                                                                                                                                                                                                                                                                                                                                                     |
| `apps/huginn/src/main.rs`                                          | Modificar             | Añadir el argumento bajo `experimental-wasm`, validar `chat`/`run`/`resume`, cargar antes de interacción y registrar el plugin después de la composición base y antes de `enable_connection_management`. Mantener precedence de configuración estática.                                                                                                                                                                                                                                                                                                                                    |
| `crates/huginn/runtime/tests/wasm_providers.rs`                    | Crear                 | Pruebas runtime de fixture WASM, metadata, codecs, límites, ruta, HTTP/SSE y lifecycle; incluye agregado de salida JSON exactamente en 16 MiB y `+1` byte.                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `crates/huginn/runtime/tests/support/wasm_component.rs`            | Modificar             | Construir, codificar y publicar atómicamente el fixture de provider siguiendo el soporte existente de componentes; configurar salidas JSON válidas con tamaños UTF-8 deterministas para los casos exacto y `+1`. No omitir tests si falta el target WASM.                                                                                                                                                                                                                                                                                                                                  |
| `crates/huginn/provider-bindings/Cargo.toml`                       | Crear                 | Bindings guest mediante el patrón existente de `huginn-tool-bindings`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `crates/huginn/provider-component/Cargo.toml`, `src/lib.rs`        | Crear                 | Fixture Rust guest que implementa el contrato y genera salidas JSON válidas con tamaños UTF-8 configurables para los casos agregados exacto y `+1` byte.                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `Cargo.toml`                                                       | Modificar             | Añadir los crates guest de bindings/component al listado explícito de miembros del workspace. Cargo puede actualizar entradas de paquetes de workspace en `Cargo.lock`; no se prevé nueva dependencia de runtime.                                                                                                                                                                                                                                                                                                                                                                          |
| `apps/huginn/tests/wasm_providers.rs`                              | Crear                 | Pruebas CLI de feature on/off, comandos admitidos, startup, precedencia, carga explícita y una inferencia de loopback.                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `docs/huginn/authoring.md`, `docs/huginn/inference-adapters.md`    | Modificar             | Explicar opt-in, límites de datos sensibles visibles por el guest, aislamiento, auth, ruta, límites y exclusiones.                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `docs/huginn/adr/0021-external-wasm-provider-adapters.md`          | Crear                 | Registrar la excepción experimental a ADR-0013/0014, sus límites y el riesgo residual de compilación. No reescribir los ADR anteriores.                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `docs/huginn/adr/README.md`                                        | Modificar             | Indexar ADR-0021 sin cambiar el contenido histórico de ADR-0013/0014.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `justfile`                                                         | Modificar             | Añadir una receta focal para los tests runtime/CLI de providers WASM y validación de arquitectura.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |

No se esperan cambios a `apps/huginn/Cargo.toml` ni `crates/huginn/runtime/Cargo.toml`: ambos ya conectan `experimental-wasm` con Wasmtime. No se espera cambio a `crates/huginn/core/src/providers.rs` ni `crates/huginn/application/src/providers.rs`; sus métodos y lifecycle existentes cumplen este diseño. No se amplía `apps/huginn/src/auth.rs`.

## Estrategia de pruebas

El comportamiento seguirá RED → GREEN → REFACTOR. Primero se incorpora el fixture local compilado necesario y cada test público debe fallar por la capacidad ausente; luego se implementa el mínimo que lo hace pasar y se refactoriza con tests verdes. No se usan endpoints de Internet. Los tests HTTP usan solo literal loopback y el opt-in HTTP explícito requerido por `ConnectionSettings`.

| Capa                          | Qué cubrir                                                                                                                                                                                                                                                                                                              | Enfoque                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
|-------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Contrato/loader               | WIT/version, exports requeridos, ausencia de imports, metadata válida/malformada, ID duplicado, descriptor 64 KiB y archivo 16 MiB                                                                                                                                                                                      | Integración con fixture WASM Rust compilado a `wasm32-unknown-unknown` y convertido a component. Añadir fixtures locales incompatibles/importadores para probar rechazo.                                                                                                                                                                                                                                                                                                      |
| Lectura segura del componente | Rutas relativas y absolutas; `.` no-op; `subdir/../component.wasm` resuelve desde el CWD recorriendo y luego desapilando `subdir`; `..` en root no sube por encima; symlink en cada `Normal` intermedio (incluido antes de `..`) y en el archivo final se rechaza antes de compilar; archivo regular y límite de 16 MiB | Tests unitarios locales en `crates/huginn/runtime/src/wasm/engine.rs`, dentro de `#[cfg(test)]`, usando `tempfile` y symlinks creados en el filesystem local. Comprobar que `load_component_bytes` falla antes de devolver bytes al compilador; ejecutar los casos en cada OS soportado y bloquear si no se puede garantizar no-follow. No usar `symlink_metadata` seguido de open ambiental como sustituto.                                                                  |
| Codec/request                 | JSON canónico, orden semántico de roles, tools, resultados, imágenes PNG/JPEG/WebP, ausencia de secretos, request/body 24 MiB exacto y +1                                                                                                                                                                               | Tests de serialización y límite; llamadas reales al encoder del fixture. Afirmar que el fixture no observa endpoint ni credenciales.                                                                                                                                                                                                                                                                                                                                          |
| Metadata/ruta/auth            | IDs/nombres/model count, auth `none`/`api_key`, secreto requerido, secreto opcional ignorado, rutas aceptadas y ataques de origen/traversal                                                                                                                                                                             | Tests de validación antes de abrir socket; tabla de entradas con límite y +1. Verificar ruta base `/v1` y origen, redirects deshabilitados y Bearer host-only.                                                                                                                                                                                                                                                                                                                |
| SSE/stream                    | framing incremental entre chunks, CRLF y varias `data:`, comentarios, cuotas separadas de payload SSE (1 MiB), HTTP entrante total (16 MiB), salida codec por evento (1 MiB) y salida codec agregada por stream (16 MiB), event count, `[DONE]`, EOF, finish, usage y texto posterior a finish                          | Servidor loopback local; fixture WASM amplía payloads compactos y genera JSON válido con longitudes UTF-8 deterministas. Aceptar el agregado exactamente en 16 MiB; rechazar el agregado de 16 MiB + 1 byte antes de entregar deltas de ese evento, abortar consumo local, rechazar deltas posteriores y verificar ausencia de fallback, manteniendo las otras cuotas bajo sus límites. Cubrir además cada límite individual exacto/+1 y no bufferizar la respuesta completa. |
| Tool-call y estado            | fragments separados, índices y orden, IDs cambiantes/duplicados, argumentos parciales/malformed/no-object, llamadas incompletas, estado no compartido y llamada completa solamente                                                                                                                                      | Dos streams intercalados con el mismo componente y fixture compilado. Afirmar que `ToolCall` solo aparece después de terminador válido.                                                                                                                                                                                                                                                                                                                                       |
| Lifecycle/cancelación         | conexión revocada durante HTTP y durante llamada guest, sin deltas tardíos, sin generación nueva y sin fallback                                                                                                                                                                                                         | Reusar contrato de `ProviderCatalog`/router y fixtures loopback que bloquean hasta cancelación. Confirmar cancelación local sin afirmar cancelación remota.                                                                                                                                                                                                                                                                                                                   |
| CLI/composición               | bandera feature-gated y solo chat/run/resume; flag sin feature; errores de carga antes de interacción; componente explícito por invocación para selección persistida; configuración estática gana                                                                                                                       | `apps/huginn/tests/wasm_providers.rs` ejecuta el binario con HOME/DB/workspace temporales y fixture compilado. El caso de inferencia usa loopback únicamente.                                                                                                                                                                                                                                                                                                                 |
| Documentación/arquitectura    | enlaces, disclosure de confianza, ADR-0021 sin modificar ADR-0013/0014, boundaries hexagonales                                                                                                                                                                                                                          | Markdown lint focal, diff check y `just huginn-architecture`.                                                                                                                                                                                                                                                                                                                                                                                                                 |

El fixture debe permitir dos secuencias del decoder: una cuyas salidas JSON sumen exactamente 16 MiB y otra que sume 16 MiB + 1 byte sin que ninguna salida supere 1 MiB. Para el segundo caso, puede producir salidas previas que sumen 16 MiB - 1 byte y una salida final JSON válida de 2 bytes (`[]`); así el test prueba el overflow agregado por exactamente un byte y no confunde el resultado con el límite por evento. Los payloads SSE de entrada se mantienen compactos para demostrar que la cuota de salida es independiente del total HTTP.

Comandos focales para la implementación posterior:

```sh
cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_providers
cargo test --locked -p huginn --features experimental-wasm --test wasm_providers
cargo test --locked -p huginn --test wasm_providers
cargo fmt --all -- --check
cargo clippy --locked -p huginn-runtime -p huginn --features experimental-wasm --all-targets -- -D warnings
just huginn-architecture
pnpm exec markdownlint-cli2 "docs/huginn/authoring.md" "docs/huginn/inference-adapters.md" "docs/huginn/adr/README.md" "docs/huginn/adr/0021-*.md"
```

Los tests que compilan componentes requieren el target `wasm32-unknown-unknown`. La receta `just` debe invocar los dos targets de integración anteriores y `just huginn-architecture`. Estos comandos son un plan de validación; no se ejecutan durante esta fase de diseño.

## Migración y rollout

No requiere migración de base de datos. El componente se carga en cada invocación que lo necesita; una selección persistida no instala ni descubre código. El rollout queda detrás de `experimental-wasm` y del flag explícito, con documentación de confianza antes de recomendar el uso. ADR-0021 debe documentar el riesgo residual de CPU durante la compilación y la aceptación explícita del usuario, recibida el 2026-11-29, antes de implementar el runtime. Si luego se retira la capacidad, se elimina flag/registro sin borrar conexiones ni credenciales; una selección persistida sin adapter produce un error accionable. ADR-0021 se conserva como historial y cualquier reversión de decisión va en un ADR posterior.

## Riesgos

| Riesgo pendiente                                                                                                                                                                      | Mitigación o límite conocido                                                                                                                                                                                                                                                                                                                                                                                                 |
|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| La semántica no-follow de prefijos y directorios debe mantenerse en todos los OS soportados, incluidos los paths absolutos y `..`.                                                    | Reutilizar `cap_fs_ext::DirExt::open_dir_nofollow` y `OpenOptionsFollowExt` desde descriptores abiertos; rechazar prefijos que no permitan fijar un ancla segura. Si la implementación de la dependencia no garantiza no-follow en un OS soportado, bloquear el cambio y resolver con una alternativa segura revisada o una enmienda explícita de soporte, nunca con `symlink_metadata` + open ambiental ni `unsafe` propio. |
| La compilación de un componente puede consumir CPU durante un tiempo no acotado: el límite de 16 MiB restringe el archivo, pero `spawn_blocking` no cancela ni limita la compilación. | Mantener la compilación fuera de los workers async y documentar en ADR-0021 este riesgo residual y la aceptación explícita del usuario, recibida el 2026-11-29. Un límite duro requeriría aislamiento de proceso, fuera del alcance actual.                                                                                                                                                                                  |
| Cancelar el stream puede detener el consumo HTTP y el trabajo WASM local, pero no garantiza que el servicio remoto deje de procesar o facturar.                                       | Describir cancelación como mejor esfuerzo y no afirmar cancelación remota.                                                                                                                                                                                                                                                                                                                                                   |
| El guest procesa contenido de conversación, imágenes, tools y respuestas del provider que reciben sus codecs.                                                                         | Requerir selección explícita y divulgar este límite de datos en ayuda CLI y documentación; no pasar endpoint, secretos ni capacidades del host.                                                                                                                                                                                                                                                                              |
