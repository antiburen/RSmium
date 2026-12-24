# Cache Storage

**Resumen:** `caches` y `Cache` (Service Workers, seccion de Cache), en construccion por pasos. Hecho: el motor del
navegador (`rsm-cache`), el formato de los mensajes (`rsm-cache-wire`), el disco, el broker y la API en la ventana
(`rsm-webapi-cache`) y en los workers dedicados, y `navigator.storage` (`estimate`, `persisted`, `persist`), con WPT
y pruebas de extremo a extremo con procesos.

Pruebas: `crates/webapi/tests/cache.rs` (la ventana con el motor en el mismo hilo), WPT de
`service-workers/cache-storage` por el motor (`crates/engine/tests/wpt.rs`, con el motor de Cache Storage en el
proceso; minimos en `pruebas/minimos.txt`), WPT de `storage` (los de `navigator.storage`) y
`crates/browser/tests/cache_pagina.rs` (renderer en sandbox: guardar, reiniciar, leer, aislamiento por origen e
incognito, borrado de datos del sitio, un worker y `estimate`). Los WPT que fallan: los que necesitan service worker,
marcos aislados, `storageBuckets`, `navigator.permissions` o cookies en el servidor de pruebas; los de IndexedDB en
`estimate` (el arnes del motor no atiende IndexedDB); y tres de otras areas: `Request.url` pierde el fragmento,
`request.text()` sin cuerpo marca la peticion como usada y `response.body.getReader()` no falla tras consumir el
cuerpo.

Workers: tienen la misma API (y `navigator.storage`, sin `persist`, como en Chrome), con su propia cuenta de bytes
sin respuesta, pero sus llamadas salen por la ventana que los creo, que las cuenta con las suyas antes de enviarlas
(lee el identificador de cada llamada y de cada respuesta sin decodificarlas): el total del renderer no pasa del tope
aunque haya varios workers. Al terminar un worker, la ventana suelta su cuenta y envia `Gone`, con lo que el navegador
cierra su corriente y sus caches en el acto (lo que venga detras en esa corriente expulsa al renderer).

`navigator.storage` (`[SecureContext]`): `estimate()` pregunta al navegador por el mismo canal; el motor de Cache
Storage responde con el uso de la particion que fija el navegador (el de Cache Storage, con el relleno de las opacas,
y el de IndexedDB que le pasa el broker), nunca el de otras. La cuota es la que anuncia Chrome (`CalculateReportedQuota`
en `quota_manager_impl.cc`): el uso mas 10 GiB, igual en incognito, asi que no delata el modo ni el tamano del disco.
`usageDetails` lleva `indexedDB` y `caches` solo si no son cero. `persisted()` y `persist()` dan `false`. Sin
particion (origen opaco, o el documento inicial en blanco de un marco) rechazan con `TypeError`.

API en la pagina (`rsm-webapi-cache`, en JavaScript sobre primitivas de Rust): `caches` (`CacheStorage`: `match`,
`has`, `open`, `delete`, `keys`) y `Cache` (`match`, `matchAll`, `add`, `addAll`, `put`, `delete`, `keys`), solo en
contexto seguro (`[SecureContext]`: en una pagina http no existen) y con origen no opaco (si no, `SecurityError` sin
llegar al navegador). La particion la pone el navegador. `put` y `addAll` comprueban como el estandar (http(s) y GET,
206, `Vary: *`, cuerpo ya usado; `addAll`, ademas, estado 2xx) y leen el cuerpo, que queda usado; `match` y `keys`
devuelven `Response` y `Request` con cabeceras inmutables y los arrays congelados; las consultas grandes se piden por
paginas. Lo que el navegador no acepta se rechaza en la pagina antes de enviarlo: cuerpos de mas de 128 MiB,
lotes de mas de 1000 operaciones o de mas de `MAX_CALL` bytes, mas de 256 cabeceras o 64 KiB de cabeceras
(`QuotaExceededError`), nombres de cache de mas de 1024 unidades (`TypeError`) y mas de 10.000 `Cache` abiertos por
documento (`QuotaExceededError`; se sueltan cuando la pagina los deja de tener, con un `FinalizationRegistry`). Los
bytes de llamadas sin respuesta de las ventanas de un renderer no pasan de `MAX_IN_FLIGHT`: lo que no cabe espera en
la cola de su documento, en orden. Una respuesta ilegible del navegador (o a una peticion que no se hizo) rechaza lo
pendiente con `UnknownError` y deja Cache Storage sin funcionar en esa pagina. Las llamadas pendientes impiden la
cache de ida y vuelta.

