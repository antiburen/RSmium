# rsm-webapi-navigation

El historial del documento para scripts (`history`, las navegaciones a fragmentos y los envios en la propia
ventana, los estados serializados) y la Navigation API: `navigation`, `NavigationHistoryEntry`, el evento `navigate` con `intercept()`,
`currententrychange`, `navigatesuccess`, `navigateerror`, `dispose`, `traverseTo`, `back`, `forward`, `navigate`,
`reload`, `updateCurrentEntry`, `transition` y `activation`. La copia de
las entradas vive en la pagina del nucleo y la confirma el navegador. El nucleo llega aqui por los enganches de
`areas.rs` (`navigation_install`, `navigation_register`, `navigation_to`, `navigation_form`, `navigation_reload`),
que la fachada `rsm-webapi` registra.

`navigation.js` no se evalua al crear la ventana: `navigation` y los 7 nombres globales son accesores que lo cargan
al primer uso. Mientras no se carga nadie escucha `navigate`, y las navegaciones no hacen nada de mas.

Falta, respecto a Chrome: `precommitHandler`, `downloadRequest` (un enlace de descarga no anuncia `navigate`), los
recorridos a otro documento pedidos desde la interfaz no anuncian `navigate`, un marco solo ve su entrada actual,
`navigateerror` no dice archivo, linea ni columna, y el desplazamiento de `intercept()` se aplica cuando el script
cede (no dentro de `event.scroll()`).

## Dependencias permitidas
`rsm-dom`, `rsm-js`, `rsm-url`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
`install` y los modulos `document` e `history`, para rsm-webapi.

## Invariantes de seguridad
- Un documento solo recibe las entradas contiguas de su origen, que elige el navegador: ni URL de otro origen ni
  cuantas son. Un origen opaco no recibe ninguna.
- `preventDefault()` de un recorrido pedido desde la interfaz solo vale si el usuario hizo algo en la pagina desde
  el ultimo que ella cancelo (lo decide el navegador): no puede retener al usuario.
- Los estados se guardan serializados, con tope por entrada (`MAX_STATE_BYTES`) y por pestaña, solo en memoria.
- El modulo toma las primitivas al instalar, antes de que corra la pagina; sus promesas se escuchan con
  `Runtime::react`, sus listas no tienen prototipo y no usa iteradores de la pagina. Lo prueba
  `crates/engine/tests/navigation_internal.rs`.
