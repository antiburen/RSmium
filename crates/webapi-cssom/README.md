# rsm-webapi-cssom

CSSOM para los scripts: `element.style` y `getComputedStyle`, el espacio de nombres `CSS`, las hojas (las del
documento, las de `@import` y las construidas), una interfaz por cada regla que se aplica, `MediaList` y Web
Animations (`animation.rs` y `animations.js`: el reloj y los estados en JavaScript; el motor solo pinta). Salio de
`rsm-webapi-core` para dejarle sitio: el nucleo lo llama por su enganche (`areas.rs`) y la fachada `rsm-webapi`
lo registra. Las hojas las guarda el integrador (`Host`) o, las construidas, el nucleo (`shadow.rs`).

## Dependencias permitidas
`rsm-css`, `rsm-dom`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Un objeto de regla no guarda punteros a la hoja: recuerda su camino de indices y, al quitarla, se queda con
  una copia. Las reglas anidadas no pasan de `rsm_css::limits::MAX_RULE_DEPTH` aunque se inserten una a una:
  recorrerlas es recursivo.
- `insertRule` analiza el texto con los mismos limites que una hoja.
- Web Animations pone topes a los fotogramas clave por animacion y al texto de cada uno.
