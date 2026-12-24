# protocol

**Resumen:** Mensajes binarios entre navegador y renderer, con validación completa al decodificar.

## Mensajes entre ventanas, puertos y canales
Un `postMessage` a otra ventana o a un puerto de otro proceso, o un envío de `BroadcastChannel`, no se descarta: quien lo
manda tiene en el navegador como
mucho una ventana de 16 MiB o 1024 mensajes (`MessageCredit` la devuelve según salen hacia su destino) y lo demás
espera en su memoria, en orden con lo que no debe adelantarlo (navegar, cerrar ventanas y puertos). Los de más de
4 MiB van en trozos (`MessagePart`), hasta 128 MiB por mensaje. El renderer que no respeta la ventana se expulsa; los
de ventana y puerto no cuentan en el ritmo de mensajes. Los envíos de WebSocket ocupan la misma ventana (una página puede
mandar decenas de miles en una tarea, más de los que el navegador deja sin atender a un renderer), esperan en su orden
y el cierre va detrás de ellos; su ritmo (con los `NetRead`) es aparte, por encima del de cada conexión.

Lo que espera se anuncia: `BodyLater` y el mensaje sin datos hacen que el navegador decida ya a quién va (quién oye un
canal, qué ventana, qué puerto), y los datos llegan después en `MessageBody`. Así llega aunque entretanto se quite el
documento que lo mandó; el proceso que se retira no termina mientras le queden anuncios (1 024 por proceso como mucho).
No se anuncia lo que transfiere puertos, ni lo que pasa de ese tope, ni lo que va detrás de algo sin anunciar: si el
navegador quita el documento antes, eso no llega (Chrome sí lo entrega).

Un mensaje de WebSocket recibido de más de 4 MiB va en `WsPart` delante de su `WsMessage`.

## `document.cookie`
El renderer pregunta (`GetCookies`, parado hasta la respuesta) y guarda lo que le dicen (`CookieReply`, con los segundos
que vale hasta que caduque alguna). No vuelve a preguntar hasta recibir `CookiesChanged`, que el navegador encola con el
almacén aún tomado: llega antes que cualquier cosa posterior a ese cambio. Se manda como mucho uno por pregunta (y cambios
de otro sitio o de cookies `HttpOnly`, que el renderer no puede ver, no lo provocan), así que no da tráfico a quien no lee ni deja a una página mover el de otra más allá de lo
que esta pide. Preguntar tiene además un tope en el renderer (1 000 de golpe y 500 por segundo), por debajo del ritmo que
el navegador admite.

## `localStorage` y `sessionStorage`
El renderer lee y escribe en su copia; cada escritura sale numerada (`Storage`, `SessionStorage`) y el navegador, que las pone en orden,
la contesta siempre con un `StorageChanged` (también si la rechaza: trae el valor que manda). A los demás procesos del
área (perfil o pestaña, partición y origen) se lo cuenta solo si algo cambió, y esas copias, si esperan, las paga quien
escribió: quien no lee no es quien se expulsa (si el que escribe ya pasa su tope, se le expulsa y la copia espera a
cargo de quien la recibe, que la recibe igual). A un proceso que solo tiene documentos congelados no se le debe evento,
así que los cambios seguidos de una clave que le esperan se funden en el último. Lo escrito y sin contestar no lo pisa lo ajeno,
que el navegador aplicó antes. El mensaje lleva el valor anterior salvo con más de 7 MiB entre todo (el proceso usa el
que tenía). Cada proceso manda como mucho 32 MiB de golpe y 8 MiB/s (con otros 32 MiB de deuda cuando lo escrito tiene
que salir antes que una petición) y lo demás espera; el navegador expulsa al que pase de 128 MiB y 16 MiB/s, medidos
según se leen del canal, así que un navegador atascado no expulsa a quien cumple.

## Cuerpos de petición
Hasta 1 MiB van dentro de `Fetch`, `Navigate` o `NavigateFrame`. Los mayores se anuncian (`upload`: número y total) y
salen detrás en `UploadChunk`, en orden y según admite el navegador (`UploadCredit`, con 4 MiB de ventana; 0: que lo
suelte). Un trozo sin pedir, de otra página, fuera de orden o de más expulsa al renderer. La petición no se atiende (ni
se comprueba la política que depende de ella) hasta que el cuerpo está entero. `UploadSent` devuelve lo escrito en la
red de un `Fetch` con `progress`.

## Cuerpos de `fetch()`
Con `paced` en `Fetch`, el renderer avisa con `NetRead` de lo que la página consume del cuerpo (`u32::MAX`: lo espera
entero) y el navegador no lee de la red más de 1 MiB por delante por petición, ni más de 32 MiB por proceso.

## Entrega del navegador al renderer
El hilo de la interfaz nunca se bloquea al enviar: cada renderer tiene un canal con una cola de 64 MiB. Los datos en
bloque de la red solo se encolan mientras lo pendiente no llegue a 8 MiB y esperan en su hilo, por debajo de la parte de
IndexedDB y Cache Storage (16 MiB), para que una descarga no los deje sin sitio. Los controles de hasta 4 KiB (pings,
superficies, entrada, tamano y visibilidad, medios, cierre de pagina, peticiones rechazadas...) entran tambien con la
cola llena, en una reserva de 1 MiB (`send_control`). El renderer que no recoge (un mensaje que no sale en 20 s, o un
control que ya no cabe en la reserva) se expulsa. Los plazos solo corren mientras corre el navegador: el tiempo
dormido, hibernado o parado por un depurador no cuenta, y al volver se espera el plazo entero.

Lo demas (documentos y sus datos, `postMessage`, puertos, `BroadcastChannel`, locks, cookies, permisos, congelar y
descongelar...) va **en orden**: si no cabe por debajo de 16 MiB, espera en una cola del navegador, que se turna con la
de IndexedDB y Cache Storage, y no se pierde. Un control puede adelantar a lo que espera, nunca al reves. Al cambiar el
documento de una pagina o cerrarla se descarta lo que esperaba para ella (salvo congelar y descongelar), y de cada
pagina solo espera el ultimo arbol de marcos. Puede esperar hasta 256 MiB de lo propio de un renderer y otros 256 MiB
de lo que uno manda a otros (lo paga quien manda, aunque ya no exista), 1 GiB entre todos: quien pasa su tope se
expulsa, y si se pasa el de todos, el que mas tenga. Un documento cuyos datos no caben cancela su navegacion sin
expulsar a nadie.

La entrada lleva el documento del ultimo fotograma que el navegador recibio (el que el usuario ve): si el renderer ya
tiene otro, las teclas, el texto, los botones y la rueda se descartan; el movimiento del raton y el foco no. Ese
descarte dura como mucho 4 s desde que cambia el documento, como en Chrome 159 (`kNewContentRenderingDelay`): si el
nuevo sigue sin pintar, lo anterior se quita de la vista y la entrada va ya al nuevo. Lo mismo con una pagina nueva en
cuyo sitio se sigue viendo la anterior. Chrome ademas descarta teclas y clics mientras un documento retiene sus
fotogramas por recursos que bloquean el pintado, y solo conserva lo anterior entre origenes distintos si hubo gesto
del usuario; aqui no.
