# herramientas

**Resumen:** `cargo x` (crate `rsm-xtask`): comprobaciones, niveles de prueba, minimos de suites externas y vigilancia de pruebas.

- `cargo x comprobar` recorre unos 700 archivos en 0,3 s; con formato y clippy en caliente, unos 5 s.
- `cargo x probar humo` tarda unos 27 s en caliente (compilacion y `pruebas/humo.txt`).
- Minimos medidos con las versiones de `pruebas/suites.txt`: test262 40 193 aplicables e `intl402` 1 007
  (4 min 18 s en desarrollo); WPT `IndexedDB` 1 328 (30 s); WPT `dom` 5 599, `domparsing` 243 y `html/dom` 59 447
  (4 min 24 s). WPT a traves del motor (`wpt-engine`), 22 carpetas (`media-source`, `fetch`, `streams`, `xhr`, `url`,
  `encoding`, `css/cssom`, `css/cssom-view`, `shadow-dom`, `web-animations`, `websockets`, `workers`...): 53 411
  subpruebas superadas en los archivos que terminan (7 223 paginas con sus variantes, 22 min con 24 hilos en
  desarrollo; casi todo el tiempo es esperar a las que se cuelgan). Minimo por carpeta: el menor de dos ejecuciones.
- `cargo x probar` repite a solas lo que falla y distingue `FALLA SIEMPRE` de `INESTABLE`; `--procesos N` limita
  las pruebas que lanzan procesos y las reparte entre copias con ranuras de la maquina.
- Una prueba que no puede hacer su trabajo lo dice con `OMITIDA <prueba>: <motivo>` escrito por `stderr` directo y de una sola vez
  (`println!` y `eprintln!` los retiene el arnes). `cargo x probar` las lista al acabar; en la CI y con `--exigir`,
  una que no este en `pruebas/omitidas.txt` es un fallo. No se ve asi la prueba que vuelve sin decir nada: las de
  vectores y suites externas cuando falta su variable.

No soportado o pendiente:
- El formato de `rustfmt` solo se exige a lo nuevo: 364 archivos anteriores estan en `pruebas/formato-pendiente.txt`.
- El workflow nocturno no descarga html5lib-tests, y no hay minimos de conformidad por codec (no existe aun un
  ejecutor de vectores externos).
- WPT: el arnes del motor imita el servidor de WPT en el mismo proceso, sin red (`crates/engine/tests/wptserve`):
  archivos con su tipo y sus `.headers`, `.sub.`, `?pipe=` (`status`, `header`, `sub`), unos cincuenta manejadores
  `.py` reescritos (tambien los de `fetch/metadata` y `resource-timing`), respuestas sin fin, WebSocket de eco y la
  parte de red del navegador (`Origin`, `Referer`, `Sec-Fetch-*`, CORS, autenticacion Basic, redirecciones). Hay dos
  sitios: `web-platform.test` y `not-web-platform.test` (`{{hosts[alt][...]}}`), con sus subdominios; todos sirven
  la misma copia. Los demas manejadores responden 404, no hay cookies ni compresion, y los reftests y las pruebas
  manuales no se ejecutan.
- WPT en el navegador (`crates/browser/tests/wpt.rs`, suite `wpt-browser`): los procesos de verdad, con los marcos cargados
  desde un proxy en 127.0.0.1 (ningun nombre se resuelve y ningun puerto de WPT se abre), sin ventanas en pantalla ni
  sonido; las que abre una prueba se cargan sin bloqueador de emergentes (como con Chrome al comparar). Un
  archivo que no acaba sale como fallo con nombre tras 15 s sin novedad (90 s si no para de moverse). No cubre: los
  `.https.` (no hay TLS: no se ejecutan), `history.go`, `testdriver` (ratón, teclado y
  permisos), reftests y pruebas de caida, WebSocket, los manejadores `.py` que no reescribio `wptserve` salvo
  `dispatcher`, `echo`, `slow` y los dos de `the-iframe-element`, ni `?pipe=` salvo `status`, `header`, `sub` y la espera
  de `trickle`. Tampoco se ejecuta el archivo que compara pixeles exactos de un lienzo, porque el navegador los perturba
  al azar en cada sesion (`SESSION_RANDOM`). `RSM_WPT_CHROME` pasa los mismos archivos por Chrome sin ventana para
  comparar.
- WPT en el navegador, subpruebas que unas veces pasan y otras no con el mismo binario (no son una regresion; la causa
  esta sin mirar): `css/css-contain/content-visibility/content-visibility-web-animation-in-auto-subtree.html` («Web
  Animation does not stop even if target is hidden by c-v») y `css/cssom-view/MediaQueryList-addListener-handleEvent.html`.
- `vigilar-pruebas` mira el diff linea a linea: no ve un debilitamiento repartido entre trozos lejanos ni el que
  se hace en codigo de producto que solo usan las pruebas.
