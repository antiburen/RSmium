# rsmium

**Resumen:** Interfaz, perfil, descargas, incógnito, un renderer en sandbox por sitio y un proceso de GPU aislado que presenta las ventanas.

Medido en release: arranque en 64 ms; 14 MB de memoria privada en reposo y 50 MB con 10 pestañas
(medido antes de conectar el motor de páginas).

JavaScript se puede desactivar en Configuración (general) y por sitio desde la información del sitio; las páginas
internas no pasan por el renderer y nunca ejecutan scripts. Lo que los scripts necesitan del navegador:
- Cookies y `localStorage`: copia en el renderer, enviada con cada documento; las escrituras se aplican a la copia y las
  valida el navegador. `document.cookie` se pregunta al navegador al leerlo y lo contestado vale hasta que este avisa de
  que pudo cambiar, así que leerlo en bucle no cuesta mensajes.
- Diálogos: `alert`, `confirm` y `prompt` bloquean el script hasta que se contestan (la espera no gasta su presupuesto,
  que es de CPU; el navegador no da el renderer por colgado y el compositor sigue desplazando). Como en Chrome: solo en
  la pestaña activa de la última ventana usada y sin minimizar; desde otra, `confirm` y `prompt` salen cancelados y
  `alert` deja seguir y se enseña al volver; cambiar de pestaña o de ventana, navegar, recargar o cerrar los cancela.
  Ninguno en `beforeunload`, `pagehide` ni `unload`, ni en marcos aislados sin `allow-modals`. Los marcos de otro origen
  también preguntan, como en Chrome 159 (guarda la negativa tras una marca apagada): el título dice que habla una página
  incrustada, con la dirección de red de la que viene o sin ninguna (`data:`, `srcdoc` aislado), nunca como si hablase
  el sitio de la pestaña. Hay uno a la vez por pestaña, y desde el segundo de un documento se puede no dejar abrir más
  en toda ella, marcos incluidos. El audio y el vídeo de `<video>` y `<audio>` siguen mientras se espera, y Web Audio también. A diferencia de
  Chrome:
  - Las pestañas del mismo sitio comparten renderer: mientras una ventana tiene un diálogo delante, los scripts de las
    demás pestañas de ese sitio también esperan (a Chrome le pasa solo cuando dos pestañas comparten proceso).
  - Un vídeo que va pintado dentro de la página (girado, o bajo `opacity`, filtros o mezclas), y no compuesto aparte
    por el navegador, se queda en el último fotograma.
  - Sin aviso en la consola al suprimirlos ni marca en la pestaña de un `alert` pendiente.
  - `window.print()` no existe (llamarlo lanza `TypeError`).
  `beforeunload` solo pregunta con activación del usuario y nunca retiene (ver abajo).
- Permisos: cerrar tres veces la pregunta de un origen sin contestarla lo bloquea una semana (como Chrome), hasta que se
  restablecen sus permisos.
- Portapapeles: que una página lo lea pregunta y la decisión se recuerda para su origen; las preguntas de lectura de
  un marco salen con el origen de la pestaña. En modo de prueba las páginas usan un portapapeles en memoria.
- Zona horaria: tabla de cambios de hora de 40 años antes y después del actual; fuera de ahí, el desplazamiento del extremo.
- Enlaces visitados: cada sitio solo ve los que él mismo llevó a seguir (por sitio de nivel superior y origen, en memoria).
- Aleatoriedad y resúmenes: CNG dentro del renderer, comprobado en el sandbox real.
- Un script colgado se corta a los 20 s, y la consola dice dónde estaba. El aviso «la página no responde» (esperar o
  salir) es como el de Chrome: solo lo arma lo que el usuario manda (pulsaciones, teclas, rueda, texto) y la página no
  confirma en 15 s; entonces se pregunta a su hilo principal, con 1 s de plazo. Solo para la pestaña visible de una
  ventana en primer plano; nunca cierra por su cuenta y se quita solo si la página responde. Lo que la página espera del
  navegador (una fuente, los formatos de vídeo, la GPU) no cuenta: el renderer lo va diciendo. A las pestañas ocultas no
  se las vigila; a las de prioridad ociosa se les manda un latido solo para devolverles prioridad si no les llega CPU.
  Se cierra sin preguntar el proceso que solo aloja marcos, y se avisa del que no saluda al arrancar: en los dos, y al
  retirar un renderer sin páginas, no gastar CPU no basta (se le da hasta 60 s). Esos plazos solo cuentan mientras corre
  el navegador (no el tiempo dormido ni parado). Lo mismo al esperar que una página se congele o conteste a
  `beforeunload`, y con el proceso de GPU.
  Heap de 384 MB por página. Los errores sin capturar llegan a la consola con su traza, como en Chrome.

