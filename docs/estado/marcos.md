# Marcos (`<iframe>` y `<frame>`)

Funcionan `src`, `srcdoc`, `data:`, `name` y `target`, marcos creados y quitados por script, `loading=lazy`, evento `load`,
navegación dentro del marco, `postMessage` con clonado estructurado y puertos y buffers transferibles (hasta 128 MiB por mensaje; uno mayor lanza `DataCloneError`), vídeo y audio
(los autoriza un gesto en el propio marco, suenan como la pestaña y se paran si la página oculta el marco), `sandbox`, `referrerpolicy`, `X-Frame-Options`,
`frame-ancestors` y `frame-src`. Un marco de otro sitio va en otro proceso, distinto también del de las pestañas de ese sitio; los
del mismo sitio de una página comparten uno. Si el proceso de un marco cae o se cuelga, el marco queda vacío y la pestaña sigue.

**Un documento sin su origen** (`sandbox` sin `allow-same-origin`, del atributo o de la CSP de su respuesta; también un
`srcdoc`, `data:` o `blob:` así) va en un proceso aparte del de los documentos de su sitio que sí lo tienen: uno
comprometido no puede pedir nada en nombre de ellos. Los aislados de un mismo sitio comparten proceso entre sí, también entre
pestañas. Lo mismo un documento de arriba al que su CSP deja sin origen y las ventanas que abre un marco aislado. Cuesta
un proceso más por cada sitio que mezcle en una página documentos de las dos clases (de 3 a 4 MB de memoria privada, medido).
Un `data:` sin `sandbox` sigue en el proceso de quien lo escribió, aunque su origen sea opaco.

**Prioridad de los marcos que no se ven** (con la pestaña a la vista; en una pestaña oculta, segundo plano como todos). Su
proceso no pasa a segundo plano mientras el marco carga lo pedido, sea de quien sea, hasta 30 s desde que se pide; cada
navegación vuelve a contar. Después sí, salvo el de un documento sin su origen del sitio de la pestaña, que con su origen iría
en el proceso de ella. Con prioridad ociosa y el equipo ocupado tardaban más de 10 s en cargar. Chromium sube a la vez todos
los marcos de la pestaña activa mientras ella carga, no marco a marco.

Límites: 256 marcos por documento y por pestaña, 12 niveles y 24 procesos de marcos por pestaña. Pasado ese tope, un marco que
necesite un proceso nuevo se queda en blanco; uno sin su origen entra en otro proceso aislado de la pestaña (el de su sitio o,
si no hay, el que menos documentos lleve) y, si no hay ninguno, se abre uno más, el 25. **Pasado el tope pueden convivir en un
proceso documentos aislados de sitios distintos**, nunca con uno que tenga su origen.

El documento inicial de un marco en blanco (sin `src` o con `about:blank`, sin `srcdoc`) existe en cuanto el elemento entra en el
documento y es del mismo origen: `contentWindow` y `contentDocument` dan su ventana y su documento de verdad, con sus propios
globales (`contentWindow.Array`, `eval`...), y desde dentro `parent`, `top` y `frameElement` dan los de quien lo contiene. Es otro
realm del mismo runtime: se crea la primera vez que se pide (unos 0,9 MB de heap de JavaScript). Al quitar el marco o cargar en
él otra cosa deja de estar en el marco, pero lo que se tomó de él sigue funcionando (hay scripts, como el desafío de Cloudflare,
que sacan así funciones limpias), y se suelta entero cuando nada lo alcanza. Hasta 32 por documento.
Ofrece lo mismo que la ventana que lo contiene (lienzos 2D y WebGL, y lo que pide un contexto seguro solo si la página lo es).
`navigator.serviceWorker` está, pero desde él `register` falla con `InvalidStateError`, `getRegistration` y `getRegistrations`
no encuentran ninguno y `ready` no se cumple. No está comprobado que lo que se dibuje en un lienzo suyo se vea en pantalla.
Sus métodos y accesores actúan sobre la ventana dueña de su `this`, como en Chrome: YouTube enlaza el `pushState` de un marco en
blanco al `history` de la página para navegar.

Ese documento tiene estilo y geometría propios y **se ve** en el hueco de su elemento (recortado a la caja de contenido, con sus
esquinas, transformaciones, opacidad y filtros; transparente salvo fondo propio o un `color-scheme` distinto, como en Chrome;
también uno dentro de otro). Tampoco se ven sus imágenes ni el
contenido de sus `<link>` y no carga fuentes web. Al cambiar el `src` del marco desaparece en el acto
(Chrome deja lo anterior hasta que llega el documento nuevo). Los marcos vacíos u ocultos no tienen vista.

