# herramientas

**Resumen:** `cargo x` (crate `rsm-xtask`): comprobaciones, niveles de prueba, minimos de suites externas y vigilancia de pruebas.

- `cargo x comprobar` recorre unos 700 archivos en 0,3 s; con formato y clippy en caliente, unos 5 s.
- `cargo x probar humo` tarda unos 27 s en caliente (compilacion y `pruebas/humo.txt`).
- Minimos medidos con las versiones de `pruebas/suites.txt`: test262 40 193 aplicables e `intl402` 1 007
  (4 min 18 s en desarrollo); WPT `IndexedDB` 1 328 (30 s); WPT `dom` 5 599, `domparsing` 243 y `html/dom` 59 447
  (4 min 24 s).
- `cargo x probar` repite a solas lo que falla y distingue `FALLA SIEMPRE` de `INESTABLE`; `--procesos N` limita
  las pruebas que lanzan procesos y las reparte entre copias con ranuras de la maquina.

No soportado o pendiente:
- El formato de `rustfmt` solo se exige a lo nuevo: 364 archivos anteriores estan en `pruebas/formato-pendiente.txt`.
- El workflow nocturno no descarga html5lib-tests ni los datos de URL de WPT, y no hay minimos de conformidad por
  codec (no existe aun un ejecutor de vectores externos).
- `vigilar-pruebas` mira el diff linea a linea: no ve un debilitamiento repartido entre trozos lejanos ni el que
  se hace en codigo de producto que solo usan las pruebas.