Zoom y cookies por sitio:
- El zoom se recuerda por host (como Chrome), se ve en la barra y su burbuja lo quita, pone o restablece. El de
  incógnito hereda el del perfil, vive en memoria y se olvida con su última ventana.
- Ctrl+rueda, como en Chrome: la página la ve antes (`wheel` con `ctrlKey`) y puede quedársela con `preventDefault`;
  si no, se da un paso de zoom. Sin un oyente que pueda cancelarla bajo el puntero (los de ventana, documento y `<body>`
  son pasivos salvo que digan otra cosa) el zoom no espera a la página; con uno, espera a que conteste, y en una pestaña
  dada por colgada se hace directamente. Con Ctrl, los desplazamientos finos llegan a la página y no cambian el zoom.
- Regla por sitio (información del sitio y Configuración): permitir, bloquear o borrar al cerrar sus cookies y datos;
  vale para el host y sus subdominios, nunca para el dominio de registro entero. Bloqueado, desde la carga siguiente: no se envían ni se guardan cookies (`document.cookie`
  se lee vacío), `localStorage` y `sessionStorage` lanzan `SecurityError`, IndexedDB falla con `UnknownError` y Cache
  rechaza con `SecurityError`, también en sus workers. Lo decide el navegador: un renderer que pida no recibe nada. Lo ya
  guardado no se borra. Web Locks se niega igual (`SecurityError`, «The request was denied.»; el navegador tampoco los
  concede); `BroadcastChannel` sigue, porque Chrome no lo mira. Incógnito hereda las reglas; las que se ponen en él no
  se guardan.
- Borrar al cerrar (la regla, o el ajuste «Borrar los datos de los sitios al cerrar todas las ventanas», desactivado de
  serie, que vale para los sitios sin regla): como permitir mientras dura la sesión; al cerrar la última ventana normal
  (aunque quede alguna de incógnito), al salir y al arrancar (por si la anterior se cortó) el navegador borra cookies,
  Client Hints, `localStorage`, IndexedDB y Cache de esos hosts, y lo que sus páginas recién cerradas aún envíen se
  descarta. Permisos, ajustes, historial y caché HTTP se quedan. Las cookies de dominio que también recibe un subdominio
  permitido se conservan, y las particionadas se borran con su sitio de nivel superior (como Chrome). Vale igual con
  «continuar donde lo dejaste». Distinto de Chrome: tras un cierre brusco, Chrome conserva los datos en el arranque
  siguiente y aquí se borran.

Cookies de terceros (bloqueadas por defecto; en Configuración se puede bloquearlas solo en incógnito o permitirlas),
como en Chrome:
- Las particionadas (`Partitioned`, que exigen `Secure`) se aceptan de terceros y solo se ven bajo el mismo sitio de
  nivel superior, por red y en `document.cookie` de los marcos.
- Excepción por sitio de nivel superior desde la información del sitio o el indicador del omnibox (el ojo, que aparece
  cuando a una página se le bloqueó alguna cookie de terceros que se intentó usar): recarga la pestaña y vale para las
  peticiones, `document.cookie` de los marcos y su `localStorage`, que pasa a ser el de su propio sitio. Se guarda en
  el perfil; la de incógnito acaba con la sesión. Lista y borrado en Configuración.