**Recibe el ratón y la rueda**: mover, pulsar, soltar, `click` y menú contextual van a su documento con sus coordenadas, con
`:hover`, `:active`, cursor y `mouseover/out/enter/leave` en cada documento al cruzar el borde; la página ve el puntero sobre
el `<iframe>` y nada más. Lo que se arrastra desde dentro sigue siendo suyo fuera del hueco hasta soltar. El gesto del usuario
es de toda la familia (la página y sus documentos en blanco) y consumirlo lo consume en todos: una pulsación, una ventana. La
rueda desplaza la caja o el documento de dentro (con sus barras, que también se arrastran, y su `scroll`) y, cuando no dan más
(o con `overflow: hidden` o `scrolling="no"`), lo que lo contiene, sin otro `wheel`. `scrollTo`, `scrollBy`, `scrollTop` y
`scrollIntoView` funcionan; este último alinea dentro y en la página solo trae a la vista el marco.

**Navega** con sus enlaces, formularios, `location` y `window.open` hacia sí o quien lo contiene. Sale por la página (su origen
y su referente), resuelto desde el marco: `_self` es el marco, `_parent` la página y `_top` la pestaña; rigen `rel`,
`referrerpolicy` y el `form-action` de su CSP, y un enlace que quita su marco al pulsarlo no navega nada. Con `sandbox` en el
elemento: `_parent` y `_top` piden `allow-top-navigation` (o `-by-user-activation`; `_parent` solo si la página es la pestaña),
las ventanas nuevas `allow-popups` y `allow-popups-to-escape-sandbox`, los formularios `allow-forms`, y un nombre no navega
marcos ni ventanas que ya existan. Como en Chrome, al documento en blanco lo rige el `sandbox` que había al insertar el marco
(o al pedir ese documento con `src` o `srcdoc`): cambiar el atributo no lo cambia hasta que llegue otro, y uno `javascript:`
corre en el que hay.

**El `sandbox` de un marco con URL**, como en la especificación y en Chrome, es el que había al pedir cada documento (al
insertarlo o al ponerle `src` o `srcdoc`; con `loading=lazy`, cuando por fin carga), aunque la página lo cambie en la misma
tarea. El navegador lo une al de quien lo incrusta y lo fija para esa carga al recibirla: ni el renderer del marco ni un cambio
posterior la tocan. Ponerlo, cambiarlo o quitarlo en un marco vivo no altera el documento que tiene ni su proceso: vale para la
siguiente carga, la pida la página, el propio marco (`location`, un enlace, un formulario, recargar) u otra ventana, y esa
carga va ya al proceso que le toque. Dos diferencias: `location = url` seguido de cambiar el atributo en la misma tarea usa ya
el nuevo (según la especificación, el anterior), y el origen `'src'` de `allow` no se recalcula al cambiar `sandbox` hasta que la
página vuelva a pedir el marco (mientras, delega menos, nunca más).

**Todavía no**: el foco, el teclado, los controles de formulario, la selección y la edición; `_self` en un marco en blanco
dentro de otro; y el ajuste de `scroll-snap` tras un gesto de panel táctil. En estos documentos no actúa el autorrelleno ni
se guarda el texto de sus formularios.

`window.open` desde él sale por la página (su origen, su CSP, su `referrerPolicy` y su gesto). Con `sandbox` en el elemento
necesita `allow-popups` y `allow-popups-to-escape-sandbox`, como un marco cargado, y además las ventanas emergentes de quien
lo contiene. Diferencias con Chrome: el `opener` de la ventana es la página, no el marco; la ventana no llega a él con
`postMessage`, ni él a ella (`close()` y `focus()` sí).

En ese documento en blanco funcionan `document.open()`, `write()` y `close()`: se vacía (con sus oyentes), lo escrito se analiza
y sus scripts corren en el acto en la ventana del marco (los externos los pide la página), y al cerrar llegan en el acto `load`
en el marco y en su elemento (ver `document.open` en `webapi.md`). Un marco con `src="javascript:..."` ejecuta ahí el código, en una tarea, con la CSP de quien lo crea (hace
falta `'unsafe-inline'`); si devuelve una cadena, es su contenido. Con `sandbox` necesita `allow-scripts` y `allow-same-origin`;
sin `allow-scripts` en él no corre nada de lo que se le escriba o inserte (la consola lo cuenta como una CSP).
Un marco con una URL `blob:` de HTML carga como uno `srcdoc`: el navegador solo lo acepta si la URL es del origen de la página, y
`frame-src 'self'` no la cubre.

