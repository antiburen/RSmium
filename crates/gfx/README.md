# rsm-gfx

Display list con formato binario validado y rasterizador 2D por software, por tiles, en paralelo y por
zonas danadas.

## Dependencias permitidas
`rsm-text`.

## Interfaz publica
`list` (`DisplayList`, `Builder`), `codec` (codificar y decodificar listas), `render` (`Renderer`,
`RenderOptions`, `scroll`), `geom`, `path`, `paint`, `blend`.

## Invariantes de seguridad
- Una display list que llega de un renderer es hostil: `codec` valida todo al decodificar.
- Las capas y buffers temporales se acotan al area visible.

## Como probarlo
`cargo test -p rsm-gfx` (`tests/pixels.rs` compara pixeles). Lo cubre el humo a traves de
`rsm-engine --test lifecycle`.

## Archivos clave
`src/render.rs`, `src/list.rs`, `src/codec.rs`, `src/path.rs`, `src/paint.rs`, `src/blend.rs`.