Broker y disco: los mensajes `Cache` del protocolo (area 400) van al motor del perfil de la pagina con la particion que
fija el navegador (la misma que IndexedDB); un mensaje mal formado, un manejador ajeno o de otro documento expulsan al
renderer. El perfil normal guarda en `Cache Storage/` del perfil: una carpeta por particion (nombre: resumen de la
particion) con un indice (caches, entradas sin cuerpo, relleno y la clave del relleno) y un archivo por cuerpo, cada uno
sellado con DPAPI con su propia entropia (`rsmium-cache-storage-v1`) y con la particion dentro, que se comprueba al leer.
Cada perfil tiene su motor en su propio hilo (sellar, escribir, buscar o borrar nunca detiene al broker, que es el hilo
de la interfaz). Las llamadas de cada cliente se atienden en orden y por turnos entre renderers y, dentro de cada uno,
entre sus documentos y workers, asi que las lecturas grandes de una pestana no dejan sin servicio a las demas. Una
consulta o un lote largos ceden el hilo cada 20.000 pasos (mirar una entrada es un paso; escribir un cuerpo, mil) y se
siguen despues, con su particion ocupada hasta que terminan y como mucho uno a medias por renderer. Las llamadas esperan
en la cola tal como llegaron y el hilo las decodifica al atenderlas; las de una pagina que se cierra salen de la cola en
el acto. Un borrado de datos va detras de todo lo encolado antes y, si se cierra antes de llegar a el, se aplica al
cerrar. Las violaciones vuelven al broker y expulsan al renderer. Las respuestas van a una cola por renderer que le da trozos a
su canal mientras caben (hasta 16 MiB en el canal) y sigue cuando se vacia: ningun trozo se tira. Contrapresion: con 32
MiB de respuestas sin entregar a un renderer el hilo deja de atenderle (no de guardar, borrar ni soltar clientes), y con
128 MiB entre todos solo atiende a los que no tienen nada pendiente; el broker recoge como mucho 64 MiB por vuelta. El guardado periodico de la interfaz solo lo pide; solo el cierre espera a que este en
disco, sin esperar a la cola ni a que termine un lote a medias: se guarda lo confirmado antes de el, y al cerrar lo
que esta a medias se abandona. Por renderer (no por documento ni worker): 4096 corrientes, una llamada a medias de
como mucho `MAX_CALL` (cabe el mayor `put`), `MAX_IN_FLIGHT` bytes de llamadas sin respuesta y 1.048.576 llamadas;
pasarse expulsa (la API de la pagina lo respeta: rechaza antes un lote mayor y espera respuestas). Entre todos los
renderers de un perfil, 512 MiB de llamadas: por encima, a cada uno le queda su parte a partes iguales, y una llamada de
mas de 64 KiB que no cabe en ella se descarta segun llega y se contesta, en su orden, con `QuotaExceededError`.
Escritura atomica; los cuerpos van a disco al guardarse y los indices cada segundo, tambien con llamadas sin parar, con
tope (100.000 entradas, 64 MiB de indice y 192 MiB
de memoria al leerlo por particion, la misma con la que se lee: por encima, `QuotaExceededError`); los cuerpos que ningun indice cita se borran al cargar. Un indice que no
se puede leer no se pisa, y el sitio no ve una cache vacia: sus llamadas fallan con `UnknownError` y la siguiente lo
vuelve a intentar. El que no se descifra en tres arranques y a lo largo de un dia se aparta (`index.apartado`) y la
particion empieza de nuevo; el que se descifra y no se entiende la deja sin usar en la sesion. Las particiones se cargan al usarse y, por encima de 64
MiB de indices en memoria, se descargan las que no tienen caches abiertas ni cambios pendientes; por encima del doble,
tambien las abiertas que se pueden recargar sin perder nada. Cada entrada se busca por su URL (indices por cache, con y
sin consulta), su `Vary` se lee una vez al guardarla (sin repetidos; mas de 64 nombres distintos se rechaza como `*`,
con `TypeError`; limite propio: el `VaryMatches` de Chromium, rama principal, no muestra ninguno) y los lotes se
deshacen con un registro, sin copiar la cache. Una cache borrada que sigue abierta
conserva en disco los cuerpos que ya tenia hasta que se suelta. El borrado de datos del sitio (por sitio y por
intervalo, con la fecha guardada de cada particion) llega tambien a lo que esta solo en disco; las caches que siguen
abiertas pasan a vivir solo en memoria y la particion estrena clave de relleno. Los cuerpos nuevos de una cache borrada
que sigue abierta no van a disco: cuentan en la memoria, con un tope de 256 MiB (64 MiB por sitio), y se sueltan con su
ultimo manejador. Borrar todo (o un intervalo sin sitio) quita tambien las particiones con el indice ilegible. El incognito va en memoria, con tope
(256 MiB por sitio y 512 MiB en total, cuerpos incluidos), y se olvida, como su IndexedDB, al cerrar su ultima ventana
(el hilo viejo descarta su cola sin esperarlo y deja de contar su uso).