Los documentos de una pestaña con el mismo origen exacto y el mismo aislamiento comparten el entorno de JavaScript y se
alcanzan en la misma tarea, en los dos sentidos: `iframe.contentDocument` y `contentWindow`, `parent`, `top`, `frames[i]`, por
nombre y `frameElement`, con sus globales y su DOM (cada uno en su realm: `d.body instanceof HTMLElement` es falso desde
fuera). Lo decide el proceso navegador, y el renderer además no junta documentos cuyo origen no coincida. Un `srcdoc`, o un
marco con un `src` del mismo origen que aún no cargó, muestra mientras un `about:blank`. Un documento que se va (su marco se
navega o se quita) deja lo que se tomó de él, pero inerte: ya no sale nada suyo (red, almacenamiento, mensajes,
temporizadores). Lo que se hace a través de la ventana de otro sigue siendo de quien lo hace: lo que manda sale en su nombre y
navegarla con `location` pasa por su `sandbox`, su gesto y su base. Compartir entorno ahorra memoria: en compilación de
pruebas, una página con 20 marcos sencillos del mismo origen ocupa unos 62 MB de renderer en vez de 117.

`frames[i]`, `frames[nombre]` y `window[nombre]` dan las ventanas de los marcos del documento (el nombre de un marco va antes que
el `id` de un elemento). Una ventana ajena (de otro origen) y su `location` son los objetos de origen cruzado de la norma: sin prototipo, con los marcos por posición o nombre,
`postMessage`, `location`, `parent`, `top`, `frames`, `closed`, `focus`, `blur`, `close`, `length`, `opener`, `window`, `self`
y `then`; en `location`, solo escribir `href` y llamar a `replace`; leer, escribir, definir o borrar cualquier otra cosa lanza
`SecurityError`, y clonarlos, `DataCloneError`. El navegador dice a cada documento cómo se llaman y cuántos son los marcos de
la ventana superior, de la que lo contiene y de sus propios marcos (`FrameTree`), así que `length`, los accesos por nombre
(el patrón de buscar un marco `__tcfapiLocator` subiendo por `parent`) y por posición responden como en la norma, y un hermano
es la misma referencia por posición, por nombre y como `e.source`. El nombre es el del atributo del elemento. De las ventanas
de hermanos y nietos ajenos no se sabe: su `length` es 0 y lo que se les pida por nombre se resuelve al usarlo.

`document.referrer` de un marco es el `Referer` que salió hacia él, con la política del elemento o del documento que lo
contiene y recortado en cada redirección; en un `srcdoc`, el origen de quien lo contiene (según la política), y en el
documento inicial en blanco, su URL. `document.domain` se puede asignar (a su dominio o a un sufijo registrable; si no,
`SecurityError`) y no relaja nada: cada origen va en su agente. `Origin` (`Origin.from`, `opaque`, `isSameOrigin`,
`isSameSite`) está en ventanas y workers.

`scrolling="no"` quita las barras al documento del marco y el desplazamiento con la
rueda (no el de los scripts), igual que `overflow: hidden` en la raíz, que ahora también impide el de la rueda.

`<frameset>` reparte la ventana entre sus `<frame>` con una rejilla de CSS: `rows` y `cols` en píxeles, porcentajes (de lo
que dejan los bordes) y `*` relativos (sin ningún `*`, lo que sobra va a los porcentajes o, si no hay, a los píxeles, como
en Chrome), anidados, con `border`, `frameborder` y `bordercolor` (los anidados heredan el borde), y los marcos de más
quedan sin tamaño. Sus bordes se arrastran con el ratón, salvo junto a un marco con `noresize`; el tamaño nuevo no cambia
los atributos. `marginwidth` y `marginheight` de un `<frame>` o un `<iframe>` dan los márgenes del `body` del documento
que carga, sea del sitio que sea (por debajo de los estilos del documento); es lo único del elemento que le llega. Un `<frame>` es un marco como un
`<iframe>`: la misma petición al navegador y las mismas comprobaciones (`frame-src`, `X-Frame-Options`, `frame-ancestors`,
origen y proceso por sitio), cuenta en `frames` y `length`, tiene nombre para `target`, `load`, `contentWindow` y
`HTMLFrameElement`; no tiene `sandbox`, `srcdoc` ni carga diferida (escritos en él no hacen nada). `<noframes>` no se ve.

