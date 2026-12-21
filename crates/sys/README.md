# rsm-sys

Unico crate con `unsafe`: FFI propia a Win32 detras de API seguras. Ventanas, IPC y memoria compartida,
procesos y sandbox, TLS (Schannel), CNG (hashes y aleatoriedad), DPAPI, Media Foundation y WASAPI.

## Dependencias permitidas
Ninguna (solo `std`). Es la base: no puede depender de otro crate del workspace.

## Interfaz publica
- `window`: ventanas con marco propio, eventos y dialogos del sistema.
- `ipc`: canales con mensajes enmarcados y secciones de memoria compartida.
- `process` y `sandbox`: lanzar renderers y procesos de medios con token restringido, AppContainer y
  capacidades minimas. Todo proceso se lanza por `sandbox::launch` (clippy prohibe `Command::new`).
- `tls`, `crypto`: conexiones TLS y primitivas de CNG (MD5 solo para comprobar vectores de conformidad); la
  validacion de certificados no se desactiva.
- `simd`: unica via a las intrinsecas x86_64. Justificantes `Ssse3`/`Sse41`/`Avx2` que solo existen tras detectar la
  CPU, la macro `simd_fn!` (cuerpo en codigo seguro) y cargas y almacenes desde referencias.
- `media`: decodificacion por Media Foundation y salida de audio por WASAPI.
- `system`, `time`: datos del sistema y relojes.
- `alloc`: asignador que cuenta la memoria viva y su maximo, para medir en binarios de pruebas lo que
  ocupa algo de verdad.

## Invariantes de seguridad
- Cada bloque `unsafe` lleva `// SAFETY:` y queda detras de una funcion segura: ningun llamante
  puede provocar comportamiento indefinido con argumentos validos de Rust.
- No se implementa criptografia propia (NORMAS, regla 2).
- `simd`: una funcion acelerada solo se puede llamar con el justificante de su caracteristica; el `unsafe` de la
  llamada vive en la macro, dentro de este crate.
- Los handles que cruzan a otro proceso se duplican con los permisos minimos.

## Como probarlo
`cargo test -p rsm-sys` (sandbox, medios y audio sobre el sistema real; nada suena: el audio va a un
sumidero). No esta en el humo directamente: lo cubre `rsmium --test processes`.

## Archivos clave
`src/sandbox.rs`, `src/process.rs`, `src/ipc/`, `src/tls.rs`, `src/media/`, `src/window/`, `src/w32/`
(declaraciones FFI).
