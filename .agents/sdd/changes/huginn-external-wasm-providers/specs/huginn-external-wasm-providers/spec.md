# Especificación de providers externos WASM para Huginn

## Propósito

Esta capacidad permite que Huginn cargue, solo por selección explícita, un componente WASM local
que publique modelos estáticos y traduzca requests y eventos SSE para un provider de inferencia.
El catálogo, la conexión, el transporte HTTP, la autenticación, la autorización, la cancelación y
el ciclo de vida siguen bajo control del host.

Esta spec define un contrato nuevo. No amplía los contratos WASM de tools o hooks ni cambia los
providers integrados. Los límites marcados como **propuestos** son candidatos iniciales para
confirmación durante la revisión de esta spec. La spec puede avanzar con esos valores identificados;
design MUST registrar cualquier confirmación o reemplazo explícito, sin sustituirlos en silencio.

## Requirements

### Requirement: Carga explícita y publicación en el catálogo

El sistema MUST cargar un provider externo solo cuando la persona usuaria indique explícitamente
`--experimental-wasm-provider <path>` en una invocación compatible. Después de validar el componente
y sus metadatos, Huginn MUST publicarlo mediante el `ProviderCatalog` existente y MUST mantener la
generación, selección por turno, revocación y cancelación existentes. La carga del componente MUST
completarse antes de publicar el provider y MUST NOT iniciar solicitudes de red.

#### Scenario: Cargar un componente seleccionado de forma explícita

- GIVEN `experimental-wasm` está habilitado, el comando es `chat`, `run` o `resume`, y el archivo
  local contiene un componente válido
- WHEN la persona usuaria proporciona `--experimental-wasm-provider <path>`
- THEN Huginn valida y publica sus modelos estáticos en el catálogo antes de usar la conexión
- AND la selección de conexión y modelo usa los flujos existentes
- AND la carga por sí sola no realiza solicitudes de red

#### Scenario: Rechazar un ID de provider duplicado

- GIVEN el catálogo ya contiene un provider con el ID declarado por el componente
- WHEN Huginn intenta registrar el componente seleccionado
- THEN el registro falla sin reemplazar el provider existente
- AND no se inicia una solicitud de red ni queda una publicación parcial

#### Scenario: Rechazar comandos no admitidos y la función deshabilitada

- GIVEN la opción se usa con un comando distinto de `chat`, `run` o `resume`, o `experimental-wasm`
  no está habilitado
- WHEN la CLI procesa la invocación
- THEN Huginn rechaza la opción con un error claro antes de cargar o invocar el componente
- AND no inicia solicitudes de red

### Requirement: Lectura descriptor-relative del archivo WASM sin symlinks

En todos los sistemas operativos soportados, el host MUST leer el archivo seleccionado explícitamente
mediante operaciones descriptor-relative desde directorios abiertos y con semántica no-follow en cada
componente de la ruta, incluidos todos los directorios ancestros y el archivo final. El host MUST NOT
canonicalizar la ruta y luego volver a abrir el archivo mediante una ruta del filesystem resuelta
desde el entorno del proceso (ambient path). El host MUST rechazar la ruta si cualquier componente
es un symlink, MUST validar que el objeto final abierto sea un archivo regular y MUST leer y compilar
solo los bytes del archivo abierto y validado. Antes de compilar, el host MUST aplicar el límite
inclusivo existente de `16 MiB` para el archivo del componente. Las pruebas MUST usar el filesystem
local y cubrir los casos de symlink en un directorio ancestro y en el archivo final.

#### Scenario: Rechazar un symlink en un directorio ancestro

- GIVEN `experimental-wasm` está habilitado en un sistema operativo soportado y la persona usuaria
  proporciona explícitamente `--experimental-wasm-provider <path>` cuya ruta local contiene un
  directorio ancestro que es un symlink hacia un directorio con un componente válido
- WHEN Huginn intenta leer el archivo seleccionado
- THEN Huginn rechaza la ruta sin leer el archivo apuntado, compilar el componente ni publicar el
  provider
- AND no inicia solicitudes de red
- AND la prueba usa solo el filesystem local

#### Scenario: Rechazar un symlink como archivo final

- GIVEN `experimental-wasm` está habilitado en un sistema operativo soportado y la persona usuaria
  proporciona explícitamente `--experimental-wasm-provider <path>` cuya ruta local termina en un
  symlink hacia un archivo de componente válido
