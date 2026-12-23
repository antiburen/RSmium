# protocol

**Resumen:** Mensajes binarios entre navegador y renderer, con validación completa al decodificar.

## Mensajes entre ventanas y puertos
Un `postMessage` a otra ventana o a un puerto de otro proceso no se descarta: quien lo manda tiene en el navegador como
mucho una ventana de 16 MiB o 1024 mensajes (`MessageCredit` la devuelve según salen hacia su destino) y lo demás
espera en su memoria, en orden con lo que no debe adelantarlo (navegar, cerrar ventanas y puertos). Los de más de
4 MiB van en trozos (`MessagePart`), hasta 128 MiB por mensaje. El renderer que no respeta la ventana se expulsa; los
de ventana y puerto no cuentan en el ritmo de mensajes, y los envios de WebSocket (con los `NetRead`) tienen el
suyo, por encima del de cada conexion. Si el navegador sustituye o quita el documento que manda
mientras le queda algo por salir, eso no llega (Chrome sí lo entrega).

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