- Storage Access API en marcos: `document.hasStorageAccess()` y `requestStorageAccess()`. Lo decide el navegador:
  pregunta al usuario la primera vez por par (sitio incrustado, sitio de nivel superior), solo con un clic o tecla
  reciente en el propio marco; recuerda la respuesta (también la negativa), que se lista y se quita en Configuración.
  Con permiso recordado se concede sin gesto. Da acceso a las cookies sin particionar de uso entre sitios del documento,
  en `document.cookie` y en sus peticiones a su propio sitio; no a su `localStorage` (como `requestStorageAccess()` sin
  argumentos en Chrome).
- Borrar datos de navegación tiene una casilla aparte, «Permisos y excepciones de sitios», que borra los permisos, las
  excepciones de cookies y las decisiones de acceso al almacenamiento; «Cookies» ya no borra los permisos.

Historial y cache de ida y vuelta:
- Volver a otra entrada del mismo documento (fragmentos, `pushState`, el visor de imágenes de Wikipedia) no recarga:
  `popstate` con el estado de esa entrada (y `hashchange` si solo cambia el fragmento), y el desplazamiento con que se
  dejó (el del momento del `pushState`, aunque el script siga desplazando). Una recarga que llega con otro origen (CSP
  `sandbox`) es un documento aparte: no recibe el estado del anterior ni comparte sus entradas.
- Las páginas con marcos no entran en la cache de ida y vuelta (sus marcos viven en otros procesos).
- Al salir de un documento, su página queda viva y congelada en el proceso de su sitio (sin tareas, temporizadores ni
  red) y volver atrás o adelante la muestra en un fotograma, con `pagehide`/`pageshow` y `persisted`. Presupuesto: las 2
  más recientes por pestaña, 6 en total, 10 minutos, y ninguna con menos de 1 GB libre o más del 80 % de memoria en uso
  (con poca memoria se vacía antes de descartar pestañas). Solo en memoria y por pestaña: cerrar la pestaña o la ventana
  (también de incógnito) o borrar datos la vacía.
- No entran, como en Chrome: documentos con `Cache-Control: no-store`, sin terminar de cargar, con peticiones en curso
  (también `fetch`/XHR), con reproductores de medios abiertos, con workers o con oyentes de `unload`; tampoco al recargar
  ni al sustituir la entrada, ni las páginas internas o de error.
- Mientras la página nueva no pinta, se sigue viendo la imagen de la anterior (como mucho 5 s).
- Al dejar un documento (también al cerrar la pestaña o cuando su página va a otro proceso), él y sus marcos reciben,
  como en Chrome, `pagehide` sin `persisted`, `visibilitychange` a `hidden` y `unload`; al entrar en la cache de ida y
  vuelta, `pagehide` con `persisted` y `visibilitychange`. Los tres oyentes tienen 500 ms en total (lo que da Chrome a
  `unload`); si se agotan, el documento ya no ejecuta nada más y la navegación sigue. Sus últimas escrituras de cookies
  y almacenamiento se aplican con su origen, y lo que pida entonces con `keepalive` (`sendBeacon`, `fetch`) sale en su
  nombre y sin respuesta, hasta 16 peticiones y 64 KiB de cuerpos por documento; nada más (ni ventanas, ni navegación,
  ni diálogos, ni permisos, ni lecturas). Una vez enviadas son del navegador, con la CSP, el CORS, el `Referer` y las
  credenciales decididos al pedirlas. En vuelo, como mucho 8 (128 KiB) por sitio y 16 (256 KiB) por perfil, con 30 s de
  plazo; las que no caben esperan turno en el navegador (32 por sitio, dentro de esos 128 KiB; 128 y 1 MiB entre todas,
  contando URL y cabeceras) y solo se descartan si tampoco caben ahí. De las que tenía en curso al irse, las que pidió
  con `keepalive` (antes o en `beforeunload`) siguen hasta 64 KiB por documento, 16 por sitio y 24 por perfil, con 30 s
  desde entonces y sin respuesta; las demás se cancelan. Siguen también si su renderer cae; se cortan (y se olvidan las
  que esperan) si se le expulsa o al cerrarse el perfil o el navegador. Chrome no tiene estos topes por sitio ni el plazo. El navegador
  recuerda 10 s las 32 últimas páginas cerradas, cada una solo para su renderer. Un renderer sin páginas termina en
  cuanto contesta a un `Ping` enviado tras la última (ya corrieron sus oyentes de salida y llegó lo que enviaron), o a
  los 8 s si no contesta. Al cerrar el perfil de incógnito o borrar los datos se olvida lo que sus documentos retirados
  aún podían enviar, y los renderers de incógnito en retirada terminan en el acto (una sesión nueva nunca reutiliza su
  proceso).
