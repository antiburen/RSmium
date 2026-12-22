# rsm-shmem

Memoria compartida entre hilos en Rust seguro: el almacen de un `SharedArrayBuffer` de JS y de una
memoria `shared` de WebAssembly, que se leen y escriben a la vez desde la pagina y sus workers.

## Dependencias permitidas
Ninguna. La usan `rsm-js` (`SharedArrayBuffer`, `Atomics`) y `rsm-wasm` (memorias compartidas, prefijo 0xFE).

## Interfaz publica
- `SharedMemory`: `new(len, max)`, `with_budget` (cobra a un `Budget`), `grow_to` (hasta un tamano),
  `grow_by` (desde el tamano de ahora, bajo el mismo cerrojo), `len`, `max_len`.
- Accesos normales de 1 a 8 bytes sin alinear: `read`, `write`; en bloque: `read_into`, `write_from`, `fill`,
  `copy_within` (como `memmove`).
- Atomicos alineados (`SeqCst`): `atomic_load`, `atomic_store`, `rmw` (`Rmw::Add/Sub/And/Or/Xor/Xchg`),
  `cmpxchg`; `aligned(addr, n)` para que quien llama compruebe la alineacion.
- Esperas: `wait` (con plazo y una funcion que dice si hay que parar), `notify`, `poke`, `waiting`.
- `chunk_bytes(len)`: bytes que ocupan de verdad `len` bytes visibles, para cobrarlos antes de crear o crecer.

## Invariantes de seguridad
- `#![forbid(unsafe_code)]`. Los bytes son palabras `AtomicU64`: dos hilos que escriben a la vez nunca son
  una carrera de datos en Rust; leen valores desgarrados, como permite el modelo de memoria de JS y
  WebAssembly. Un almacenamiento de menos de una palabra la cambia con `compare_exchange` y no pisa los
  bytes vecinos.
- Trozos de 64 KiB que se reservan al crecer, nunca el maximo de golpe, y no se mueven: crecer no invalida
  nada de lo que otro hilo esta leyendo. El tamano visible se publica despues de reservar.
- Todo acceso comprueba el rango (`None` fuera); las direcciones con desbordamiento tambien dan `None`.
- Con `with_budget`, la estructura, su tabla de trozos (dos niveles, reservada segun crece) y los trozos se
  cobran antes de reservarse: tambien las memorias vacias con un maximo enorme se paran en el tope.
- `wait` comprueba el valor y se apunta en la lista bajo el cerrojo de `notify` (no se pierde un aviso), y
  mira cada 20 ms y tras cada `poke` si lo han interrumpido, para que un worker que se termina no se quede
  colgado.

## Como probarlo
`cargo test -p rsm-shmem`: accesos al azar contra un `Vec<u8>`, copias solapadas, crecimiento con otro hilo
leyendo, sumas y bytes vecinos desde 8 hilos, `wait`/`notify` y la interrupcion de una espera.

## Archivos clave
`src/lib.rs`.