- WHEN Huginn intenta leer el archivo seleccionado
- THEN Huginn rechaza la ruta sin leer el archivo apuntado, compilar el componente ni publicar el
  provider
- AND no inicia solicitudes de red
- AND la prueba usa solo el filesystem local

### Requirement: Contrato WASM aislado y validado

El componente MUST cumplir el contrato versionado
`huginn:external-providers/provider@0.1.0` y MUST NOT importar capacidades del host, WASI, acceso a
archivos ni red. El contrato MUST exponer únicamente metadatos estáticos, codificación de request y
decodificación de payloads de eventos; MUST NOT extender los contratos de tools o hooks. El host
MUST rechazar componentes con imports no permitidos, exports ausentes, adicionales o incompatibles,
una versión distinta o un archivo de componente mayor que el límite existente de 16 MiB.

#### Scenario: Rechazar imports, exports o versión incompatibles

- GIVEN un componente importa una capacidad del host, omite un export requerido, declara un export
  incompatible o no permitido, o no implementa `huginn:external-providers/provider@0.1.0`
- WHEN Huginn valida el componente
- THEN la carga falla cerrada antes de publicar el provider o iniciar una solicitud de red
- AND ningún host import, WASI, filesystem o socket queda disponible para el guest

#### Scenario: Mantener endpoint y credenciales fuera del guest

- GIVEN una conexión seleccionada tiene un endpoint y puede tener una API key
- WHEN el host prepara metadata, JSON canónico o datos para el decoder WASM
- THEN el guest no recibe el endpoint, la API key, la ruta de workspace ni el estado de permisos o
  aprobaciones del host
- AND el guest solo recibe el JSON de conversación permitido o el payload JSON de un evento SSE

#### Scenario: La carga no causa actividad de red

- GIVEN un componente válido se carga antes de iniciar una conexión
- WHEN termina la validación y publicación del componente
- THEN no se ha enviado ninguna solicitud HTTP
- AND la primera solicitud solo puede ocurrir cuando Huginn inicia explícitamente una inferencia

### Requirement: Metadatos estáticos limitados y validados

El host MUST validar la metadata antes de registrar el provider. Como cuotas iniciales propuestas,
la representación serializada del descriptor MUST medir `<= 64 KiB`. El descriptor MUST declarar
como máximo `1024` modelos estáticos y MUST contener al menos un modelo único. Los IDs de provider y
modelo MUST ser identificadores no vacíos de `<= 256` bytes, con los caracteres ASCII admitidos
por el identificador de conexión existente: letras, dígitos, `-`, `_`, `.`, `:` y `/`. Cada nombre
visible MUST ocupar `<= 256` bytes UTF-8 y MUST NOT contener caracteres de control. Metadata
ausente, duplicada, malformada o fuera de esos límites MUST rechazarse antes de publicar el
provider.

#### Scenario: Aceptar el descriptor en su límite propuesto

- GIVEN metadata válida cuya representación serializada mide exactamente `64 KiB` y cuyos demás
  campos permanecen dentro de sus límites
- WHEN el host valida la metadata
- THEN acepta el descriptor

#### Scenario: Aceptar el máximo propuesto de modelos

- GIVEN metadata válida con exactamente `1024` modelos únicos y sus IDs y nombres dentro de sus
  límites
- WHEN el host valida la metadata
- THEN acepta y publica los modelos estáticos

#### Scenario: Aceptar IDs y nombres visibles en su límite propuesto

- GIVEN metadata válida con un ID de exactamente `256` bytes y un nombre visible de exactamente
  `256` bytes UTF-8 sin controles
- WHEN el host valida la metadata
- THEN acepta ambos valores sin truncarlos

#### Scenario: Rechazar cada límite de metadata al excederlo

- GIVEN cada entrada de prueba excede por separado el límite correspondiente: descriptor de
  `64 KiB + 1` byte, `1025` modelos, ID de `257` bytes o nombre visible de `257` bytes UTF-8
- WHEN el host valida cada entrada
- THEN rechaza cada entrada antes de publicar el provider
- AND no trunca ni normaliza silenciosamente los valores excedidos

#### Scenario: Rechazar metadata malformada

- GIVEN metadata sin ID, sin lista de modelos, con IDs duplicados, con caracteres de control en un
  nombre visible o con autenticación desconocida o contradictoria, incluida una conexión que exige
  secreto cuando el provider declara `None`
