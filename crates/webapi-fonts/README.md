# rsm-webapi-fonts

Fuentes para scripts: `document.fonts` (`FontFaceSet` como conjunto) y `FontFace`. Salio de `rsm-webapi-core`
para dejarle sitio: el nucleo lo llama por su enganche (`areas.rs`, `fonts_install`) y la fachada `rsm-webapi`
lo registra. `document.fonts.ready` sigue cumpliendose desde el nucleo, con la carga del documento.

## Dependencias permitidas
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Solo enumera las caras `@font-face` del documento y las que crean sus scripts, nunca fuentes del sistema;
  las que solo tienen origenes `local()` se quedan en `unloaded` (huella digital). Con `local()` y `url()`
  juntos, el estado deja ver si la fuente local esta instalada, como en Chrome.
- Las claves de las caras son un contador opaco de la vista, nunca direcciones de memoria, y la cola JS usa
  los intrinsecos que guarda al instalarse (la pagina puede cambiar `Map.prototype.set` y similares).
- Las caras de script pasan por el analizador de CSS como una regla `@font-face` (una sola: el texto que
  cierre la regla y abra otra la invalida) y el motor limita cuantas hay.

## Como probarlo
Por el motor: `cargo test -p rsm-engine --test scripts document_fonts` y
`cargo test -p rsm-engine --test resources script_font_faces`.

## Archivos clave
`src/lib.rs`.