- Antes de dejar una página, por algo que hace el usuario (barra de direcciones, atrás y adelante, recargar, cerrar la
  pestaña o la ventana, salir del navegador) o que empieza ella misma (`location`, enlaces, formularios, `history`,
  `location.reload()`), como Chrome (medido): `beforeunload` en ella y en sus marcos, y si alguno pide confirmar y su documento
  tiene activación del usuario, un diálogo del navegador con texto fijo ("¿Salir del sitio?"). La activación la decide
  el navegador con la entrada que entregó, solo la del documento actual; vale también para los que lo contienen y para
  los de su mismo origen en la pestaña, no para un marco de otro sitio; un marco aislado sin `allow-modals` no pide.
  Los oyentes tienen 500 ms y el navegador no espera a un renderer más de 1 s; lo que intentan entonces (diálogos,
  ventanas, navegaciones, permisos) no sale. Un diálogo por pestaña; al cerrar una ventana o salir del navegador se
  pregunta pestaña a pestaña (todas las ventanas, en orden), la que pregunta se pone delante, y si el usuario se queda
  no se cierra nada. La carga de un marco que ya tiene documento (navega él, lo navega su página o cualquiera por su
  nombre, su `src`, recargarlo) pasa por `beforeunload` en el marco y los suyos, con las mismas reglas. Tras quedarse
  el usuario, lo que pida la página sale sin preguntar hasta otra entrada suya: Chrome la deja preguntar otra vez en
  seguida (medido), y así una página no encadena diálogos.
- Entrada: el renderer atiende la entrada del usuario antes que la red y los avisos de sus hilos (como las tareas de
  entrada de Chrome); las órdenes de edición (Copiar, Pegar, Deshacer...) van con ella, en orden. Un clic en Wikipedia tras cargar se atendía en 0,6-1,1 s; ahora en 16-60 ms.

No soportado o pendiente:
- `document.referrer` sale de la navegación con su política (vacío al volver atrás o recargar); `history.length` es el
  de la pestaña, con un máximo de 50.
- `beforeunload` de lo que empieza la propia página llega cuando termina el script que navega; en Chrome, dentro de
  la misma llamada (antes de que vuelva `location.href = ...`).
- Las pestañas y marcos de un origen comparten `localStorage`, y los marcos de una pestaña, su `sessionStorage` (los de
  otro sitio, aparte de los documentos de ese origen que sean del sitio de la pestaña); entre procesos las escrituras
  pasan por el navegador, que las pone en orden, y cada documento menos el que escribió recibe el evento `storage`. No lo reciben los `about:blank` de
  un marco sin cargar (se dispara en la ventana de la pestaña o del marco), ni hay evento al borrar datos del sitio; una
  escritura de un `about:blank` así tampoco avisa a la ventana que lo contiene.
- Con varias escrituras sin contestar y el cupo de envío agotado, las que un documento que se va no llegó a mandar se
  pierden: su copia las tuvo y el navegador no.
- Los enlaces visitados no se guardan entre sesiones.
- Si otro programa tiene abierto un archivo del perfil y no deja sustituirlo, lo nuevo queda al lado
  (`<archivo>.nuevo`, siempre entero) y es lo que se lee; lo que se borró no vuelve. El archivo tomado conserva lo viejo
  en disco hasta el siguiente guardado o arranque que pueda sustituirlo.