Motor (probado sin procesos): caches por particion (sitio superior y origen), `open`, `has`, `delete`, `keys` de las
caches, `match`, `matchAll`, `keys` (paginadas) y lotes atomicos de `put` y `delete` con el algoritmo de consulta (URL
sin fragmento, `ignoreSearch`, `ignoreMethod`, `Vary` e `ignoreVary`) y `InvalidStateError` entre operaciones del mismo
lote. Una cache borrada sigue valiendo para quien la tiene abierta. Cuota por sitio (dominio registrable, como Chrome:
los subdominios la comparten), sumando IndexedDB del mismo sitio (que a su vez cuenta lo de Cache Storage); al llegar a
la cuota total se desalojan enteras las particiones usadas hace mas tiempo (fecha guardada en disco) sin caches
abiertas, en vez de fallar a todos; un mismo sitio o un mismo renderer no puede desalojar mas de la mitad del total por
hora (se decide con lo que hace falta liberar, no con lo que ocupa la victima, para que no sirva de oraculo). Con disco, el total es el 60 % del espacio libre mas lo ya usado (al menos 1 GiB) y cada sitio, una quinta parte
(al menos 512 MiB).

Respuestas opacas: se guardan enteras (estado, cabeceras sin cookies y cuerpo) con lo que tiene el navegador, nunca con
lo que diga el renderer. De un `fetch()` sin CORS el renderer solo recibe la cabecera opaca y un numero; el cuerpo se
queda en el navegador (`rsm-host`, `parked.rs`), `put` espera al fin de la descarga y manda el numero, y `match`
devuelve otro numero: la pagina ve una opaca vacia y un service worker puede darla de respuesta, con la CSP y la COEP
de quien la recibe. `add` y `addAll` las rechazan (su estado no es correcto), como Chrome. De una opaca `put` no mira
el estado ni `Vary`, y `match` la encuentra diga lo que diga su `Vary`: la pagina no ve ni uno ni otro (como Chrome y
WPT `cache-put`, "opaque-filtered HTTP 206" y "VARY:* opaque response"). Un numero solo vale para el documento que lo
recibio.

Cuota de una opaca: lo que ocupa mas un relleno de hasta 14.431 KiB, que pone el navegador al recibirla a partir de la
particion, la URL de la respuesta y el numero al azar que la red le puso, con una clave que dura lo que el navegador
(lo ya guardado conserva el suyo). No depende del contenido: dos respuestas iguales (con y sin credenciales, antes y
despues de un cambio) dan usos distintos. La misma respuesta da el mismo mientras el navegador siga abierto, tambien si
sale de la cache HTTP (que conserva el numero, incluso tras un 304; Chrome ahi usa la hora de la respuesta) o de
`match`. Una que se guarda sin contenido (mas de 16 MiB, desalojada o sin numero) no falla: cuenta 16 MiB mas su
relleno, y dada de respuesta se pide a la red.

Lo que guarda el navegador sin estar en una cache se cuenta igual, bytes mas relleno, y por esa cuenta se reparte:
1 GiB entre todas y 512 MiB por sitio (en incognito, 256 y 128 MiB), y 256 por documento; 16 MiB por cuerpo. Asi, que
una se desaloje no dice de otra nada que `estimate()` no diga. Primero se van las del mismo sitio, las mas viejas, y
nunca una que alguien este leyendo; las de otro sitio solo si del que pide no queda ninguna, y si ni asi cabe, no se
guarda la nueva (o se corta su descarga). En memoria hay como mucho 64 MiB de cuerpos; el resto va a temporales
(`rsm-aparcadas`, en la carpeta temporal) cifrados con una clave que solo esta en memoria, que el sistema borra al
cerrarlos (tambien si el navegador muere) y que se barren al arrancar. En incognito nada va a disco. Una guardada es un
solo cuerpo lo lean cuantos lo lean: cada lector recibe otro trozo segun consume el anterior.

