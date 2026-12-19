# rsm-xtask

Herramientas del proyecto, en Rust y sin dependencias: `cargo x <orden>` (alias en `.cargo/config.toml`;
`cargo x ayuda` las lista). No forma parte del navegador.

## Dependencias permitidas
Ninguna. `#![forbid(unsafe_code)]`.

## Ordenes
- `cargo x comprobar [--sin-formato] [--sin-clippy]`:
  - formato (la lista `pruebas/formato-pendiente.txt` solo encoge) y clippy con `-D warnings`;
  - `unsafe` solo en `crates/sys`; dependencias solo por ruta (manifiestos y `Cargo.lock`);
  - capas y dependencias permitidas, aristas prohibidas tambien indirectas (`prohibido`), y presupuestos de
    lineas por crate y modulo (`pruebas/capas.txt`),
    con los crates mas grandes y su crecimiento desde la medida anterior;
  - interfaces publicas iguales a `api/<crate>.txt`;
  - datos privados, etiquetas del protocolo, licencias, fichas de crates y archivos de mas de 2.000 lineas.
- `cargo x api`: regenera `api/<crate>.txt` (analizador propio y tolerante: items `pub` alcanzables desde
  la raiz, campos, variantes, items de rasgos, `impl` de tipos exportados, reexportaciones y macros
  exportadas, con el formato normalizado para que reformatear no cambie la interfaz).
- `cargo x probar humo | afectado | completo | nocturno`:
  - `afectado` lee rutas o un diff (argumentos o entrada estandar) y prueba los crates tocados y sus
    dependientes segun los `Cargo.toml`; `--mostrar` solo los lista.
  - `afectado` y `completo` usan el corredor propio: binarios de pruebas en paralelo (`--paralelo N`,
    `RSM_PRUEBAS_PARALELO`; por omision un cuarto de los nucleos, hasta 4), primero lo que fallo hace poco,
    luego los crates tocados y el resto de mas largo a mas corto segun el historial; las pruebas que lanzan
    procesos van despues, una a una y solas. `--cargo` usa `cargo test` tal cual.
  - Lo que falla se repite a solas dos veces: `FALLA SIEMPRE` o `INESTABLE` (salida 1 o 3; una inestable
    sigue siendo un fallo). `--repetir N` ejecuta todo N veces.
  - `--procesos N`: las pruebas que lanzan procesos (se detectan por `CARGO_BIN_EXE_`, `sandbox::launch`,
    `Command::new` o `.spawn(` en sus `tests/`) usan N hilos y toman antes una ranura de la maquina
    (archivo bloqueado en la carpeta temporal, compartido por todas las copias; `--ranuras N`, 1 por
    omision). Por entorno: `RSM_PRUEBAS_REPETIR`, `RSM_PRUEBAS_PROCESOS`, `RSM_PRUEBAS_RANURAS`.
  - `nocturno [--exigir] [--sin-presupuestos]`: completo, suites y presupuestos.
- `cargo x historial`: tendencias del historial de pruebas (`<CARGO_TARGET_DIR>/rsm-xtask/historial.jsonl`,
  JSON por lineas propio, fuera del repositorio): los mas lentos y los que fallan o son inestables. La salida de
  cada `FALLA SIEMPRE` o `INESTABLE` (ultimas 200 lineas de cada intento fallido) queda en `rsm-xtask/fallos/`,
  con los 100 archivos mas recientes; la linea del aviso dice cual.
- `cargo x suites [--solo s] [--salida f] [--exigir]`: suites externas comparadas con `pruebas/minimos.txt`.
  Carpetas: `RSM_TEST262_DIR`, `RSM_WPT_DIR`, `RSM_HTML5LIB_DIR`, `WEBGL_CTS_DIR` (`sdk/tests` de Khronos),
  `RSM_WASM_SPEC_DIR` (raiz de `WebAssembly/spec`). `cargo x minimos comparar <resultados>`.
- `cargo x presupuestos [--solo binario|ram] [--salida f]`: compila `rsmium` en release con el mapa del
  enlazador (`/MAP`, solo se reenlaza el ejecutable) y mide su tamano y lo que aporta cada crate; abre el
  navegador en modo de prueba en cada pagina de `pruebas/paginas/` (servidas en 127.0.0.1) y mide la memoria
  privada del navegador y de sus renderers. Compara con `pruebas/presupuestos.txt`: falla si algo se pasa y
  sugiere bajar el presupuesto si sobra mas del 15 %.
- `cargo x vigilar-pruebas [diff]`: lo que debilita pruebas (NORMAS, regla 8), tambien bajar minimos o
  subir presupuestos. Sale con 1 si encuentra algo.
- `cargo x vigilar-alcance [diff] [--declarados lista] [--maximo N]`: lo que se sale del alcance (regla 10):
  formato en archivos de `formato-pendiente.txt`, archivos no declarados, borrados, vaciados, reducidos o
  reescritos, mas de N archivos (60), y cambios de `api/` y de `pruebas/capas.txt` para revisar.
- `cargo x formato-pendiente`: quita de la lista lo que ya tiene formato.
- `cargo x codificaciones <carpeta> [--comprobar]`: genera los datos de `rsm-encoding` (`src/tables.rs` y
  `data/indices.bin`) a partir de `encodings.json` e `index-*.txt` del Encoding Standard descargados en la
  carpeta; con `--comprobar` no escribe y falla si los del repositorio no coinciden.

## Invariantes
- No usa git: lo que necesita un diff lo recibe por entrada estandar o archivo. Red solo en 127.0.0.1.
- Lee el repositorio una vez y en paralelo; nada de listas a mano que crezcan con el codigo.
- Las comprobaciones no se relajan para que pase el codigo: se corrige el codigo.

## Como probarlo
`cargo test -p rsm-xtask` (diffs, mapas, informes y JSON fabricados, y el propio repositorio). Humo: `-p rsm-xtask`.

## Archivos clave
`src/comprobar.rs`, `src/capas.rs`, `src/api.rs`, `src/vigilar.rs`, `src/alcance.rs`, `src/probar.rs`,
`src/corredor.rs`, `src/historial.rs`, `src/ejecucion.rs`, `src/presupuestos.rs`, `src/suites.rs`,
`src/minimos.rs`, `src/grafo.rs`, `src/protocolo.rs`, `src/archivos.rs`, `src/diff.rs`, `src/json.rs`,
`src/toml.rs`.