- Los ajustes se guardan dos veces, en `ajustes.bin` y en `ajustes-copia.bin`, con un número que sube en cada
  escritura; la copia va antes, y lo que se borra de ellos se quita de las dos en el acto. Si al arrancar el principal
  está tomado o dañado, valen los de la copia. Solo si no se lee ninguno de los dos se arranca sin ellos: ninguna
  página ejecuta JavaScript y una barra lo dice, con un botón para reintentar; al leerlos se va y las páginas se
  vuelven a cargar (no las que llegaron de enviar un formulario ni las que tienen algo escrito). En ese caso un sitio con las cookies y los datos
  bloqueados puede usarlos mientras tanto.
- Lo que se lee entero y no se descifra en tres arranques, pasadas 24 horas desde el primero, se aparta y se empieza
  de nuevo. Al arrancar, las esperas a quien tenga tomados los archivos comparten un plazo de 250 ms.
- Ajustes, historial, marcadores, descargas y sesión que están y no se pueden leer (tomados, o sin descifrar) no se
  escriben encima: el navegador arranca sin ellos, reintenta (de un segundo a un minuto y al salir) y al leerlos los
  junta con lo de la sesión; lo que se borrara mientras tanto se apunta en `<archivo>.borrar` y se aplica antes, y lo
  que alcanza a todo se cumple sin leerlos. La sesión de antes sin leer no se restaura sola: al leerla, sus pestañas
  quedan en «cerradas», sin su atrás y adelante.
- Lo nuevo de mientras tanto se guarda al lado, en `<archivo>.entretanto` (también contraseñas, direcciones, cookies,
  HSTS y `localStorage`), se carga en los arranques siguientes (la sesión guardada ahí es la que se restaura) y pasa a ser
  el archivo cuando lo de antes se junta o se aparta: en un perfil copiado a otro equipo, que no se descifrará nunca, no
  se olvida lo hecho allí. «Borrar datos» alcanza a los dos. IndexedDB y Cache Storage no tienen
  esto: el sitio con datos de antes ilegibles recibe un error hasta que se apartan (los service workers escriben lo
  nuevo en otro archivo). Límites: sin haber leído los ajustes ni su copia, un cambio de vuelta al valor de fábrica no
  se conserva, y un permiso o un zoom quitados sin «borrar datos» ni el panel del sitio vuelven; borrar el historial
  por periodo descarta entera la sesión anterior sin leer. Lo dañado se aparta (se guardan el primero y el último); «borrar datos»
  quita lo apartado y los temporales `.*.tmp` de lo que borra.
- Lo mismo con cookies, HSTS y `localStorage`: sin leer, la sesión empieza sin ellos y al leerlos se juntan (manda lo de
  ahora). Sin los ajustes ni su copia no se sabe qué cookies no debían pasar de sesión: las guardadas se usan, lo que se
  borre se cumple, pero no se escribe ninguna nueva. Límites: como mucho 10 000 borrados apuntados por almacén, y si el
  disco deja de escribir justo entre leer y guardar y el navegador se cierra, lo apuntado se pierde.
- «Borrar este sitio» alcanza a lo ilegible de IndexedDB, Cache Storage y service workers reconociéndolo por el nombre,
  solo para el origen de la página y su propio sitio: lo de otros orígenes incrustados que no se pueda leer sigue hasta
  «borrar datos».