- WHEN el host valida la metadata
- THEN rechaza el componente antes de publicar modelos o iniciar una solicitud

### Requirement: Endpoint y ruta relativa no pueden cambiar de origen

El host MUST seleccionar el endpoint desde la conexión de Huginn y MUST combinarlo únicamente con
la ruta relativa validada por el componente. El endpoint MUST conservar la política existente:
HTTPS, o HTTP a un literal loopback con opt-in explícito por conexión; las redirecciones MUST estar
deshabilitadas. La ruta propuesta MUST ser ASCII, no vacía y de `<= 512` bytes. MUST componerse de
segmentos separados por `/`, cada uno coincidente con `[A-Za-z0-9._~-]+`; MUST NOT contener
segmentos vacíos, `.` o `..`. El host MUST rechazar `%`, backslash, slash inicial, esquema,
autoridad, query o fragmento, y MUST garantizar que la URL resultante conserva exactamente el
origen configurado.

#### Scenario: Combinar una ruta relativa válida con el endpoint configurado

- GIVEN una conexión con endpoint HTTPS válido y una ruta relativa válida de `<= 512` bytes
- WHEN Huginn construye el destino de inference
- THEN combina la ruta con el endpoint configurado
- AND conserva el mismo esquema, host y puerto
- AND el host mantiene la política de redirecciones deshabilitadas

#### Scenario: Usar HTTP solo para loopback explícitamente permitido

- GIVEN el endpoint es HTTP a un literal loopback y la conexión habilita explícitamente esa
  excepción
- WHEN Huginn valida el endpoint antes de enviar el request
- THEN el destino puede usarse solo bajo esa excepción local
- AND HTTP a una dirección no loopback o loopback sin opt-in se rechaza

#### Scenario: Rechazar rutas de traversal o con sintaxis de URL

- GIVEN la ruta contiene `..`, `.`, un segmento vacío, `%2e%2e`, `%`, backslash, slash inicial,
  `https://host`, `//host`, `?query`, `#fragment` o más de `512` bytes
- WHEN Huginn valida o combina la ruta
- THEN la solicitud falla antes de abrir una conexión
- AND ningún intento de codificar o normalizar la ruta puede cambiar el origen configurado

#### Scenario: Aceptar la longitud exacta de ruta y rechazar un byte adicional

- GIVEN una ruta relativa válida de exactamente `512` bytes y otra de `513` bytes
- WHEN Huginn valida cada ruta
- THEN acepta la ruta de `512` bytes
- AND rechaza la ruta de `513` bytes antes de abrir una conexión

### Requirement: Autenticación exclusivamente host-side

La metadata MUST permitir únicamente autenticación `None` o la autenticación existente `ApiKey`.
Si declara `ApiKey`, Huginn MUST requerir material de conexión no vacío antes de enviar la
solicitud y MUST enviar el secreto solo como `Authorization: Bearer <key>` desde el host. Si declara
`None`, la conexión MUST poder operar sin secreto; cualquier secreto opcional existente MUST
ignorarse y MUST NOT enviarse; una configuración que exija un secreto para `None` MUST rechazarse.
El host MUST NOT pasar la clave al WIT, al JSON canónico, al cuerpo
codificado por el guest ni a logs o errores. OAuth, headers arbitrarios y combinaciones
contradictorias MUST rechazarse.

#### Scenario: Enviar una API key requerida como Bearer desde el host

- GIVEN la metadata declara `ApiKey` y la conexión contiene una API key válida
- WHEN Huginn envía el request al endpoint validado
- THEN solo el host añade `Authorization: Bearer <key>` al request HTTP
- AND el guest no observa el valor de la clave

#### Scenario: Rechazar una API key requerida que falta

- GIVEN la metadata declara `ApiKey` y la conexión no contiene una API key no vacía
- WHEN Huginn prepara la inferencia
- THEN falla antes de enviar una solicitud HTTP
- AND el error no incluye el valor de ninguna credencial

#### Scenario: Operar sin autenticación y no reenviar secretos opcionales

- GIVEN la metadata declara `None` y la conexión no tiene secreto o conserva material opcional
- WHEN Huginn envía el request
- THEN el request no contiene cabecera de autenticación
- AND el secreto opcional, si existe, no se pasa al guest ni se envía al endpoint

### Requirement: JSON canónico de request y límite de tamaño

