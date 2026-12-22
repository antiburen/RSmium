# protocol

**Resumen:** Mensajes binarios entre navegador y renderer, con validación completa al decodificar.

## Entrega del navegador al renderer
El hilo de la interfaz nunca se bloquea al enviar: cada renderer tiene un canal con una cola de 64 MiB. Los datos en
bloque de la red solo se encolan mientras lo pendiente no llegue a 8 MiB y esperan en su hilo, por debajo de la parte de
IndexedDB y Cache Storage (16 MiB), para que una descarga no los deje sin sitio. Los controles de hasta 4 KiB (pings,
superficies, entrada, tamano y visibilidad, medios, cierre de pagina, peticiones rechazadas...) entran tambien con la
cola llena, en una reserva de 1 MiB (`send_control`). El renderer que no recoge (un mensaje que no sale en 20 s, o un
control que ya no cabe en la reserva) se expulsa. Los plazos solo corren mientras corre el navegador: el tiempo
dormido, hibernado o parado por un depurador no cuenta, y al volver se espera el plazo entero. Lo demas (documentos,
`postMessage`, cookies, permisos...) todavia se pierde si la cola esta llena.
