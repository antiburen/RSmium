# net

**Resumen:** HTTP/1.1 y HTTP/2 sobre TLS, cookies, caché, HSTS, CORS y políticas de privacidad.

Probado con servidores locales hostiles (cabeceras infinitas, bombas de compresión, HTTP/2 malformado).

Protección de red local (como Private Network Access): una petición no llega a una IP más privada que la del documento
que la pide (pública, privada, loopback), comprobada sobre la IP ya resuelta. El espacio del documento es el de su
servidor; una respuesta de la caché conserva el que tenía (también en disco); `data:` y `about:blank` heredan el de quien
los crea, y sin espacio conocido (escritos por el usuario, `file:`) cuentan como públicos. **Con proxy no hay protección de
red local**: la IP que se ve es la del proxy.

Resource Timing (`timing.rs`): cada respuesta lleva sus tiempos (DNS, conexión, TLS, petición, primer byte, redirecciones)
y el fin lleva los tamaños (`transferSize` = cuerpo codificado + 300, la constante del estándar; 0 si vino de la caché).
`Timing-Allow-Origin` se comprueba en cada salto contra el origen de quien pide: si falla, o la respuesta es opaca o la
bloqueó ORB, todo sale opaco desde aquí (solo inicio y fin, tamaños a 0). Al renderer llegan en décimas de milisegundo.

WebSocket (RFC 6455, `ws:` y `wss:`; `ws.rs` y `wsframe.rs`): un hilo por conexión, sobre HTTP/1.1 (ALPN `http/1.1`, sin
proxy HTTP/2). Apretón de manos con `Sec-WebSocket-Key` aleatoria de CNG y comprobación de `Accept` (SHA-1 de CNG),
subprotocolos (el servidor solo puede elegir uno pedido), tramas de texto y binarias con fragmentación (los mensajes
salientes de más de 256 KiB van en fragmentos, leyendo entre uno y otro para no bloquearse con un eco), ping/pong, cierre
con código y motivo (códigos de cierre y UTF-8 validados), enmascarado de todas las tramas del cliente con máscara nueva
por trama, UTF-8 estricto en los textos y `permessage-deflate` (sin contexto compartido en ningún sentido, acordado en el
apretón de manos; el cliente nunca comprime lo que envía). Mismas políticas que `fetch`: contenido mixto, puertos vetados,
HSTS, protección de red local sobre la IP resuelta, cookies con sus reglas de terceros (también se guardan las de
`Set-Cookie` del 101) y `ws:` solo hacia loopback o hosts que el usuario autorizó. Límites: 16 MiB por mensaje (ya
descomprimido: tope contra bombas) y por trama (la longitud declarada se compara antes de reservar nada), 16 MiB en cola de
salida y de entrada (con la de entrada llena se deja de leer del socket), 512 conexiones, 30 s para una trama a medias,
5 s de espera del cierre y plazos de DNS, conexión y respuesta de `Config`. Probado contra un servidor local propio con
tramas hostiles (enmascaradas, reservadas, longitudes absurdas, UTF-8 inválido, cierre inválido, bomba de descompresión).

No soportado o pendiente:
- HTTP/3 y autenticación HTTP. Las respuestas 206 no se guardan en caché.
- Prioridades: se envía la cabecera `priority` (RFC 9218) como Chrome (documento, hojas y fuentes antes que scripts, y
  estos antes que imágenes), pero el cliente no reordena sus propias peticiones ni las conexiones HTTP/1.1.
- Cuerpos de subida en streaming y progreso de subida.
- Lista de precarga HSTS, ORB/CORB y Client Hints.
- Cookies particionadas (CHIPS): la clave es solo el sitio de nivel superior, sin el bit de antecesor de otro sitio que
  añadió Chrome. Tope de 180 cookies y 10 KiB por sitio en cada partición.
- Proxy del sistema: solo proxy HTTP explícito, y con proxy no se aplica la protección de red local.
- HTTPS primero se aplica también a las direcciones IP que no son de loopback.
- Las entradas HSTS guardadas por versiones anteriores no tienen fecha: solo se borran al borrar desde siempre.