El host MUST serializar el `ModelRequest` en JSON UTF-8 canónico basado en la serialización wire
OpenAI existente. El objeto MUST incluir `model` con el modelo seleccionado, `messages` con el rol
y contenido de cada mensaje, y `max_tokens`. Si hay tools disponibles, MUST incluir `tools` con
elementos `type: "function"` y un objeto `function` con `name`, `description` y `parameters`. Los
mensajes con tool calls MUST conservar `tool_calls` con `id`, `type: "function"`, `function.name`
y `function.arguments` como texto JSON; los resultados MUST conservar `tool_call_id`. Sin imágenes,
el contenido del mensaje MUST conservar su forma de texto; con imágenes, MUST usar partes de
contenido `text` y
`image_url`. Cada imagen PNG, JPEG o WebP MUST aparecer como `data:<mime>;base64,...` dentro de la
parte `image_url` correspondiente. El host MUST NOT añadir campos de ruta de workspace, endpoint,
API key o estado de permisos o
aprobaciones. Como cuotas iniciales propuestas, tanto el JSON serializado que recibe el guest como
el cuerpo codificado que devuelve el guest MUST medir `<= 24 MiB`; el host MUST rechazar con error
seguro cualquier valor mayor.

La cuota propuesta de `24 MiB` se basa en los límites existentes de imágenes: `5 MiB` por imagen,
cuatro imágenes por mensaje de usuario y `16 MiB` por sesión activa. `16 MiB` de bytes de imagen sin
codificar requieren aproximadamente `21.34 MiB` en Base64, antes de añadir JSON, mensajes,
herramientas y metadatos. La cuota deja margen para esa sobrecarga, pero MUST NOT interpretarse
como garantía de que cualquier contexto y el máximo de imágenes caben juntos. El host MUST
rechazar requests o cuerpos codificados que excedan la cuota, no truncarlos.

#### Scenario: Serializar el contenido permitido en el formato canónico

- GIVEN un `ModelRequest` con modelo, roles de mensaje, texto, imágenes admitidas, tool calls,
  resultados, tools disponibles y límite de tokens
- WHEN el host construye el JSON del guest
- THEN conserva esos datos con la estructura semántica wire OpenAI existente
- AND cada imagen usa `data:<mime>;base64,...` con el MIME correspondiente a PNG, JPEG o WebP
- AND no incluye campos de endpoint, secreto, ruta de workspace o estado de permisos del host

#### Scenario: Aceptar cada payload en su límite propuesto

- GIVEN una prueba de request mide exactamente `24 MiB` y, de forma independiente, una prueba de
  cuerpo codificado mide exactamente `24 MiB`, con los demás límites satisfechos en cada caso
- WHEN el host aplica el límite correspondiente
- THEN acepta cada valor exactamente en su límite

#### Scenario: Rechazar entradas por encima de la cuota

- GIVEN cada entrada de prueba excede por separado su límite: JSON de entrada de `24 MiB + 1` byte
  o cuerpo codificado de `24 MiB + 1` byte
- WHEN el host aplica el límite correspondiente
- THEN rechaza cada entrada antes de invocar el guest o enviar HTTP, según corresponda
- AND no las trunca ni las reintenta con otro provider

### Requirement: Framing SSE y límites de consumo del host

El host MUST conservar la responsabilidad de leer y procesar el framing SSE de forma incremental;
el guest MUST recibir solo el payload JSON de cada evento de datos, nunca el stream HTTP crudo ni
sus delimitadores SSE. Se conservan como límites separados `<= 1 MiB` para el payload de cada evento
SSE entrante, `<= 16 MiB` para los bytes HTTP entrantes del stream completo (incluido el framing
SSE), `<= 16384` eventos SSE que contengan datos y `<= 1 MiB` para la salida JSON decodificada por
evento. Además, el host MUST limitar a `<= 16 MiB` la suma de bytes UTF-8 de todas las salidas JSON
del decoder, generadas evento por evento durante cada stream de inferencia. El host MUST contar esta
salida agregada de forma incremental y MUST aplicar el límite antes de entregar deltas producidos
por cada salida; el contador MUST reiniciarse al comenzar cada stream de inferencia. El límite
agregado de salida JSON es independiente del límite de bytes HTTP entrantes y del límite de salida
JSON por evento. Eventos de comentario o sin campo de datos no cuentan como eventos de datos;
`[DONE]` sí cuenta como evento SSE de datos, aunque el host lo trate como terminador y no lo envíe
al decoder. Todos los límites de bytes son inclusivos y el host MUST detener el consumo al
excederlos.

