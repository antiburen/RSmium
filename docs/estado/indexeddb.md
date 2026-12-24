# IndexedDB

**Resumen:** IndexedDB del navegador: claves y rangos del estándar, mensajes validados, transacciones con su planificación, cursores, registro en disco cifrado con compactación y cuotas.

`indexedDB.open/deleteDatabase/databases/cmp`, versiones con `upgradeneeded`, `blocked` y `versionchange` entre pestañas,
almacenes con clave en línea o generada, índices (únicos, `multiEntry`, rutas de array), transacciones `readonly`, `readwrite`
y `versionchange` con su ciclo de vida, `commit()` y aborto (con vuelta atrás del esquema), `IDBRequest`, cursores con
`continue`, `continuePrimaryKey`, `advance`, `update` y `delete`, `IDBKeyRange`, `getAll`, `getAllKeys`, `getAllRecords` y las
opciones `IDBGetAllOptions`, `count` y la comparación de claves del estándar. Los valores son el clonado estructurado (con
`Blob`, `File`, `ArrayBuffer`, vistas, `Date`, `Map`, `Set`...). Funciona en ventanas y en workers dedicados.

Los datos están en el proceso navegador, particionados por sitio de nivel superior y origen: un registro de escrituras por
origen, cifrado con DPAPI como el resto del perfil, que se compacta reescribiéndolo entero (temporal, a disco y renombrado) cuando
crece más del doble que los datos. Durabilidad relajada como en Chrome: lo confirmado va a disco en como mucho un segundo. En
incógnito nada toca el disco. Se borra desde «Borrar datos de navegación» (cookies y datos de sitios, por intervalo) y desde el
panel del sitio. Cuotas: 512 MB por origen y 4 GB en total; valores de hasta 128 MB y claves de hasta 1 MB. Todo lo que llega
del renderer se valida como hostil (identificadores, ámbitos, modos, tamaños); un error de forma expulsa al renderer.
Si otro programa tiene abierto un archivo y el sistema no deja borrarlo, se anota su nombre (lista sellada `pendientes`, en
la misma carpeta), no se vuelve a leer, se reintenta espaciando (de un segundo a un minuto) y al salir, y al arrancar se
borra antes de leer nada. Si la propia lista no se puede leer, no se lee nada de lo que había y «borrar datos» (todo o por
intervalo) lo borra igual. Lo mismo en Cache Storage, en la caché HTTP y en los registros de service workers
(`rsm_idb::erase`).
Un archivo que no se puede leer (tomado por otro programa, o que no se descifra) no se escribe encima ni se recorta (solo se
recorta la cola que un corte dejó a medias), y la web no ve un origen vacío: `open`, `databases` y `deleteDatabase` fallan con
`UnknownError` y la petición siguiente lo vuelve a intentar, sin reiniciar. Lo que no se descifra en tres arranques y a lo
largo de un día se da por perdido (la misma cuenta que los ajustes, en `<archivo>.fallos`): como lo estropeado, se deja donde
está y el origen empieza en otro archivo. De dos archivos de un origen vale el último que cambió; el otro se queda sin leer
hasta que se borra el origen, que se lleva los dos. Límite: si no se puede leer ni su cabecera y la sesión no ha pedido nada
de ese origen, no se sabe de quién es y solo lo alcanzan «borrar este sitio» (por el nombre), «borrar todo» y el borrado por
intervalo.
Las respuestas esperan en una cola por renderer hasta que caben en su canal; con 32 MB sin entregar, sus lecturas quedan en
la cola de su transacción (en orden) y siguen cuando se vacía. Solo mientras entre todas las transacciones en marcha de ese
renderer haya menos de 64 MiB de operaciones retenidas: pasado eso se ejecutan, y con 512 MiB de respuestas sin recoger el renderer se expulsa.

Conformidad con web-platform-tests (`IndexedDB`, en el arnés de `rsm-webapi`): 1328/1397 subpruebas (95,1 %). Casi todo lo
que falla depende de lo que el arnés no tiene (marcos de otro origen, `RemoteContextHelper`, workers dentro del arnés,
`SharedArrayBuffer`, `Float16Array`, Storage Buckets) o de clonar `DOMMatrix`, `DOMPoint` e `ImageData`.

Medido en release con 100 000 registros pequeños en una transacción: 1,8 s para encolar los `put` y 2,4 s hasta `complete`;
`getAll` de todos 1,6 s; recorrerlos con un cursor 0,8 s (con lectura anticipada); 1 000 `get` sueltos de uno en uno 0,1 s. Con
esos datos cargados el navegador ocupa 40 MB de memoria privada (17 MB son los datos) y el archivo 18 MB.

No soportado o pendiente:
- Los datos de un origen se cargan enteros en memoria del navegador mientras alguna página los usa (se sueltan al cerrarse).
- No hay punto de control de microtareas tras cada oyente, sino tras cada evento: una promesa resuelta en un oyente se ve
  después de todos los oyentes de ese evento (la transacción sigue activa).
- Un `Proxy` de un array se acepta como clave; `Float16Array` no existe (un `SharedArrayBuffer` da `DataCloneError`,
  como en Chrome).
- El documento inicial en blanco de un marco lanza `SecurityError` al usar IndexedDB.
- Sin eventos de cuota del sistema ni `navigator.storage`; sin Storage Buckets.
