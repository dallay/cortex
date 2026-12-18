# Evidencia visual S02

Las capturas las genera `apps/rook/e2e/laravel-providers.spec.ts` con un upstream OpenAI sintético en loopback.

| Dispositivo | Antes: catálogo OpenAI vacío | Después: conexión desactivada | Catálogo con conexión visible |
|---|---|---|---|
| Chromium desktop | `chromium-before.png` | `chromium-after.png` | `chromium-catalog-after.png` |
| Pixel 7 | `mobile-chromium-before.png` | `mobile-chromium-after.png` | `mobile-chromium-catalog-after.png` |

El journey prueba credenciales inválidas y válidas, crea y prueba la conexión, la edita y desactiva, y confirma que sigue visible en el catálogo. Al final el test elimina su propia conexión sintética. El endpoint Codex se intercepta en el spec porque su implementación Laravel corresponde a S05.