#### Scenario: Aceptar stream y conteo de eventos en los límites propuestos

- GIVEN una respuesta de exactamente `16 MiB`, incluido el framing, con exactamente `16384` eventos
  de datos, sin exceder los límites por evento y con una salida JSON agregada del decoder de como
  máximo `16 MiB`
- WHEN el host procesa el stream incrementalmente
- THEN no rechaza la respuesta solo por alcanzar esos límites agregados
- AND no acumula el cuerpo HTTP completo sin límite antes de procesarlo

#### Scenario: Aceptar la salida JSON agregada exactamente en su límite

- GIVEN las salidas JSON del decoder para varios eventos suman exactamente `16 MiB` en bytes UTF-8,
  cada salida individual mide como máximo `1 MiB` y los demás límites del stream se cumplen
- WHEN el host cuenta las salidas de forma incremental durante un stream de inferencia
- THEN acepta el agregado de exactamente `16 MiB`
- AND no rechaza la salida por confundirla con los bytes HTTP entrantes

#### Scenario: Aceptar cada límite por evento en su valor exacto

- GIVEN una prueba contiene un evento SSE de exactamente `1 MiB` y otra prueba produce salida
  decodificada de exactamente `1 MiB` para un evento, cada una dentro de los demás límites
- WHEN el host procesa cada evento
- THEN acepta cada valor exactamente en su límite

#### Scenario: Rechazar cada límite del stream al excederlo por un byte o unidad

- GIVEN los bytes HTTP entrantes, un evento SSE, la salida JSON de un evento, la salida JSON
  agregada del decoder o el total de eventos de datos excede su límite respectivo en un byte o en
  un evento
- WHEN el host procesa el stream
- THEN aborta el stream y devuelve un error seguro
- AND no entrega más deltas después de detectar el exceso
- AND no cambia de provider automáticamente

#### Scenario: Rechazar la salida JSON agregada por un byte

- GIVEN las salidas JSON anteriores del decoder suman exactamente `16 MiB` en bytes UTF-8, cada
  salida individual respeta el límite de `1 MiB` y el stream HTTP entrante permanece dentro de sus
  límites
- WHEN la salida JSON de otro evento hace que el agregado llegue a `16 MiB + 1` byte
- THEN el host aborta el stream de inferencia antes de entregar deltas producidos por esa salida
- AND no espera a que se exceda el límite de bytes HTTP entrantes

#### Scenario: Aplicar el agregado ante amplificación de eventos SSE compactos

- GIVEN eventos SSE compactos mantienen los bytes HTTP entrantes bajo `16 MiB`, cada payload SSE y
  cada salida JSON del decoder respetan su límite de `1 MiB`, hay como máximo `16384` eventos de
  datos y se cumplen los demás límites
- WHEN el decoder amplía esos eventos y sus salidas JSON superan en conjunto `16 MiB` en bytes UTF-8
- THEN el host rechaza el stream por exceder el límite agregado de salida JSON
- AND no usa el tamaño reducido de los eventos SSE como sustituto del conteo de salida del decoder

#### Scenario: Cancelar el consumo local al exceder la salida agregada

- GIVEN el decoder produce una salida JSON que excede el presupuesto agregado restante mientras el
  stream HTTP local aún tiene datos por consumir, sin exceder el límite de `1 MiB` de salida JSON
  por evento
- WHEN el host detecta el exceso antes de entregar los deltas de esa salida
- THEN aborta el stream SSE local y cancela el trabajo guest pendiente
- AND rechaza cualquier delta posterior de ese stream de inferencia

#### Scenario: No recurrir a otro provider al exceder la salida agregada

- GIVEN una salida JSON del decoder haría que el agregado supere `16 MiB` durante un stream de
  inferencia fijado al provider externo
- WHEN Huginn aborta la inferencia por exceso de cuota
- THEN devuelve un error seguro sin cambiar el provider fijado
- AND no inicia una solicitud con otro provider ni entrega más deltas

### Requirement: Semántica del decoder y validación de deltas

