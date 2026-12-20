# rsmium

**Resumen:** Interfaz, perfil, descargas, incógnito, un renderer en sandbox por sitio y un proceso de GPU aislado que presenta las ventanas.

Medido en release: arranque en 64 ms; 14 MB de memoria privada en reposo y 50 MB con 10 pestañas
(medido antes de conectar el motor de páginas).

JavaScript se puede desactivar en Configuración (general) y por sitio desde la información del sitio; las páginas
internas no pasan por el renderer y nunca ejecutan scripts. Lo que los scripts necesitan del navegador:
- Cookies y `localStorage`: copia en el renderer, enviada con cada documento; las escrituras se aplican a la copia y las
  valida el navegador. Las cookies se vuelven a pedir tras cada escritura y cada petición de red.
- Diálogos: `alert` se muestra sin bloquear; `confirm` devuelve `false` y `prompt` `null` al momento. `beforeunload` no retiene.
- Zona horaria: tabla de cambios de hora de 40 años antes y después del actual; fuera de ahí, el desplazamiento del extremo.
- Enlaces visitados: cada sitio solo ve los que él mismo llevó a seguir (por sitio de nivel superior y origen, en memoria).
- Aleatoriedad y resúmenes: CNG dentro del renderer, comprobado en el sandbox real.
- Un script colgado se corta a los 20 s, y la consola dice dónde estaba; a los 8 s el navegador ya ofrece esperar o salir.
  Heap de 384 MB por página. Los errores sin capturar llegan a la consola con su traza, como en Chrome.

Cookies de terceros (bloqueadas por defecto), como en Chrome:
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
  dejó.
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
- Entrada: el renderer atiende la entrada del usuario antes que la red y los avisos de sus hilos (como las tareas de
  entrada de Chrome). Un clic en Wikipedia tras cargar se atendía en 0,6-1,1 s; ahora en 16-60 ms.

No soportado o pendiente:
- `document.referrer` sale de la navegación con su política (vacío al volver atrás o recargar); `history.length` es el
  de la pestaña, con un máximo de 50. `sessionStorage` se pierde si la pestaña cambia de sitio.
- Al navegar a otro sitio (otro proceso) sin pasar por la cache de ida y vuelta, el documento que se deja no recibe
  `pagehide` ni `unload`: su renderer suelta la página sin avisarle, y lo que guardaría al irse se pierde. En el mismo
  proceso sí los recibe: sus últimas escrituras de cookies y almacenamiento se aplican con su origen, y lo que pida
  entonces con `keepalive` (`sendBeacon`, `fetch`) sale en su nombre y sin respuesta, hasta 16 peticiones y 64 KiB de
  cuerpos por documento. En vuelo, como mucho 4 (64 KiB) por renderer y 8 (256 KiB) por perfil, con 30 s de plazo: lo que
  no cabe se descarta, y se cortan al terminar su renderer o cerrarse el perfil. Las que tenía en curso al irse se
  cancelan.
- Otra pestaña no ve los cambios de `localStorage` hasta recargar (no hay evento `storage`).
- Los enlaces visitados no se guardan entre sesiones.
- Accesibilidad con lector de pantalla (UIA) e información emergente.
- Arrastrar pestañas entre ventanas; carpetas y edición de marcadores.
- `blob:` y esquemas externos como `mailto:`.
- Imprimir, guardar página, ver código fuente y herramientas de desarrollo.
- Volver a una página enviada por POST la pide por GET.
- Una tarea de script larga (compilar y ejecutar un script grande) no se interrumpe: la entrada espera a que acabe.
- `localStorage` y los permisos se borran enteros, sin intervalo de tiempo. IndexedDB se borra por el último cambio de cada
  origen (entero el origen si cambió dentro del intervalo).
- Las descargas interrumpidas solo se reanudan en la misma sesión: al salir se borran sus temporales.
- La interfaz está en español y en inglés, como Chrome: español si la interfaz de Windows lo está; si no, inglés (o
  `--lang=en|es`, o el ajuste Idioma, que se aplica al reiniciar). No hay más idiomas. `Accept-Language` y
  `navigator.languages` siguen al idioma elegido. Los avisos de la consola de desarrollo siguen solo en español.
