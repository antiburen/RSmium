# rsm-editing

Edicion de texto del motor: el editor de un campo con deshacer (`edit`), su disposicion en lineas
(`fieldtext`), el estado de los controles y el envio de formularios (`forms`), y la seleccion, la busqueda
en la pagina y la copia (`selection`). Salio de `rsm-engine` (docs/DIVISION-DE-CRATES.md); el motor lo usa
con sus rutas de siempre (`crate::forms`...) y reexporta sus limites en `rsm_engine::limits`.

## Dependencias permitidas
`rsm-css`, `rsm-dom`, `rsm-url`, `rsm-text`, `rsm-layout`, `rsm-strings` (mensajes de validacion) (en pruebas, `rsm-html`). Prohibido llegar, ni
indirectamente, a JavaScript, a la API web ni a la red (`prohibido rsm-editing` en `pruebas/capas.txt`).

## Interfaz publica
`limits` (`MAX_FIELD`, `MAX_UNDO`, `MAX_FORM_BODY`, `MAX_MATCHES`, `MAX_COPY`, reexportados por
`rsm_engine::limits`). Lo demas es interno del motor.

## Invariantes de seguridad
- Entradas hostiles acotadas: campos de como mucho `MAX_FIELD` (2 MiB), `MAX_UNDO` pasos de deshacer,
  cuerpos de formulario de `MAX_FORM_BODY` (4 MiB), `MAX_MATCHES` coincidencias y `MAX_COPY` (4 MiB)
  copiados.
- El autorrelleno de contrasenas y direcciones (`autofill.rs`) sigue en el motor y usa `forms` con la
  misma interfaz.

## Como probarlo
`cargo test -p rsm-editing`; por `rsm-engine` (formularios, edicion, seleccion) y la suite `wpt-engine`
(`uievents`, `pointerevents`).

## Archivos clave
`src/forms.rs`, `src/edit.rs`, `src/selection.rs`, `src/fieldtext.rs`, `src/limits.rs`, `src/util.rs`.