Medido en release con 5 cargas alternas: una página sin marcos carga en 26-39 ms (25-36 ms antes; una carga de las cinco tardó
82 ms) y su renderer ocupa lo mismo (10,4-10,6 MB; antes 10,4-10,7 MB). Un marco de otro sitio sencillo añade de 2 a 7 MB de
memoria privada.

## Foco

El teclado va al documento que tiene el foco, y cuál es lo decide el proceso navegador. Al pulsar en un marco, el documento
que lo tenía recibe `blur` en su elemento y en su ventana (su `activeElement` pasa al `body`), y el nuevo `focus` en su ventana
y en el elemento pulsado. En cada documento de por medio `activeElement` es el `<iframe>` y `hasFocus()` es `true`, sin
eventos, como en Chrome; en los demás, `false`. También lo mueven `focus()` del `<iframe>`, de un elemento de dentro, de
`window`, de `contentWindow` y de `parent`; como pasa por el navegador, llega un instante después de la llamada. Un marco que
navega con el foco lo conserva, y al quitarlo pasa a quien lo contenía (en Chrome no queda en nadie).

**Diferencia con Chrome, a propósito.** En cuanto el usuario pulsa o escribe en la pestaña, y hasta que navegue el documento
donde lo hizo, un script solo puede quitarle el foco a un documento si es de ese mismo documento, de uno que lo contiene, de
uno de su origen, de uno del origen de la pestaña o del marco donde el usuario acaba de pulsar. Los demás (un anuncio de otro
sitio) no pueden llevárselo, ni a sí mismos ni a otro, y no se enteran de la negativa: no hay error ni aviso, así que no
sirve para saber dónde se está escribiendo. En Chrome cualquier marco puede.

Al cambiar de ventana del sistema, el documento que tiene el foco recibe `blur` en su elemento activo y en su ventana, y al
volver `focus` en su ventana y en el elemento, como en Chrome; `activeElement` no cambia. Falta lo mismo al cambiar de pestaña
y al escribir en la barra de direcciones: la página no se entera.

`autofocus` en un marco solo vale si su documento y los de quienes lo contienen son del origen de la pestaña, como en Chrome.
En un marco del mismo origen enfoca el campo, pero no lleva el teclado al marco (Chrome sí, si la página no tenía ya nada
enfocado).

## Ventanas (`window.open` y `opener`)

`window.open` devuelve la ventana abierta y esta ve `opener`, también entre sitios y procesos: `postMessage` en los dos sentidos
(con puertos, `e.source` y el origen exigido), `closed`, `close()`, `focus()`, `location` (navegar; y leerla, con todas sus
partes, mientras la ventana abierta muestra un documento del mismo origen exacto que quien la abrió, para el inicio de sesión
por sondeo), los nombres que
reutilizan la ventana (`window.open`, `<a target>`, `<form target>`), `noopener`, `noreferrer`, `rel`, y la cadena de opciones de
una ventana emergente (tamaño y sitio). `target=_blank` no da `opener` salvo con `rel=opener`. Lo decide todo el proceso
navegador: solo se alcanzan las ventanas del mismo grupo, `Cross-Origin-Opener-Policy` lo corta en los dos sentidos, abrir
exige una pulsación (una, una ventana) y un documento solo cierra la ventana que abrió un script. Como mucho 20 ventanas vivas
abiertas por cada una. La emergente enseña siempre la barra de direcciones, queda entera dentro de la pantalla y, con una
pregunta del navegador a la vista, se abre en una pestaña (detrás, si la pregunta es de la suya) y ningún `focus()` trae
otra delante.

Cuando otra ventana navega o cierra una pestaña con `beforeunload` y activación (por su nombre, por `location`, `close()`,
o la emergente sobre su `opener`), se pregunta antes, como al salir de ella a mano; si el usuario se queda, lo que pidan las
otras ventanas se descarta sin volver a preguntar hasta que vuelva a usar la página.

