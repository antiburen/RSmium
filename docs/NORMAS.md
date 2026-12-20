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
   - `crates/encoding/data/indices.bin` y `crates/encoding/src/tables.rs`: indices y etiquetas del Encoding
     Standard de WHATWG (CC BY 4.0, aviso en `crates/encoding/data/AVISO.txt`).
   - `crates/av1/src/tables*.rs` (fase 2 de AVIF): tablas numericas de la especificacion de AV1 (AV1 Bitstream &
     Decoding Process Specification, Copyright 2018 The Alliance for Open Media; licencias en aomedia.org/license,
     de patentes libre de regalias): probabilidades iniciales, cuantizadores y nucleos de filtros, cada una con su
     seccion y el aviso en la cabecera del archivo.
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
7. **Lo no soportado se declara** en `docs/estado/`; no se simula con stubs que aparenten funcionar.
8. **Las pruebas no se debilitan para que pasen.** Si cambia el comportamiento, se corrige el codigo, no la prueba.
   Quitar o relajar comprobaciones, anadir `#[ignore]` o `should_panic`, subir plazos, limites o tolerancias, anadir
   reintentos, saltarse casos por plataforma (`cfg`), cambiar valores esperados, borrar pruebas o bajar los minimos de
   `pruebas/minimos.txt` solo se admite declarado y justificado en el informe de la entrega. `cargo x vigilar-pruebas`
   lo senala sobre el diff. Cada correccion de un fallo lleva su prueba de regresion, que falla sin la correccion.
9. **Las pruebas no dependen de la carga de la maquina.** Varios agentes compilan y prueban a la vez: un plazo de
   reloj de pared que pasa en una maquina libre falla en una cargada. Para presupuestos se mide tiempo de CPU del
   proceso o se cuenta trabajo (pasos, iteraciones, mensajes); se espera a un evento o a una condicion, no a que
   pase un tiempo. Si hace falta reloj, el plazo es generoso (decenas de segundos; subirlo se declara como dice la
   regla 8) y no cambia lo que la prueba
   demuestra: se comprueba el resultado, no lo rapido que llega. Una prueba inestable (`cargo x probar` la
   marca INESTABLE al repetirla a solas) es un fallo que se arregla, nunca se ignora ni se reintenta.
10. **Cada cambio se queda en su alcance.** Muchos agentes trabajan a la vez sobre copias del mismo codigo: un cambio
   masivo choca con todos. Sin encargo expreso del coordinador no se ejecuta nada que reescriba archivos fuera de lo
   que la tarea toca: `cargo fmt` sin archivo, `cargo fix`, `cargo clippy --fix`, renombrados globales ni guiones que
   recorran arboles de archivos. El formato se aplica archivo a archivo (`rustfmt --edition 2024 <archivo>`) y solo a
   los nuevos o a los que no estan en `pruebas/formato-pendiente.txt`; el reformateo de la lista se hace de una vez,
   cuando lo decida el coordinador. Un guion que modifique archivos se prueba antes sobre una copia en una carpeta
   temporal y nunca vacia ni reescribe entero un archivo sin guardar antes el original. Cada entrega enumera los
   archivos que toca y por que; lo que quede fuera de esa lista se descarta al fusionar. Un archivo perdido se
   recupera del repositorio, no se reescribe de memoria. `cargo x vigilar-alcance` lo senala sobre el diff.

## Trabajo
- Arquitectura y dependencias entre crates: `docs/ARQUITECTURA.md`.
- Flujo a escala (fichas de crate, `cargo x comprobar`, `cargo x probar afectado`, estado por area):
  `docs/ARQUITECTURA.md`, "Como trabajar en el proyecto a escala".
- Antes de dar algo por hecho: `cargo x comprobar` y `cargo x probar afectado <rutas>`.

