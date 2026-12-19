# Cache Storage

**Resumen:** `caches` y `Cache` (Service Workers, seccion de Cache), en construccion por pasos. Hecho: el motor del
navegador (`rsm-cache`) y el formato de los mensajes (`rsm-cache-wire`). Falta: guardarlo en disco, el broker, la API
en la pagina, `navigator.storage.estimate()`, incognito y el borrado de datos del sitio.

Motor (probado sin procesos): caches por particion (sitio superior y origen), `open`, `has`, `delete`, `keys` de las
caches, `match`, `matchAll`, `keys` (paginadas) y lotes atomicos de `put` y `delete` con el algoritmo de consulta (URL
sin fragmento, `ignoreSearch`, `ignoreMethod`, `Vary` e `ignoreVary`) y `InvalidStateError` entre operaciones del mismo
lote. Una cache borrada sigue valiendo para quien la tiene abierta. Cuota por particion compartida con lo que usen otras
APIs (IndexedDB) y cuota total. Las respuestas opacas no guardan cuerpo, cabeceras ni estado: cuentan con un relleno de
hasta 14.431 KiB fijo por URL y particion.

## No soportado (por ahora)
- Todo lo que necesita el broker y la pagina: aun no hay `caches` en JavaScript.
- Cuerpos de mas de 128 MiB por entrada.
- El cuerpo de las respuestas opacas no se guarda (el renderer tampoco lo recibe nunca): sin service workers, la pagina no
  puede usarlo. `match` devuelve una respuesta opaca vacia.
- `navigator.storage.persist()` dara `false`.