Pendiente:
- `popup.closed` ya es `true` tras `close()` aunque el usuario decida quedarse (Chrome ejecuta `beforeunload` en el acto).
- El `about:blank` de la ventana nueva se ve como de otro origen (no se puede escribir en él ni leer su `location` hasta
  su primer documento, que en Chrome da `about:blank`) y `popup.frames` no se conoce; `top.opener` desde un marco de la emergente es `null`.
- Un marco con `sandbox` necesita `allow-popups` y `allow-popups-to-escape-sandbox`: el aislamiento no se hereda a una pestaña, y
  sin poder heredarlo no se abre (`null` y aviso en la consola).
- De la `location` de una ventana del mismo origen no se pueden asignar las partes (`hash = ...`; sí `href`, `assign` y
  `replace`) ni está `ancestorOrigins`, y `popup.document` sigue dando `SecurityError`. La emergente no lee la de su
  `opener`.
- Una ventana del grupo cuya `Permissions-Policy` le quita `crossOriginIsolated` no deja leer su dirección (Chrome sí).
- La ventana emergente enseña también la tira de pestañas. Un `window.name` cambiado por el script de la ventana abierta no
  cuenta para reutilizarla.

No soportado o pendiente:
- Entre documentos del mismo origen, lo que Chrome deja y aquí no: un marco con `sandbox="allow-same-origin"` sin
  `allow-scripts` (se ve como de otro origen), un `srcdoc` dentro de un documento `data:`, y dos documentos con distinto
  aislamiento (`allow="cross-origin-isolated 'none'"`). Las ventanas de `window.open` no comparten entorno. Cuando lo
  compartan las del mismo origen, un marco de otro sitio que abra una ventana de su propio origen seguirá sin compartirlo (van
  en procesos distintos; Chrome sí).
- No hay `WindowProxy`: la ventana que se tomó de un marco antes de que cargara, o de antes de navegarlo, no pasa a ser la
  del documento nuevo. Un marco que aún carga un `src` de otro origen no muestra el `about:blank`.
- El `localStorage` de un origen es común a sus documentos, y el `sessionStorage`, a los de una pestaña; lo que escribe
  uno de otro proceso llega por el navegador, con su evento `storage`. `document.cookie` sí dice lo que haya en el
  navegador, sea quien sea quien lo cambió.
- Llamando a lo de otro documento del mismo origen: los errores de una tarea se notifican en la ventana que la corre.
  `open` (también con `_self`, `_parent`, `_top` o un nombre) y `location.reload()` de su ventana usan el `sandbox` de ese
  documento, no el de quien llama, como en Chrome 159; `location`, `form.submit()` de sus formularios y sus diálogos, también
  como en Chrome. `window.close()` sí mira el `sandbox` de quien llama (`closed` no cambia hasta que se cierra), pero
  `parent.emergente.close()` desde un marco aislado no. `javascript:` no actúa en un documento del mismo
  origen que ya cargó. Navegar un marco `loading=lazy` que aún no empezó a cargar no hace nada.
- Un `Event` creado con el constructor de una ventana no se puede despachar en un nodo de un documento en blanco ni al revés
  (`dispatchEvent` lanza `TypeError`; en Chrome funciona).
- El documento inicial en blanco no crea workers y `requestAnimationFrame` no avanza en él. De la red
  descarga sus scripts, sus imágenes y sus hojas, con la CSP heredada (de una imagen, `src` o el primero de `srcset`, sin
  `sizes` ni `<picture>`; las hojas dan `load` pero no se aplican; sin fuentes ni medios). Salen como las de
  la página (los mismos esquemas), por turnos: como mucho 64 en vuelo, sin dejar detrás las de la página ni retrasar su
  `load`. Los marcos que haya dentro de él no cargan nada: su `load` llega igual, los vacíos tienen su documento inicial, y los que llevan `src` o `srcdoc` se quedan con `contentDocument` nulo, como los que fallan. Un nodo de una ventana pasa al documento de
  otra al insertarlo (`appendChild`, `append`, `adoptNode`...), conservando su objeto y los de su `style`, `classList`,
  `dataset`, `attributes`, `children` y `childNodes`, y sus oyentes de eventos (un `signal` de esos ya no los quita),
  salvo si él o sus descendientes tienen raíz de sombra o estado propio fuera del árbol (elementos personalizados,
  controles de formulario, scripts de cualquier espacio de nombres salvo MathML, plantillas y su contenido, lienzos,
  marcos que están en un documento, y vídeo o audio que ya hayan cargado o cambiado algo), o si en su ventana quedan
  otros objetos vivos que los citen (rangos, iteradores,
  observadores, otras colecciones, un estilo computado, un `Attr`...): entonces lanza `NotSupportedError`. Las comprobaciones de la inserción se hacen antes de sacarlo de su
  documento. Las ventanas cerradas no reciben ni entregan nodos, y los métodos de una ventana ya no atienden objetos de
  una cerrada (ni al revés). `importNode` de un nodo de otra
  ventana tampoco está. Sacar un marco del documento, aunque se vuelva a insertar enseguida, le da una ventana nueva.
  Un `ResizeObserver` de una ventana acepta elementos del documento en blanco de un marco pero no los vigila (sin layout no
  cambian de tamaño); si el elemento vuelve después a un documento con layout, no avisa. `IntersectionObserver` no los acepta.
  Los métodos y atributos de la plataforma sí aceptan como `this` objetos de su interfaz de la otra ventana (los atiende la
  ventana dueña del objeto), como en el estándar; sus argumentos tienen que ser de esa misma ventana.