El decoder MUST traducir cada payload JSON SSE a eventos tipados y acotados que conserven la
semántica observable de `ModelDelta`. Cada stream de request MUST tener estado lógico de decoder
propio, reiniciado al iniciar el request y descartado al terminar, cancelar o fallar; el estado
MUST NOT compartirse entre streams o requests concurrentes. El decoder MUST ensamblar los fragmentos
de una tool call antes de emitir la llamada completa. Los deltas de usage MUST usar semántica
acumulativa. Solo un finish válido `stop` o `tool_calls` MUST completar la respuesta. Después del
finish, el stream MUST NOT producir contenido ni datos de tool; un finish desconocido, duplicado o malformado
MUST fallar. `[DONE]` o EOF sin finish válido MUST fallar cerradamente. El host MUST validar cada
delta decodificado antes de exponerlo al loop, y MUST NOT exponer tool calls parciales o inválidas
como calls ejecutables.

#### Scenario: Ensamblar fragmentos de tool call antes de emitirla

- GIVEN varios eventos SSE contienen fragmentos de una misma tool call
- WHEN el decoder procesa los eventos y alcanza un finish válido
- THEN Huginn emite una sola tool call completa con identidad y argumentos validados
- AND no expone ningún fragmento como tool call ejecutable antes de completar su ensamblaje

#### Scenario: Mantener usage acumulativo y aceptar finish válido

- GIVEN eventos JSON incluyen usage acumulativo y una respuesta termina con `stop` o `tool_calls`
- WHEN el host valida los deltas del decoder
- THEN cada delta de usage se interpreta como acumulativo
- AND la respuesta solo se considera completada por el finish válido

#### Scenario: Aceptar un terminador después de un finish válido

- GIVEN el stream contiene un finish válido `stop` o `tool_calls` seguido de `[DONE]` o EOF, sin
  contenido ni datos de tool posteriores
- WHEN el host valida el stream
- THEN completa la respuesta exactamente una vez
- AND trata `[DONE]` o EOF solo como terminador, no como sustituto del finish

#### Scenario: Rechazar respuesta sin finish válido o con datos posteriores

- GIVEN el stream termina con `[DONE]` o EOF sin finish válido, usa otra razón de finish, repite el
  finish, produce contenido/tool data después del finish o deja fragmentos de tool call sin
  completar al terminar
- WHEN el host valida el stream
- THEN falla cerradamente y no completa la respuesta
- AND no emite tool calls incompletas ni acepta deltas posteriores inválidos

#### Scenario: Aislar el estado entre streams

- GIVEN dos requests del mismo componente tienen streams activos con fragmentos de tool call
  distintos
- WHEN sus eventos se decodifican de forma intercalada
- THEN cada stream conserva solo su propio estado
- AND terminar, cancelar o fallar un stream no cambia los deltas del otro

#### Scenario: Rechazar salida tipada o JSON de evento inválidos

- GIVEN un payload SSE no es JSON válido, la salida decodificada supera `1 MiB` por evento o un
  delta no cumple el contrato de `ModelDelta`
- WHEN el host procesa la salida del guest
- THEN rechaza el evento antes de exponerlo al loop
- AND no convierte datos arbitrarios del guest en contenido o tool calls aceptados

### Requirement: Cuotas WASM, deadline y pruebas de límites

Los valores iniciales propuestos para esta capacidad son: memoria guest de `64 MiB`, `100000000`
unidades de fuel, yield cada `10000` unidades, máximo de una invocación guest concurrente por
componente y deadline de `5` segundos por llamada guest. La carga de componente conserva el límite
existente de `16 MiB`. El timeout configurado MUST permanecer en el rango existente de `1..=3600`
segundos y el deadline total de HTTP y streaming MUST ser menor o igual al timeout configurado. El
host MUST aplicar el límite de `16 MiB` al archivo antes de compilarlo. El deadline de `5` segundos
por llamada guest MUST NOT presentarse como un límite de compilación. Antes de implementar, el
diseño MUST evaluar el riesgo de consumo de CPU durante la compilación síncrona y registrar una
mitigación o el riesgo residual; el límite del archivo por sí solo no garantiza un tiempo de
compilación acotado.
Estos límites son candidatos explícitos para confirmación en revisión; los escenarios de esta spec
los tratan como valores iniciales, no como decisiones ya aprobadas.

La propuesta de memoria de `64 MiB` coincide con `MEMORY_BYTES` del store WASM común. El proposal de
este cambio menciona `16 MiB` para memoria, pero esa cifra corresponde al límite específico de la
extensión de tools; el límite común confirmado es `64 MiB`. Esta spec registra la discrepancia y
propone reutilizar `64 MiB` para providers, sin cambiar ni atribuirles el límite de tools.

