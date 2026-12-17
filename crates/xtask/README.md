# rsm-xtask

Herramientas del proyecto, en Rust y sin dependencias: `cargo x <orden>` (alias en `.cargo/config.toml`).
No forma parte del navegador.

## Dependencias permitidas
Ninguna. `#![forbid(unsafe_code)]`.

## Ordenes
- `cargo x comprobar`: formato (con la lista `pruebas/formato-pendiente.txt`, que solo encoge), clippy
  con `-D warnings`, `unsafe` solo en `crates/sys`, dependencias solo por ruta (manifiestos y
  `Cargo.lock`), datos privados, etiquetas del protocolo, licencias, fichas de crates y archivos de mas
  de 2.000 lineas (aviso; las tablas generadas no cuentan). `--sin-formato`, `--sin-clippy`.
- `cargo x probar humo | afectado | completo | nocturno`. `afectado` lee rutas o un diff (argumentos o
  entrada estandar), calcula los crates tocados y sus dependientes con el grafo de los `Cargo.toml` y
  prueba solo esos; `--mostrar` solo los lista. Lo que falla se repite a solas dos veces y se informa como
  `FALLA SIEMPRE` o `INESTABLE` (salida 1 o 3; una inestable sigue siendo un fallo). `--repetir N` ejecuta
  cada orden N veces. `--procesos N` separa los paquetes cuyas pruebas lanzan procesos (se detectan por
  `CARGO_BIN_EXE_`, `sandbox::launch`, `Command::new` o `.spawn(` en sus `tests/`), los ejecuta con N hilos
  y antes toma una ranura de la maquina (archivo bloqueado en la carpeta temporal, compartido por todas las
  copias; `--ranuras N`, por omision 1). Tambien por entorno: `RSM_PRUEBAS_REPETIR`, `RSM_PRUEBAS_PROCESOS`,
  `RSM_PRUEBAS_RANURAS`.
- `cargo x suites [--solo s] [--salida f] [--exigir]`: suites externas comparadas con
  `pruebas/minimos.txt`. Carpetas: `RSM_TEST262_DIR`, `RSM_WPT_DIR`, `RSM_HTML5LIB_DIR`, `WEBGL_CTS_DIR`
  (`sdk/tests` de la suite de Khronos de WebGL: `webgl-khronos` y `webgl2-khronos`).
- `cargo x minimos comparar <resultados>`.
- `cargo x vigilar-pruebas [diff]`: senala lo que debilita pruebas (NORMAS, regla 8). Sale con 1 si
  encuentra algo.
- `cargo x vigilar-alcance [diff] [--declarados lista] [--maximo N]`: senala lo que se sale del alcance
  (NORMAS, regla 10): cambios de formato en archivos de `pruebas/formato-pendiente.txt` (solo formato,
  bloques que solo cambian espacios, o el archivo entero ya formateado aunque haya cambios reales),
  archivos tocados fuera de la lista declarada, borrados, vaciados, reducidos a menos de la mitad o
  reescritos casi enteros, y mas de N archivos (60). Sale con 1 si encuentra algo.
- `cargo x formato-pendiente`: quita de la lista lo que ya tiene formato.

## Invariantes
- No usa git ni red: lo que necesita un diff lo recibe por entrada estandar o archivo.
- Lee el repositorio una vez y en paralelo; nada de listas a mano que crezcan con el codigo.
- Las comprobaciones no se relajan para que pase el codigo: se corrige el codigo.

## Como probarlo
`cargo test -p rsm-xtask` (diffs fabricados, positivos y negativos, y el propio repositorio). Humo: `-p rsm-xtask`.

## Archivos clave
`src/comprobar.rs`, `src/vigilar.rs`, `src/alcance.rs`, `src/probar.rs`, `src/ejecucion.rs` (inestables y ranuras), `src/grafo.rs`, `src/suites.rs`,
`src/minimos.rs`, `src/protocolo.rs`, `src/archivos.rs`, `src/diff.rs`, `src/toml.rs`.
