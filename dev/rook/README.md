# Harness de paridad de Rook

`parity.py` captura y compara respuestas HTTP de servidores Rook en loopback. El harness no sigue redirects, no usa proxies y rechaza URLs que no sean `http://localhost`, `127.0.0.1` o `::1` con un puerto explícito.

## Capturar probes autónomos

Usa `parity.py capture` para probes autónomos que no requieran cambios de estado ni credenciales. Inicia el binario con una configuración y un store SQLite descartables. Usa solo datos sintéticos y upstreams locales. Para los casos R01 de bootstrap, autorización y gateway, usa `capture_gateway.py`; no captures el archivo completo de probes en una sola fase.

```sh
python3 dev/rook/parity.py capture \
  --base-url http://127.0.0.1:3773 \
  --cases /ruta/local/probes-autonomos.json \
  --output /ruta/local/captura.json
```

`captureBody` debe activarse solo para respuestas sintéticas que se puedan guardar. `redactJsonPaths` permite quitar campos sensibles antes de escribirlos. El harness sanea headers sensibles y no guarda el URL, headers de solicitud ni cuerpo de solicitud. No persiste hashes ni tamaños del cuerpo por defecto; `hashBody` y `recordBodySize` requieren una decisión explícita del caso. Las respuestas mayores de 1 MiB fallan de forma explícita.

Para los journeys R01 de autenticación y gateway, usa el capturador black-box. Inicia el binario release dos veces con stores SQLite temporales independientes, crea un provider sintético, y dirige sus llamadas a un upstream loopback programado. El grant del provider se limita a su ID de conexión y al origen local exacto. No se usa un proveedor externo ni se guardan las credenciales sintéticas.

```sh
python3 dev/rook/capture_gateway.py \
  --rook-binary target/release/rook \
  --probes docs/rook/migration/probes.json \
  --output /ruta/local/rook-baseline-gateway.json
```

La captura falla si las dos ejecuciones difieren. Incluye respuestas HTTP, solicitudes upstream saneadas y resultados estables de `usage_history`; no guarda IDs de store, IDs de request ni timestamps por respuesta. El campo `capturedAt` solo marca el momento de la captura. El reloj del binario no está inyectado. `redactJsonPaths` elimina IDs y timestamps dinámicos de cuerpos JSON y eventos SSE antes de guardar la fixture. El proceso conserva solo `HOME`, `PATH`, locale y variables temporales; el `ROOK_CONFIG` heredado se elimina y el servidor recibe la ruta aislada. El setup token se sustituye por uno sintético y no se heredan proxies ni credenciales.

## Comparar

```sh
python3 dev/rook/parity.py compare \
  --cases docs/rook/migration/probes.json \
  --inventory docs/rook/migration/parity.json \
  --expected docs/rook/migration/fixtures/rook-baseline-full.json \
  --actual /ruta/local/rook-candidate-full.json
```

`rook-baseline-full.json` cubre el catálogo actual de probes. `rook-baseline-core.json` se conserva como la fixture histórica de las 14 probes R01 originales.

Antes de comparar, el harness verifica IDs de rutas/casos, probes requeridas con estado `baseline-captured` y exclusiones pendientes de revisión. JSON se compara estructuralmente. SSE se analiza como eventos y conserva su orden; las fronteras de paquetes TCP no forman parte de la comparación. Solo se ignoran los JSON Pointers enumerados en `ignoreJsonPaths`. `acceptedDifferences` permite excepciones explícitas solo para `status` o headers que el caso compare; cada entrada debe indicar el `caseId`, campo, valor exacto del baseline, valor exacto del candidato y una razón. Si un valor deja de coincidir o cambia, el comparador falla. No se pueden aprobar diferencias de cuerpos, efectos persistidos o evidencia upstream con este mecanismo.

## Pruebas del harness

```sh
python3 -m unittest discover -s dev/rook -p 'test_*.py'
```

Las pruebas confirman que el comparador rechaza cambios de status, reordenamiento SSE, diferencias upstream y cambios en resultados persistidos, y que solo normaliza los campos dinámicos declarados.