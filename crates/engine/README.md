# rsm-engine

Motor de paginas: carga progresiva, estilo, layout, pintura, imagenes, fuentes web, SVG basico,
interaccion, formularios, animaciones CSS, medios y scripts. No conoce procesos, IPC ni red.

## Dependencias permitidas
Los crates del renderer: `rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-image`, `rsm-text`,
`rsm-gfx`, `rsm-layout`, `rsm-js`, `rsm-webapi`, `rsm-media`, `rsm-strings` (textos visibles de los controles). Nunca `rsm-sys`, `rsm-net` ni el protocolo.

## Interfaz publica
`Page` (bytes del documento, entrada, `Commit` con la display list de lo visible), `host::Host` (lo
que pide al anfitrion: recursos, reloj, dialogos), `compose`, `autofill`, `limits`, `MediaUpdate`.

## Invariantes de seguridad
- Todo lo que carga una pagina es hostil: presupuestos de memoria para imagenes, fuentes y SVG
  (`src/limits.rs`); los recursos solo llegan por el `Host`.
- Las zonas danadas se calculan para no repintar ni filtrar contenido de otra pagina.

## Como probarlo
`cargo test -p rsm-engine` (pruebas de extremo a extremo con un `Host` falso en `tests/common`).
WPT a traves del motor (carpetas con minimos en `pruebas/minimos.txt`): `cargo x suites --solo wpt-engine`; a mano,
`RSM_WPT_DIR`, `RSM_WPT_DIRS` (carpetas separadas por comas), `RSM_WPT_HILOS` y `RSM_WPT_VERBOSE` con `--test wpt`.
Solo cuentan para los minimos las subpruebas de los archivos que terminan: uno que se cuelga se da por perdido tras
300 vueltas y 10 s reales sin subpruebas nuevas, y lo que llegue a sumar antes depende de la maquina. El servidor de
WPT (archivos, `.headers`, `.sub.`, manejadores `.py` reescritos, WebSocket) va en `tests/wptserve`, sin red.
Humo: `--test lifecycle` y `--test scripts`.

## Archivos clave
`src/page.rs`, `src/view.rs`, `src/paint/`, `src/script.rs`, `src/scripted.rs`, `src/input.rs`,
`src/forms.rs`, `src/images.rs`, `src/fonts.rs`, `src/svg/`, `src/media.rs`, `src/host.rs`.