`Cross-Origin-Embedder-Policy`: como Chrome, un documento (o worker) con `require-corp` o `credentialless` no puede
recuperar con `match` ni `matchAll` una respuesta opaca que guardo otro documento del origen sin esa politica, salvo
que su `Cross-Origin-Resource-Policy` la deje incrustar o, con `credentialless`, que se pidiera sin credenciales: la
llamada entera falla con `TypeError` (`keys` no comprueba, ni hace falta: no entrega respuestas). Lo decide el hilo
del motor con la politica que el navegador asigno al documento por sus cabeceras o, si el documento no la exige, a su
worker de red; los workers `blob:` y `data:` heredan la del documento. Para ello la red dice de cada respuesta si se
puede incrustar y si se pidio con credenciales, y con una opaca se guardan dos cabeceras de marca que la pagina no
ve. Las opacas guardadas por versiones anteriores no llevan marcas y no llegan a ninguna de las dos. Que worker hace
una llamada lo dice el renderer: uno hostil puede saltarse la politica que solo tenga el worker, o poner marcas falsas
al guardar una sin numero, y en ambos casos solo consigue una opaca vacia.

## No soportado (por ahora)
- `navigator.storage.getDirectory()` (OPFS) y `storageBuckets` no existen todavia.
- En el documento inicial en blanco de un marco, `caches` y `navigator.storage` fallan (Chrome los atiende con la
  particion de quien lo contiene).
- Chrome, con discos de menos de 10 GiB, anuncia el disco redondeado; aqui siempre 10 GiB.
- `addAll` no cancela las demas peticiones de red cuando una falla (se descartan sus respuestas).
- La lista de URL de una respuesta guardada solo conserva la ultima y si hubo redireccion (`url` y `redirected`).
- Una respuesta sin cuerpo (`body` nulo) se guarda sin leerla (no queda usada), pero vuelve con cuerpo vacio, salvo
  con estados sin cuerpo (204, 304...). `Response.error()` se guarda y vuelve como tal.
- El tamano de los cuerpos que se pueden guardar lo limita tambien la memoria de JavaScript de la pagina (256 MiB):
  el cuerpo se lee entero antes de enviarlo.
- Cuerpos de mas de 128 MiB por entrada, y lotes (`addAll`) de mas de `MAX_CALL` en total.
- El indice de una particion se guarda entero en cada cambio (con el tope de arriba), no por partes.
- Un mismo renderer con muchos sitios registrables distintos (`*.github.io`) puede ocupar varias cuotas de sitio; el
  tope de desalojo por renderer y hora lo limita, pero no hay cuota por renderer.
- Un solo hilo por perfil: las consultas y los lotes largos ceden por turnos, pero cada turno (hasta 20 escrituras de
  cuerpos, o 100 lecturas), una operacion suelta de un lote y guardar un indice grande no se interrumpen.
- `put` de una respuesta cuyo flujo la pagina ya tomo (`response.body`, o un flujo suyo) la lee como `reader.read()`:
  un `then` que la pagina ponga en `Object.prototype` puede cambiar lo que se lee.
- Una opaca guardada por una version anterior no tiene contenido: dada de respuesta, se pide a la red.
- El relleno no protege contra quien pide el mismo recurso muchas veces de la red (`cache: 'reload'`): cada respuesta
  trae un relleno nuevo y el menor uso visto se acerca al tamano. Pasa igual en Chrome.
- Que un cuerpo guardado por el navegador vaya a memoria o a disco depende de los bytes reales: se puede notar, como
  mucho, en los tiempos. El tope entre todos los sitios es comun: quien lo llena puede notar que otro guarda algo, con
  la precision de su tamano con relleno.
- Con el presupuesto de un sitio ocupado por respuestas que se estan leyendo, las nuevas de ese sitio se guardan sin
  contenido.
- Un `put` de la misma respuesta opaca ya guardada no la marca como usada (Chrome rechaza el segundo sin `clone()`).
- `navigator.storage.persist()` da siempre `false` (no hay permiso de almacenamiento persistente).
