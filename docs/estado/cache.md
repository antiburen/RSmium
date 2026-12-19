# Cache Storage

**Resumen:** `caches` y `Cache` (Service Workers, seccion de Cache), en construccion por pasos. Hecho: el motor del
navegador (`rsm-cache`), el formato de los mensajes (`rsm-cache-wire`), el disco y el broker. Falta: la API en la
pagina, `navigator.storage.estimate()`, el incognito borrado al cerrar y las pruebas de extremo a extremo de la API.

Broker y disco: los mensajes `Cache` del protocolo (area 400) van al motor del perfil de la pagina con la particion que
fija el navegador (la misma que IndexedDB); un mensaje mal formado, un manejador ajeno o de otro documento expulsan al
renderer. El perfil normal guarda en `Cache Storage/` del perfil: una carpeta por particion (nombre: resumen de la
particion) con un indice (caches, entradas sin cuerpo, relleno y la clave del relleno) y un archivo por cuerpo, cada uno
sellado con DPAPI con su propia entropia (`rsmium-cache-storage-v1`) y con la particion dentro, que se comprueba al leer.
Escritura atomica; los cuerpos van a disco al guardarse y los indices como mucho cada segundo; los cuerpos que ningun
indice cita se borran al cargar. Las particiones se cargan al usarse y, por encima de 64 MiB de indices en memoria, se
descargan las que no tienen caches abiertas ni cambios pendientes. El borrado de datos del sitio (por sitio y por
intervalo) llega tambien a lo que esta solo en disco. El incognito va en memoria.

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
