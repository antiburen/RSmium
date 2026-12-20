# rsm-renderer

Proceso renderer del navegador, en sandbox: un proceso por sitio con los motores de sus paginas
(`rsm-engine`), el compositor que rasteriza y lleva a la superficie compartida, las fuentes y el motor
provisional de texto. Tambien la identidad que lee del entorno al arrancar (`identity`) y el envoltorio
`Shm` de la memoria compartida (`media`). Salio de `rsmium` (`src/renderer/`, docs/DIVISION-DE-CRATES.md);
`rsmium` lo reexporta como `rsmium::renderer` y lo arranca desde `main_entry`.

## Dependencias permitidas
`rsm-sys`, `rsm-url`, `rsm-image`, `rsm-text`, `rsm-gfx`, `rsm-protocol`, `rsm-engine`, `rsm-media`,
`rsm-webapi`, `rsm-webgl`, `rsm-pdf`, `rsm-strings`. Prohibido llegar, ni indirectamente, a la red, el
broker, el perfil o los procesos de medios y de GPU (`prohibido rsm-renderer` en `pruebas/capas.txt`).

## Interfaz publica
`renderer` (`child_main`, `engine::PageEngine`, `webgl::ENV_NO_WEBGL2`...), `identity` (`ClientHints`,
`ENV_*`, `apply_in_renderer`) y `media::Shm`, todo para `rsmium`.

## Invariantes de seguridad
- Verifica su aislamiento antes de nada (`child_main`); solo habla con el navegador por IPC.
- La identidad solo se lee del entorno que pone el navegador; nada de la pagina la cambia.
- `media::Shm` es una copia del de `rsm-mediaproc` (para no depender de ese crate); la prueba
  `shm_del_renderer_igual_que_el_de_medios` de `rsmium` comprueba que se comportan igual.
- Los ganchos de prueba (`pruebas`) solo existen con esa feature, que solo activan las pruebas de
  `rsmium`; el binario normal no los lleva.

## Como probarlo
`cargo test -p rsm-renderer` (unitarias de `compositor`, `page`, `provisional`, `pdf_view`...). El proceso entero, por
`rsmium`: `cargo test -p rsmium` (`processes`, `frames`, `webgl`, `identity`...).

## Archivos clave
`src/renderer/mod.rs`, `src/renderer/page.rs`, `src/renderer/compositor.rs`, `src/renderer/engine.rs`,
`src/renderer/webgl.rs`, `src/renderer/pdf_view.rs` (visor de PDF: sustituye al motor de paginas cuando
la respuesta es un PDF; pinta con `rsm-pdf`, sin JavaScript), `src/identity.rs`, `src/media.rs`.