- «Continuar donde lo dejaste» vuelve con las ventanas y sus pestañas (URL, título, fijadas, orden y activa) y, de cada
  una, su atrás y adelante (6 entradas a cada lado, como Chrome) con `history.state`, el estado de la Navigation API y el
  desplazamiento, en `sesion-historial.bin`, cifrado, con 16 MiB en total. Cada
  5 s solo se escribe si algo cambió: el archivo se rehace cuando cambia una entrada y, si solo cambió el
  desplazamiento, va en uno pequeño (`sesion-desplazamiento.bin`; Chrome escribe, cada 2,5 s, solo la entrada que
  cambió). Lo escrito
  sin enviar en los formularios (texto, áreas, casillas, botones de opción y listas) vuelve al recorrer el historial y
  al restaurar, como en Chrome (sin eventos, solo en un documento de la misma dirección y con los mismos controles; no
  al recargar). En disco va cifrado en `sesion-formularios.bin`, con 64 KiB por valor, 256 KiB por documento y 4 MiB
  en total, y solo si está encendido «Guardar también el texto a medio escribir en formularios» (por omisión sí).
  Nunca contraseñas (ni un campo que lo haya sido), ocultos, archivos, `autocomplete=off`, `cc-*`, `one-time-code`,
  `current-password`, `new-password`, desactivados o de solo lectura; y a disco nunca llega lo de incógnito ni lo de
  sitios que se borran al salir. Tampoco van a disco los valores que parecen números de tarjeta (13 a 19 dígitos que
  cumplen Luhn; con ellos se queda fuera su formulario entero), los campos cuyo `name` o `id` dicen `cvc`, `cvv`, `csc`
  o `iban`, ni lo escrito en páginas con `Cache-Control: no-store`.
  Incluye los controles de árboles en sombra (abiertos o cerrados), identificados además por sus anfitriones; lo que
  diga un anfitrión (`autocomplete`, un formulario con `off` a su alrededor, `cvc` en su nombre) vale para lo de dentro,
  y un número de tarjeta en un campo suelto o en sombra deja fuera del disco todos los sueltos y los de sombra.
  También vuelve lo de los marcos del mismo sitio que la pestaña (ellos y los que los contienen): el navegador los
  reconoce por su orden en el árbol y la URL de su documento; hasta 16 marcos y 256 KiB entre todos, 8 niveles. Un marco
  que navega suelta lo suyo, y con un número de tarjeta en cualquier documento de la página de los marcos no va nada a
  disco. No entran los de otro sitio, los de origen opaco, `srcdoc`, `about:blank`, `data:`, `blob:` ni los de
  documentos `no-store`; volver atrás dentro de un marco tampoco lo devuelve. Faltan los elementos propios;
  `contenteditable` no, como en Chrome. El
  desplazamiento vuelve también al recargar y al recorrer el historial, salvo con `history.scrollRestoration = "manual"`.
  Tras restaurar (y en una pestaña duplicada), atrás y adelante entre entradas de un mismo documento no lo vuelven a
  cargar, como en Chrome. La pulsación larga, el arrastre hacia abajo o el botón derecho en atrás y adelante abren la
  lista: las 12 entradas más cercanas (también las que los botones se saltan) y, si hay más, dónde cambia el sitio, con
  sus iconos (no se guardan: una restaurada lleva el de otra entrada de su sitio en la pestaña, o el globo, hasta que se
  vuelve a ella) y «Mostrar historial completo». De los sitios que
  se borran al salir quedan las direcciones sin su estado; borrar el historial de un periodo quita las entradas
  visitadas en él, sea cual sea su dirección (menos la actual), borrar una dirección quita las suyas y borrar datos, el
  estado. Las cookies de sesión también vuelven con esa opción, cifradas como las demás; nunca las de incógnito ni las de
  sitios que se borran al salir, y al quitar la opción salen del disco (Chrome las guarda siempre y decide al arrancar si
  las recupera, también tras un cierre brusco; aquí solo llegan al disco con la opción). El `sessionStorage` de cada
  pestaña lo guarda el navegador (sigue al cambiar de sitio) y vuelve igual, en `sesion-almacen.bin`, cifrado, con 5 MiB
  por pestaña y 16 MiB en total; no el de los marcos de otro sitio, ni lo que una página escriba mientras el navegador
  se cierra. Las direcciones de la línea de órdenes se abren en pestañas nuevas tras restaurar; con `--incognito` no se restaura ni se
  toca la sesión. Se carga sola la pestaña delantera de cada ventana y las demás al seleccionarlas; si la vez anterior el
  navegador cayó mientras cargaba, no carga ninguna.
- `sessionStorage` en ventanas nuevas: la que conoce a quien la abrió (`window.open`, `rel=opener`) estrena una copia, y
  con `noopener`, `noreferrer` o un enlace `_blank` sin `rel` empieza vacía, como en Chrome (medido en la 159). La copia se
  hace al cargar, así que también lleva lo que la primera escriba justo después de abrirla (Chrome no). Duplicar pestaña
  la copia y copia su atrás y adelante, con las mismas claves, como hace el código de Chrome.