#### Scenario: Aplicar los límites WASM propuestos

- GIVEN el runtime ejecuta un provider externo seleccionado
- WHEN se crea o invoca el componente
- THEN aplica como máximo `64 MiB` de memoria guest, `100000000` unidades de fuel y yield cada
  `10000` unidades
- AND permite como máximo una invocación guest concurrente por componente
- AND limita cada llamada guest a `5` segundos
- AND limita el archivo del componente a `16 MiB`

#### Scenario: Aceptar memoria hasta el límite y rechazar un byte fuera de rango

- GIVEN el guest usa una memoria WASM de exactamente `64 MiB` y después intenta leer o escribir un
  byte en el offset `64 MiB`
- WHEN el runtime aplica el límite de memoria propuesto
- THEN permite la memoria de exactamente `64 MiB`
- AND rechaza el acceso al primer byte fuera del límite

#### Scenario: Aceptar el tamaño máximo del componente y rechazar un byte adicional

- GIVEN un componente válido mide exactamente `16 MiB` y otro mide `16 MiB + 1` byte
- WHEN Huginn valida cada archivo
- THEN acepta el componente de `16 MiB`
- AND rechaza el componente de `16 MiB + 1` byte antes de cargarlo

#### Scenario: No tratar el deadline de guest como deadline de compilación

- GIVEN la compilación del componente ocurre de forma síncrona antes de las llamadas guest
- WHEN el diseño define protección frente al consumo de CPU durante la carga
- THEN evalúa el riesgo residual aunque el archivo esté limitado a `16 MiB`
- AND no atribuye a la compilación el deadline de `5` segundos por llamada guest

#### Scenario: Limitar la duración total de HTTP y streaming

- GIVEN `timeout_secs` está entre `1` y `3600` inclusive
- WHEN Huginn inicia la solicitud y consume su stream
- THEN el deadline total de HTTP y streaming no supera `timeout_secs`
- AND un timeout fuera de `1..=3600` se rechaza antes de solicitar al provider

#### Scenario: Probar límites inclusivos y overflow

- GIVEN una prueba de límites cubre cada cuota de bytes de esta spec
- WHEN el valor mide el límite exacto y luego el límite más un byte
- THEN el valor exacto se acepta y el valor `+1` se rechaza
- AND la prueba cubre descriptor, JSON de entrada, cuerpo codificado, payload SSE por evento,
  salida JSON por evento, bytes HTTP entrantes agregados, salida JSON agregada del decoder, IDs,
  nombres, ruta, memoria guest y tamaño del componente

#### Scenario: Aceptar timeout en los extremos y rechazar fuera del rango

- GIVEN `timeout_secs` vale `1`, `3600`, `0` o `3601`
- WHEN Huginn valida el timeout
- THEN acepta `1` y `3600`
- AND rechaza `0` y `3601`

### Requirement: Revocación, cancelación, errores seguros y sin fallback

La cancelación de request o revocación de la generación MUST detener el consumo HTTP local y el
trabajo guest, MUST descartar deltas aún no entregados y MUST rechazar nuevos deltas de esa
generación. Huginn MUST conservar el pinning del turno, MUST NOT adoptar automáticamente una nueva
generación y MUST NOT recurrir a otro provider al fallar, expirar, ser revocado o exceder cuotas el
provider externo. La cancelación es de mejor esfuerzo y MUST NOT presentarse como prueba de que el
servicio remoto detuvo su trabajo o facturación. Los errores y logs MUST NOT revelar secretos,
URLs autenticadas, cuerpos arbitrarios del provider o payloads sensibles del guest.

#### Scenario: Cancelar una solicitud en curso

- GIVEN una inferencia externa está consumiendo SSE o ejecutando una llamada guest
- WHEN se cancela el request
- THEN Huginn detiene el trabajo local, descarta deltas pendientes y devuelve el resultado de
  cancelación existente
- AND no afirma que el servicio remoto haya detenido su trabajo o facturación

#### Scenario: Revocar la generación durante un stream

- GIVEN una inferencia está fijada a la generación del provider externo
- WHEN el lifecycle revoca esa generación
- THEN la solicitud local se cancela y los deltas posteriores se rechazan
- AND la solicitud no cambia a otra generación ni a otro provider

