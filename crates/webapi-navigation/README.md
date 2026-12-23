# rsm-webapi-navigation

El historial del documento para scripts (`history`, las navegaciones a fragmentos y los envios en la propia
ventana, los estados serializados) y la Navigation API: `navigation`, `NavigationHistoryEntry`, el evento `navigate` con `intercept()`,
`currententrychange`, `navigatesuccess`, `navigateerror`, `dispose`, `traverseTo`, `back`, `forward`, `navigate`,
`reload`, `updateCurrentEntry`, `transition` y `activation`. La copia de
las entradas vive en la pagina del nucleo y la confirma el navegador. El nucleo llega aqui por los enganches de
`areas.rs` (`navigation_install`, `navigation_register`, `navigation_to`, `navigation_form`, `navigation_reload`),
que la fachada `rsm-webapi` registra.

`intercept()` admite `precommitHandler` (nada cambia hasta que cumple, con `redirect()` y `addHandler()`); un
recorrido aplazado lo hace el motor cuando `navigation.js` se lo dice (`HistoryCommand::Traversed`). Los
recorridos a otro documento anuncian `navigate` sin poder cancelarlo, tambien los de la interfaz
(`TraversalLeaving`). `navigateerror` dice archivo, linea y columna como Chrome (`location.rs`).

`navigation.js` no se evalua al crear la ventana: `navigation` y los 8 nombres globales son accesores que lo cargan
al primer uso. Mientras no se carga nadie escucha `navigate`, y las navegaciones no hacen nada de mas.

Falta, respecto a Chrome: `downloadRequest` (un enlace de descarga no anuncia `navigate`), un marco solo ve su
entrada actual, `window.stop()` no abandona la navegacion interceptada y el desplazamiento de `intercept()` se
aplica cuando el script cede (no dentro de `event.scroll()`).

## Dependencias permitidas
`rsm-dom`, `rsm-js`, `rsm-url`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
`install` y los modulos `document` e `history`, para rsm-webapi.

## Invariantes de seguridad
- Un documento solo recibe las entradas contiguas de su origen, que elige el navegador: ni URL de otro origen ni
  cuantas son. Un origen opaco no recibe ninguna.
- `preventDefault()` de un recorrido pedido desde la interfaz solo vale si el usuario hizo algo en la pagina desde
  el ultimo que ella cancelo (lo decide el navegador): no puede retener al usuario.
- Atras y adelante de la interfaz se saltan las entradas que una pagina anadio (o dejo atras) sin que el
  usuario hubiera hecho nada en su documento, como Chrome; `history.back()` no. Lo decide el navegador
  (`rsmium::history`), que no se fia de lo que diga el renderer sobre los gestos.
- Los estados se guardan serializados, con tope por entrada (`MAX_STATE_BYTES`) y por pestaña, solo en memoria.
- El modulo toma las primitivas al instalar, antes de que corra la pagina; sus promesas se escuchan con
  `Runtime::react`, sus listas no tienen prototipo y no usa iteradores de la pagina. Lo prueba
  `crates/engine/tests/navigation_internal.rs`.
