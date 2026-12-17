# Normas del proyecto

Navegador web escrito desde cero en Rust, con la experiencia de usuario de Chrome.
Chromium es referencia de arquitectura y comportamiento, nunca una dependencia.

## Reglas obligatorias
1. **Sin codigo de terceros.** Solo `std` y crates internos. Nada de crates.io, codigo copiado ni vendorizado.
   Las API del sistema operativo si se permiten, con declaraciones FFI propias.
   Excepcion: datos de terceros (nunca codigo), con su procedencia y su licencia junto a ellos:
   - `crates/url/data/public_suffix_list.txt`: Public Suffix List (MPL 2.0).
   - `crates/codecs/src/opus/{silk,celt}_tables.rs`: tablas numericas de RFC 6716 y de su implementacion de
     referencia (BSD, aviso reproducido en la cabecera de cada archivo).
   Las tablas de VP9 salen del documento de su especificacion (cada una indica su seccion).
2. **No se implementa criptografia propia.** TLS, hashes y aleatoriedad van por Schannel/CNG (`rsm-sys`).
   La validacion de certificados nunca se desactiva ni se hace opcional.
3. **`unsafe` solo en `rsm-sys`**, tras API segura y con comentario `// SAFETY:`.
   SIMD solo por `rsm_sys::simd`: un justificante que existe tras detectar la CPU, `simd_fn!` para declarar la funcion
   acelerada (cuerpo en codigo seguro) y cargas y almacenes desde referencias. Ninguna otra via para intrinsecas.
4. **Toda entrada web es hostil.** Ni panics, ni recursion sin limite, ni reservas de memoria
   dictadas por un tamano declarado en la entrada. Limites explicitos en constantes.
5. **Privacidad por defecto.** Sin telemetria ni peticiones que el usuario no haya provocado.
   Cookies de terceros bloqueadas, almacenamiento particionado por sitio de nivel superior, HTTPS primero.
6. **RAM medida.** Preferir arenas, indices u32 y datos compartidos. Las caches llevan presupuesto en bytes.
7. **Lo no soportado se declara** en `docs/ESTADO.md`; no se simula con stubs que aparenten funcionar.

## Trabajo
- Arquitectura y dependencias entre crates: `docs/ARQUITECTURA.md`.
- Antes de dar algo por hecho: `cargo test -p <crate>` y `cargo clippy -p <crate> --all-targets`.

