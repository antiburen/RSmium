# rsm-wasm

WebAssembly propio: decodificador del formato binario y validador completos e interprete sin JIT
(traduccion a codigo de registros). El enlace con JavaScript va en `rsm-wasm-js` (`docs/estado/wasm.md`).

## Dependencias permitidas
`rsm-shmem` (memoria compartida de los hilos). `#![forbid(unsafe_code)]`.

## Interfaz publica
- `decode(bytes) -> Result<Module, Error>` (decodifica y valida) y `validate(bytes)`.
- `compile(bytes) -> Arc<CompiledModule>` (valida y traduce) y `Store`: instanciacion con importaciones,
  llamadas (`Store::call`), tablas, memorias, globales, etiquetas y excepciones; el integrador da un `Host`
  (funciones importadas e interrupcion).
- `Module`: tipos, importaciones, exportaciones, funciones, tablas, memorias, globales, etiquetas,
  segmentos, cuerpos y secciones personalizadas, ya validados.
- `types`: tipos de valor y de referencia (con GC y `exnref`) y la relacion de subtipos.
- Hilos: `Store::adopt_shared_memory`/`shared_memory` (dar la misma `SharedMemory` a otro hilo),
  `CompiledModule::uses_shared_memory` y `Host::can_block` (si `memory.atomic.wait` puede bloquear aqui).
- `limits`: limites de la API JS de WebAssembly y los propios (profundidad de bloques, pila de operandos).

## Invariantes de seguridad
- Todo modulo es hostil: sin panicos, sin recursion (pilas explicitas de operandos y de control), limites
  de tamano como los de los navegadores (`limits.rs`). Ninguna reserva depende de una cuenta declarada sin
  comprobar antes que caben esos bytes.
- GC: el monton tiene tope (`MAX_GC_HEAP_BYTES`) y se comprueba antes de reservar; el recolector no recursa.
- `MemoryBudget` (compartido por proceso) cubre memorias, tablas y monton de GC: se cobra antes de reservar
  y se devuelve al crecer que falla, al recolectar, al soltar el `Store` y cuando una instanciacion falla
  sin dejar escapar nada (antes de los segmentos de tablas importadas y de la funcion de inicio).
  Lo que el anfitrion guarde de `Val::AnyRef` debe protegerlo con `Store::gc_root`.
- Excepciones heredadas y `exnref` no se mezclan en un modulo (como exige la propuesta).
- Ejecucion: cada acceso a memoria y tabla se comprueba; llamadas sin recursion de Rust (marcos en el
  almacen), con limites de marcos, de pila de valores y de reentradas del anfitrion; presupuesto de pasos
  proporcional al trabajo para poder interrumpir. Indices de ranura enmascarados a una ventana fija del
  marco (el traductor garantiza que caben), sin `unsafe`.

## Como probarlo
`cargo test -p rsm-wasm` (`tests/hostile.rs` con mutaciones que tambien se ejecutan, `RSM_FUZZ_ITERS` sube
las iteraciones; `tests/exec.rs`: trampas, interrupcion, reentrada, excepciones del anfitrion;
`tests/fusions.rs`: cada fusion del traductor contra las instrucciones que sustituye). Medida:
`cargo run --release -p rsm-wasm --example bench -- <modulo.wasm> <export> [args]`; con `--features perfil`
cuenta las instrucciones internas ejecutadas y los pares mas frecuentes (`Store::profile`, solo para medir). Suite
oficial: `cargo run --release -p rsm-wasm --example wast -- <raiz de WebAssembly/spec>` (o
`cargo x suites --solo wasm-spec` con `RSM_WASM_SPEC_DIR`); minimos en `pruebas/minimos.txt`. El lector de
`.wast` y WAT es propio (`examples/wast/`). No esta en el humo.

## Archivos clave
`src/decode.rs` (secciones, tipos y expresiones constantes), `src/validate.rs` (cuerpos de funcion),
`src/ops.rs` (instrucciones), `src/compile.rs` (traductor), `src/ins.rs` (codigo interno), `src/exec.rs`
(interprete), `src/simd.rs`, `src/gc.rs` (montón y recolector de GC), `src/store.rs` (almacen, enlace e instanciacion), `src/types.rs`,
`src/limits.rs`. Ejecutor de la suite: `examples/wast/`.
