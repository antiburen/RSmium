# rsm-webapi-wasm

API JS de WebAssembly para scripts sobre `rsm-wasm`: `WebAssembly.Module/Instance/Memory/Table/Global/Tag/
Exception`, `compile`, `instantiate`, `validate`, `compileStreaming`, `instantiateStreaming` y los errores
`CompileError`, `LinkError` y `RuntimeError`. Area de la API web: el nucleo (`rsm-webapi-core`) la llama por
sus enganches (`areas.rs`) y la fachada `rsm-webapi` la registra en ventanas y workers.

## Dependencias permitidas
`rsm-wasm`, `rsm-js`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores salvo `wasm::set_memory_cap` (lo fija el renderer): lo marcado `#[doc(hidden)]`
es interno de rsm-webapi.

## Invariantes de seguridad
- La superficie WebIDL va en JS (`src/wasm.js`), sobre funciones nativas que solo recibe ese codigo y que la
  pagina no ve.
- Memoria lineal: un presupuesto por proceso (min(4 GiB, 1/4 de la RAM), lo fija el renderer) se cobra al
  crear y al crecer, antes de reservar; si no cabe, `grow` devuelve -1 y crear o instanciar da `RangeError`.
- Los bytes de una memoria viven en su `ArrayBuffer` (marcado de WebAssembly) y se prestan al almacen mientras
  corre WebAssembly (`Runtime::with_wasm_buffers_lent`); en cada llamada a una importacion de JS se ensenan y
  se vuelven a prestar (`show_wasm_loans`). Nunca se copian ni se pierden.
- Compilar sigue la CSP (`'wasm-unsafe-eval'` o `'unsafe-eval'`). Memoria compartida e hilos: no.
- Las trampas son `RuntimeError`; las interrupciones y el presupuesto de tiempo de JS cortan WebAssembly como
  a un script; las excepciones de JS cruzan WebAssembly y vuelven a JS intactas.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi --test wasm` y la suite WPT `wasm/jsapi`.

## Archivos clave
`src/wasm.rs` (estado, nativas, prestamo de memorias, conversiones), `src/wasm.js` (WebIDL).
