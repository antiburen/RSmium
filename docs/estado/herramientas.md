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
- Una prueba que no puede hacer su trabajo lo dice con `OMITIDA <prueba>: <motivo>` escrito por `stderr` directo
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
- `vigilar-pruebas` mira el diff linea a linea: no ve un debilitamiento repartido entre trozos lejanos ni el que
  se hace en codigo de producto que solo usan las pruebas.
