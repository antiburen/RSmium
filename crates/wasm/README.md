# rsm-wasm

WebAssembly propio: decodificador del formato binario y validador completos; el interprete (sin JIT)
y el enlace con JavaScript vienen en fases siguientes (`docs/estado/wasm.md`).

## Dependencias permitidas
Ninguna (solo `std`). `#![forbid(unsafe_code)]`.

## Interfaz publica
- `decode(bytes) -> Result<Module, Error>` (decodifica y valida) y `validate(bytes)`.
- `Module`: tipos, importaciones, exportaciones, funciones, tablas, memorias, globales, etiquetas,
  segmentos, cuerpos y secciones personalizadas, ya validados.
- `types`: tipos de valor y de referencia (con GC y `exnref`) y la relacion de subtipos.
- `limits`: limites de la API JS de WebAssembly y los propios (profundidad de bloques, pila de operandos).

## Invariantes de seguridad
- Todo modulo es hostil: sin panicos, sin recursion (pilas explicitas de operandos y de control), limites
  de tamano como los de los navegadores (`limits.rs`). Ninguna reserva depende de una cuenta declarada sin
  comprobar antes que caben esos bytes.
- Excepciones heredadas y `exnref` no se mezclan en un modulo (como exige la propuesta).

## Como probarlo
`cargo test -p rsm-wasm` (incluye `tests/hostile.rs`; `RSM_FUZZ_ITERS` sube las iteraciones). Suite
oficial: `cargo run --release -p rsm-wasm --example wast -- <raiz de WebAssembly/spec>` (o
`cargo x suites --solo wasm-spec` con `RSM_WASM_SPEC_DIR`); minimos en `pruebas/minimos.txt`. El lector de
`.wast` y WAT es propio (`examples/wast/`). No esta en el humo.

## Archivos clave
`src/decode.rs` (secciones, tipos y expresiones constantes), `src/validate.rs` (cuerpos de funcion),
`src/ops.rs` (instrucciones), `src/types.rs`, `src/limits.rs`. Ejecutor de la suite: `examples/wast/`.
