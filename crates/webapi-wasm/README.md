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
- Un presupuesto por proceso (min(4 GiB, 1/4 de la RAM), lo fija el renderer) cubre memorias, tablas, el
  monton de GC y los modulos compilados (antes de compilar, el doble del tamano de la entrada; despues, lo
  que ocupan); se cobra antes de reservar y, si no cabe, `grow` devuelve -1 (o
  `RangeError` desde JS, sin separar el buffer) y crear, compilar o instanciar da `RangeError`. Por realm, como
  mucho 10 000 modulos y 10 000 instancias.
- Los bytes de una memoria viven en su `ArrayBuffer` (marcado de WebAssembly) y se prestan al almacen mientras
  corre WebAssembly (`Runtime::with_wasm_loans`); en cada llamada a una importacion de JS se ensenan y se
  vuelven a prestar (`show_wasm_loans`), y las memorias que JS haya hecho visibles dentro (otra instancia
  creada alli) se prestan tambien al volver (`lend_more`). Nunca se copian ni se pierden.
- El pegamento lee los datos internos por indice (sin desestructurar, `...` ni `for of`) y reacciona a sus
  promesas sin pasar por `constructor` ni `Symbol.species`. Las nativas no se fian de el: solo aceptan asas
  exactas de tablas, memorias, globales, etiquetas, funciones y excepciones que JS haya recibido, del tipo
  que pide el modulo.
- Compilar e instanciar siguen la CSP (`'wasm-unsafe-eval'` o `'unsafe-eval'` en `script-src`, o en
  `default-src` si no hay; `script-src-elem` no cuenta), tambien en los workers. Memoria compartida solo con
  `crossOriginIsolated`: su `buffer` es un `SharedArrayBuffer` (el mismo hasta que crece) y se envia a los
  workers; `memory.atomic.wait` en el hilo principal es trampa. Un `Module` sin memoria compartida (con
  atomicas o sin ellas) no necesita aislamiento; mientras va en un mensaje se cobra aparte, aunque muera
  quien lo envio, y si no cabe es `DataCloneError`. Lo comprueban quien crea y, por separado, quien recibe (el
  nucleo y el area).
- Las trampas son `RuntimeError`; las interrupciones y el presupuesto de tiempo de JS cortan WebAssembly como
  a un script; las excepciones de JS cruzan WebAssembly y vuelven a JS intactas.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi --test wasm` y la suite WPT `wasm/jsapi`.

## Archivos clave
`src/wasm.rs` (estado, nativas, prestamo de memorias, conversiones), `src/wasm.js` (WebIDL).