- Un marco con documento propio que se vuelve a abrir con `document.open()` no vuelve a dar `load` en su elemento. Si está
  aislado sin `allow-scripts`, desde fuera no se alcanza (en Chrome sí). Una URL `javascript:` en un marco que ya muestra otra página no se ejecuta
  dentro de ella. Los marcos `blob:` que no son `text/html` quedan vacíos.
- Un marco sin nombre, o con el nombre repetido, visto como `e.source` de su mensaje es otro objeto que el mismo visto por
  posición. `parent.parent` desde tres niveles o más da la ventana superior. Los marcos `loading=lazy` sin cargar no cuentan en
  las ventanas ajenas, ni cambian cómo se encuentra un marco los `window.name` que ponga su documento. `Origin.from` de una
  ventana ajena del mismo origen lanza `TypeError`. `document.domain` no lanza en un marco con `sandbox` que conserva su origen.
  Las peticiones de un documento `about:srcdoc` salen sin `Referer`, y la navegación de la pestaña no aplica la política de
  referrer del documento.
- `OffscreenCanvas` transferido a otra ventana.
- Las cookies `SameSite` solo miran el sitio de arriba y el del marco, no los antepasados intermedios: en A→B→A, el
  marco A de dentro recibe las `Strict` y `Lax` de A (Chrome no).
- Los límites de workers y lienzos son comunes a la página y a sus marcos del mismo proceso; los marcos de otro sitio tienen los suyos.
- Historial: navegar un marco no añade entradas, y `history.back()` desde un marco recorre las de la pestaña (si no hay
  otra, no pasa nada). `<object>` y `<embed>` con documentos.
- `<frameset>`: los bordes se pintan lisos y no en relieve; si los píxeles fijos no caben, se salen en vez de encogerse.
- El marco se compone recto y opaco: no se aplican transformaciones, opacidad ni esquinas redondeadas de su elemento. Lo que la
  página pinta encima de un marco se respeta por rectángulos.
- La rueda no pasa a la página al llegar al final de un marco; el tabulador no cruza de un marco a otro; la búsqueda no entra en
  los marcos.
- Política de permisos (`allow`, `allowfullscreen` y la cabecera `Permissions-Policy`, con la de cada documento de arriba):
  solo `fullscreen`, `picture-in-picture`, `cross-origin-isolated`, `clipboard-read` y `clipboard-write`. Se analizan 4 KiB de `allow`, en directivas enteras.
  Sin `-Report-Only`, informes ni `document.featurePolicy`.
- `credentialless`. Los permisos que pide un marco se deniegan, salvo el acceso al almacenamiento y leer el portapapeles con `allow="clipboard-read"` (se pregunta por el origen de arriba).
- Storage Access API: sin `requestStorageAccessFor`, sin `requestStorageAccess({...})` para otros almacenamientos ni la
  cabecera `Sec-Fetch-Storage-Access`; el acceso no pasa a la siguiente carga del marco (se vuelve a pedir, sin
  preguntar). El marco aislado necesita `allow-storage-access-by-user-activation`.
- Descargas iniciadas en un marco. Un marco aislado solo abre pestañas con `allow-popups-to-escape-sandbox`.
- web-platform-tests de marcos, con los procesos de verdad: `cargo x suites --solo wpt-browser` (mínimos en `pruebas/minimos.txt`).
