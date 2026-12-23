# Validación de schemas MCP

Huginn valida el `inputSchema` de cada herramienta MCP durante discovery y
valida sus argumentos antes de preparar una solicitud de aprobación. La
validación también se repite en `execute`. Un schema malformado o no soportado
impide publicar la herramienta afectada, pero no bloquea el discovery del resto
de las herramientas o recursos del servidor. Argumentos inválidos no generan
aprobación ni llamada al servidor.

Este contrato es un subconjunto deliberado de JSON Schema, no una implementación
completa de Draft 7 ni Draft 2020-12. Huginn no coerciona valores, no elimina
campos, no inyecta defaults y no resuelve referencias.

## Límites

- Schema por herramienta: máximo 16 KiB.
- Propiedades por objeto: máximo 32.
- Nombre de propiedad: máximo 64 bytes.
- Descripción raíz: máximo 1.024 bytes; descripción de propiedad: máximo 512.
- Argumentos serializados: máximo 16 KiB.

## Keywords admitidas

La raíz debe declarar `type: object`. Se admiten `properties`, `required`,
`additionalProperties`, `description`, `title`, `$schema` y `$id`.
`additionalProperties` sigue el valor de JSON Schema y, si falta, permite campos
adicionales. `$schema` solo acepta Draft 7 y Draft 2020-12; `$id` se trata como
metadata y no activa resolución de referencias.

Las propiedades admiten los tipos `string`, `integer`, `number` y `boolean`.
`string` admite `minLength` y `maxLength`. `integer` admite `minimum` y
`maximum` cuando ambos límites son enteros JSON y se comparan sin conversión a
coma flotante. Tipos y keywords no listados, como `pattern`, `enum`, `array`,
`object` anidado, `anyOf`, `oneOf`, `allOf` y `$ref`, se rechazan durante
discovery.

## Migración

Si una herramienta no aparece después de actualizar Huginn, revisa su
`inputSchema` en los logs y elimina keywords que no estén admitidas o valores
explícitos `null` en campos opcionales. Omite esos campos cuando no tengan
valor. Huginn deja fuera solo la herramienta inválida y continúa con las demás
herramientas y recursos anunciados por el servidor.

Ejemplo válido:

```json
{
  "type": "object",
  "properties": {
    "query": {"type": "string", "minLength": 1},
    "limit": {"type": "integer", "minimum": 1, "maximum": 20}
  },
  "required": ["query"],
  "additionalProperties": false
}
```

## Orden de autorización

Huginn valida el schema al descubrir la herramienta. Para cada llamada valida
primero el objeto, los campos requeridos, los campos extra y los tipos. Solo
después prepara la aprobación controlada por el host. Una llamada válida aún
requiere `HostPolicy`; el schema nunca concede permisos. Huginn vuelve a validar
los argumentos al ejecutar la acción para proteger el límite de runtime.

Los errores de schema y argumentos no incluyen el contenido completo del
servidor ni de la solicitud. Una keyword no soportada falla cerrada para la
herramienta afectada; no se ignora en silencio, no bloquea herramientas válidas
y no concede permisos.

## Recursos MCP de texto

Si el servidor stdio anuncia la capacidad `resources`, Huginn registra
`mcp_<servidor>_resources` con las operaciones `list_resources`,
`list_templates` y `read`. Cada operación requiere aprobación host-owned. El
servidor y la URI deben corresponder al mismo catálogo; no se interpretan URI
como rutas locales.

Cada respuesta de listado contiene una página de hasta 64 elementos. Huginn
acepta como cursor siguiente solo un cursor que el servidor haya devuelto; el
proceso limita cada catálogo a 64 páginas y 1.024 URI. Los cursores miden hasta
1 KiB, las URI hasta 2 KiB y el JSON de cada respuesta hasta 48 KiB. Una página
que supera ese límite produce un error en lugar de una respuesta truncada;
Huginn deja disponible el cursor de entrada para volver a intentar la página.
La última página de continuación completada se conserva para repetir el resultado
si su entrega se cancela; esa repetición no vuelve a llamar al servidor. Iniciar
otro listado invalida esta caché. Si una solicitud activa se cancela o se
descarta, Huginn intenta enviar al servidor MCP `notifications/cancelled` para esa
solicitud y conserva el transporte compartido para llamadas posteriores. La
notificación no garantiza que un servidor no cooperativo detenga su trabajo.
Huginn rechaza imágenes, blobs y otros bloques binarios sin escribirlos en
disco. El texto aprobado se incorpora al historial normal como resultado de
herramienta no confiable; no puede cambiar instrucciones ni conceder permisos.