- Un navegador por perfil: otro arranque le pasa sus direcciones (o pide una ventana nueva) y termina, como en Chrome.
  Si el abierto no contesta en 20 s se pregunta si cerrarlo y abrir de nuevo (solo entonces se termina, y solo si es
  el mismo ejecutable); si no se le puede cerrar (más privilegios, otro ejecutable) se avisa. Las versiones anteriores
  no toman el perfil ni se anuncian: con el perfil de siempre, si hay una ventana de un `rsmium.exe` que no escucha, se
  pide cerrarla antes de abrir (también salta, sin necesidad, con una vieja abierta con otro `--perfil`).
- Con `--prueba=` o las opciones de medida y diagnóstico, sin `--perfil=` o con un argumento que no conoce no arranca
  (sale con 2): nunca cae en el perfil por defecto.
- Accesibilidad con lector de pantalla (UIA) e información emergente.
- Arrastrar pestañas entre ventanas; carpetas y edición de marcadores.
- `blob:` y esquemas externos como `mailto:`.
- Imprimir, guardar página, ver código fuente y herramientas de desarrollo.
- Una página que llegó al enviar un formulario (POST) no se vuelve a pedir. Volver a ella o duplicar su pestaña enseña
  la respuesta guardada en memoria (hasta 2 MiB cada una y 16 MiB entre todas; no con `no-store` ni `Clear-Site-Data`).
  Recargarla, también por la propia página, pregunta antes de reenviar lo mismo (guardado en memoria, hasta 2 MiB cada
  envío y 8 MiB entre todos); tras un «no», las recargas que pida la página se ignoran. Reabierta, restaurada o sin nada
  guardado, dice que el formulario no se ha reenviado. Los topes van aparte en incógnito y nada de esto va a disco.
  Borrar datos de navegación lo suelta todo; «Borrar los datos de este sitio», lo que llegó de él o se le envió.
- Una tarea de script larga (compilar y ejecutar un script grande) no se interrumpe: la entrada espera a que acabe.
- `localStorage` y los permisos se borran enteros, sin intervalo de tiempo. IndexedDB se borra por el último cambio de cada
  origen (entero el origen si cambió dentro del intervalo).
- Las descargas interrumpidas solo se reanudan en la misma sesión: al salir se borran sus temporales.
- Con 8 descargas en curso (el tope), las siguientes esperan turno por orden de llegada y empiezan al quedar plaza;
  como en Chrome, no salen en la lista hasta empezar. La descarga automática gratis del sitio se gasta al empezar, no
  al esperar (mientras espera la tiene apartada: otra del mismo sitio pregunta). Diferencia con Chrome: una GET sin
  cuerpo que espera suelta su respuesta (no ocupa conexión ni hilo de red) y se pide de nuevo al llegarle el turno,
  así que el servidor recibe una petición más. Un POST (o cualquiera con cuerpo) no se repite: su respuesta queda en
  pausa sin leerla, como cuando Chrome topa con el límite de conexiones por servidor; caben 8 así por perfil y la
  siguiente aparece en la lista como fallida, con el motivo. «Reanudar» con las 8 plazas ocupadas aún no hace nada.
- Descargas automáticas, como mucho una por pulsación en toda la pestaña, la pidan la página, sus marcos (también de
  otro sitio) o la ventana que abre: se deciden por el orden en que se pidieron, y las demás preguntan. Ir a otra página
  desde la interfaz empieza de nuevo. Diferencia con Chrome: una página de la ventana abierta que baja algo ella misma,
  sin pulsación propia, cuenta aparte.
- La interfaz está en español y en inglés, como Chrome: español si la interfaz de Windows lo está; si no, inglés (o
  `--lang=en|es`, o el ajuste Idioma, que se aplica al reiniciar). No hay más idiomas. `Accept-Language` y
  `navigator.languages` siguen al idioma elegido. Los avisos de la consola de desarrollo siguen solo en español.
