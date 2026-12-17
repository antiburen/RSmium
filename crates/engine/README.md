# rsm-engine

Motor de paginas: carga progresiva, estilo, layout, pintura, imagenes, fuentes web, SVG basico,
interaccion, formularios, animaciones CSS, medios y scripts. No conoce procesos, IPC ni red.

## Dependencias permitidas
Los crates del renderer: `rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-image`, `rsm-text`,
`rsm-gfx`, `rsm-layout`, `rsm-js`, `rsm-webapi`, `rsm-media`. Nunca `rsm-sys`, `rsm-net` ni el protocolo.

## Interfaz publica
`Page` (bytes del documento, entrada, `Commit` con la display list de lo visible), `host::Host` (lo
que pide al anfitrion: recursos, reloj, dialogos), `compose`, `autofill`, `limits`, `MediaUpdate`.

## Invariantes de seguridad
- Todo lo que carga una pagina es hostil: presupuestos de memoria para imagenes, fuentes y SVG
  (`src/limits.rs`); los recursos solo llegan por el `Host`.
- Las zonas danadas se calculan para no repintar ni filtrar contenido de otra pagina.

## Como probarlo
`cargo test -p rsm-engine` (pruebas de extremo a extremo con un `Host` falso en `tests/common`).
WPT con lienzos y workers: `cargo x suites --solo wpt-engine`. Humo: `--test lifecycle` y `--test scripts`.

## Archivos clave
`src/page.rs`, `src/view.rs`, `src/paint/`, `src/script.rs`, `src/scripted.rs`, `src/input.rs`,
`src/forms.rs`, `src/images.rs`, `src/fonts.rs`, `src/svg/`, `src/media.rs`, `src/host.rs`.