#### Scenario: Sanitizar errores de transporte y del guest

- GIVEN el endpoint, provider o componente produce una respuesta o error que contiene secretos,
  URL autenticada, cuerpo remoto o datos sensibles
- WHEN Huginn registra o presenta el error
- THEN expone solo un diagnóstico seguro y acotado
- AND no registra ni presenta esos valores sensibles

#### Scenario: Mantener pruebas de transporte solo en loopback

- GIVEN una prueba de provider necesita validar HTTP, Bearer, framing SSE o cancelación
- WHEN la prueba inicia su fixture de transporte
- THEN usa un fixture local de literal loopback con el opt-in explícito requerido
- AND no realiza solicitudes a endpoints externos

### Requirement: CLI explícita, precedencia y divulgación de confianza

La opción `--experimental-wasm-provider <path>` MUST estar disponible solo para `chat`, `run` y
`resume`; MUST NOT habilitar `huginn auth login`, auto-loading, descubrimiento o instalación
automáticos. Una selección persistida que dependa del componente MUST requerir su carga explícita
en cada invocación aplicable. La configuración estática explícita MUST conservar su precedencia
existente sobre la selección persistida y el provider WASM MUST NOT sustituirla. La ayuda CLI y la
documentación de Huginn MUST informar antes del opt-in que el guest puede leer mensajes, imágenes,
tools, resultados de tools y respuestas del provider, pero no recibe endpoint, credenciales ni
capacidades del host. Antes de habilitar esta excepción, ADR-0021 MUST registrar su alcance y
relación con ADR-0013 y ADR-0014 sin modificar esos registros anteriores.

#### Scenario: Exigir carga explícita para una selección persistida

- GIVEN una conexión o selección persistida requiere un provider WASM
- WHEN `run` o `resume` se inicia sin `--experimental-wasm-provider <path>`
- THEN Huginn devuelve un error accionable de provider no cargado
- AND no carga código automáticamente ni cambia a otro provider

#### Scenario: Preservar la precedencia de configuración estática

- GIVEN hay una configuración estática explícita y también existe una selección persistida o una
  ruta de componente WASM
- WHEN Huginn resuelve el provider para la invocación
- THEN conserva la precedencia actual de la configuración estática
- AND no reemplaza esa configuración ni usa fallback automático

#### Scenario: Mantener fuera de alcance el login y el descubrimiento

- GIVEN la persona usuaria ejecuta `huginn auth login` o espera que Huginn descubra o instale
  componentes
- WHEN intenta usar el provider externo
- THEN la función no se añade a ese flujo ni carga componentes automáticamente
- AND Huginn mantiene la conexión y selección por los flujos admitidos existentes

#### Scenario: Informar el límite de datos y registrar la excepción

- GIVEN una persona revisa la ayuda CLI o la documentación antes de cargar un componente
- WHEN decide si confía en el componente
- THEN la información explica qué contenido de conversación puede leer y qué secretos o
  capacidades no recibe
- AND ADR-0021 documenta la excepción delimitada y deja intactos ADR-0013 y ADR-0014

### Requirement: TDD para cambios de comportamiento

La implementación de comportamiento cubierto por esta spec MUST seguir RED → GREEN → REFACTOR.
Antes de implementar cada comportamiento público, debe existir una prueba focal que reproduzca el
comportamiento esperado y falle; la implementación mínima MUST hacerla pasar y el refactor MUST
conservarla verde. Las pruebas de transporte y seguridad MUST usar fixtures locales y cubrir
resultados positivos, negativos y límites aplicables.

#### Scenario: Demostrar la secuencia RED → GREEN → REFACTOR

- GIVEN se va a implementar un comportamiento especificado
- WHEN comienza su cambio de código
- THEN una prueba focal demuestra primero el fallo esperado
- AND el cambio mínimo la hace pasar antes del refactor
- AND la prueba permanece verde después del refactor

#### Scenario: Cubrir límites y entradas adversariales

- GIVEN se implementan metadata, rutas, autenticación, codecs, streaming o lifecycle
- WHEN se ejecutan las pruebas focales
- THEN cubren caminos positivos, valores en el límite, overflow `+1`, entradas malformadas,
  cancelación o revocación y ausencia de fallback según el comportamiento bajo prueba
- AND las pruebas HTTP permanecen limitadas a fixtures de loopback