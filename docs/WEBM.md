# Decodificador propio de WebM (VP8, VP9, Opus, Vorbis): estudio previo

Hoy WebM se decodifica con los códecs de la Tienda de Windows, que solo se encuentran con la identidad del usuario; por eso
existe el perfil de medios «extensiones», con menos aislamiento y apagado por defecto (ver `docs/ARQUITECTURA.md`). Con
decodificadores propios dentro del proceso de medios estricto esa relajación desaparece. Este documento reúne lo que hay
publicado, cuánto gasta hoy Chrome, cuánto se puede lograr sin `unsafe` y en qué orden hacerlo. Aún no hay código de
decodificación.

Resumen:
- Hay decodificadores en Rust de los cuatro códecs, casi todos de 2026 y de un solo autor. Ninguno puede ser base: la regla 1
  de `docs/NORMAS.md` prohíbe copiar código. Valen como guía los VP9 con conformidad declarada completa (`vp9dec`,
  `rusty_vp9`), los Opus que publican medidas contra libopus (`opus-pure`, `opus-rs`) y, para Vorbis, `lewton`. La guía
  principal siguen siendo las especificaciones.
- Cifra a igualar en este equipo, en CPU por fotograma: VP9 1080p unos 5 ms y 2160p unos 28-34 ms (Chrome, libvpx).
  Media Foundation gasta 7,5-11 ms y 33-46 ms. En Opus, Media Foundation es más rápido que Chrome.
- Igualar a libvpx en VP9 **no es alcanzable con Rust seguro solo**: en Rust 1.100 ninguna intrínseca SIMD se puede llamar sin
  `unsafe` desde una función normal, y la autovectorización deja los núcleos entre 2 y 4 veces por detrás del SIMD escrito a
  mano. Es alcanzable si `rsm-sys` ofrece un punto de entrada seguro (unas 300 líneas, ver «Propuesta»), lo que pide una
  decisión sobre la regla 3. Opus y Vorbis gastan tan poco que el SIMD no decide nada.

## 1. Decodificadores existentes en Rust

Licencias, versiones y tamaño (líneas de código) salen de crates.io a fecha de este estudio; madurez, conformidad y
rendimiento son lo que declara cada proyecto, sin comprobar aquí. No se ha descargado ni copiado código de ninguno.

Compatibilidad con GPL-3.0-only: MIT, BSD-3-Clause y Apache-2.0 son compatibles. MIT y BSD exigen conservar el aviso de copyright
y el texto de la licencia. Apache-2.0 exige además conservar el `NOTICE` y señalar los archivos modificados. MPL-2.0 es compatible
por su cláusula de licencias secundarias (§3.3): los archivos derivados siguen siendo MPL y el conjunto puede ser GPL. Una
licencia «source-available» o la AGPL no son compatibles. Todo esto solo importaría si se cambiara la regla 1: leer un proyecto
como guía y escribir el código propio no hereda su licencia, aunque conviene citarlo en el código.

### VP9

| Proyecto | Licencia | Estado declarado | `unsafe` / SIMD / dependencias | Rendimiento publicado | Uso |
|---|---|---|---|---|---|
| [`vp9dec`](https://github.com/ChanyaVRC/vp9dec) 0.2 | MIT | Perfiles 0-3, 315/315 vectores oficiales con MD5 y los `invalid-*` fallan donde libvpx; 13,5 k líneas | `unsafe` en las vistas de los hilos ([notas](https://github.com/ChanyaVRC/vp9dec/blob/main/docs/implementation-notes.md)); AVX2 detectado en ejecución para predicción inter, filtro y transformadas; solo `std` | Ninguna cifra | Guía, la mejor: escrito desde la especificación, sin dependencias, y explica hilos por columnas de teselas y filtro en frente de onda |
| [`rusty_vp9`](https://github.com/Remade-With-Rust/remade_ffmpeg_rs/tree/main/crates/rusty_vp9) 0.4 | Apache-2.0 | Perfiles 0-3, 314 vectores de libvpx; también codifica; 30 k líneas | AVX2 y NEON en ejecución; sin dependencias | Un hilo contra el VP9 nativo de FFmpeg: 0,84x en 1080p, 0,54x en 1080p de baja tasa, 1,02-1,11x en CIF ([README](https://github.com/Remade-With-Rust/remade_ffmpeg_rs/blob/main/crates/rusty_vp9/README.md)) | Guía; su propia medida muestra que ni con AVX2 llega a FFmpeg |
| [`vp9-mt`](https://github.com/alhazen-rs/vp9-mt) 0.1 | Apache-2.0 | Bifurcación de `rusty_vp9` 0.1.1 con hilos; idéntico a libvpx con 1-16 hilos | Sin `unsafe` en los hilos, Miri limpio | 2,6x con 12 hilos en 4K de 10 bits | Guía para los hilos sin `unsafe` |
| [`veloster-vp9`](https://docs.rs/veloster-vp9/latest/veloster_vp9/) 0.1 | MIT o Apache-2.0 | Desde la especificación v0.6; 7 k líneas; 92 descargas | No consta | No consta | No sirve: sin conformidad demostrada |
| [`oxideav-vp9`](https://github.com/OxideAV/oxideav-vp9) 0.0.16 | MIT | «Cabecera, decodificador booleano e intra parcial» | No consta | No consta | No sirve: incompleto |
| [`rivet-vp9`](https://github.com/safewords/rivet-vp9) | Open Encoding Attribution 1.0 («source-available») | 352/353 vectores | SSE4.1/AVX2/NEON | 95 fps 1080p un hilo (Ryzen 9 9950X) | No sirve: licencia incompatible |

En AV1, [rav1d](https://www.memorysafety.org/blog/rav1d-perf-bounty/) (traducción de dav1d que conserva su ensamblador) quedó
un 5 % por detrás de dav1d. [`rav1d-safe`](https://docs.rs/crate/rav1d-safe/0.5.7/source/README.md) (AGPL) sustituye el
ensamblador por SIMD seguro y es 1,47-1,56 veces más lento. Es la referencia pública más cercana de lo que cuesta renunciar al
SIMD hecho a mano.

### VP8

| Proyecto | Licencia | Estado | Uso |
|---|---|---|---|
| [`oxideav-vp8`](https://docs.rs/oxideav-vp8) 0.2 | MIT | Reescritura «clean-room» en curso; dice decodificar inter con referencias dorada y alternativa, sin vectores oficiales | No sirve como base; como mucho, contraste |
| [`oximedia-codec`](https://docs.rs/crate/oximedia-codec/0.1.5/source/src/vp8/decoder.rs) 0.1.5 | Apache-2.0 | Los fotogramas inter salen grises: no hay compensación de movimiento | No sirve |
| `image-webp`, `zenwebp` | MIT/Apache | Solo fotogramas clave (WebP) | No aportan nada sobre lo nuestro |

Lo mejor para VP8 es lo propio: `crates/image/src/vp8.rs` ya decodifica fotogramas clave (decodificador booleano, coeficientes,
intra, IDCT/WHT y filtro de bucle, 1.100 líneas) según el [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386). El RFC trae el
decodificador de referencia completo, que sirve de guía.

### Opus

| Proyecto | Licencia | Estado declarado | `unsafe` / SIMD / dependencias | Rendimiento publicado | Uso |
|---|---|---|---|---|---|
| [`opus-pure`](https://github.com/stephenberry/opus-pure) 0.2 | BSD-3-Clause | 12/12 vectores RFC 6716; SILK idéntico a libopus; la ocultación CELT no es exacta (83-112 dB); 35 k líneas | SIMD a mano (SSE/AVX/AVX2/NEON); sin dependencias | Decodificar: 0,84-1,02x libopus (M1 Pro) | Guía para rendimiento |
| [`opus-rs`](https://github.com/restsend/opus-rs) 0.1 | BSD-3-Clause | Traducción de libopus, comparada bit a bit; 34 k líneas | `forbid(unsafe_code)`; SIMD seguro con el crate `fearless_simd` | Decodificar: tarda 0,911 veces lo que libopus de media y 1,005 veces en CELT de alta tasa (Zen 5, AVX2) | Guía: es traducción, sirve para entender libopus, no para copiar estructura |
| [`rusty-opus`](https://crates.io/crates/rusty-opus) 1.2 | BSD-3-Clause | Dice ser bit-exacto en los 12 vectores; 34,5 k líneas | Sin C ni FFI | No consta | Guía secundaria |
| [`symphonia-opus`](https://docs.rs/symphonia-opus/latest/symphonia_opus/) 0.1.3 | MPL-2.0 | 120 ejecuciones oficiales (12 vectores x frecuencias x canales); SILK exacto, CELT a 1 LSB; 20 k líneas | `forbid(unsafe_code)`; depende de `symphonia-core` y `log` | No consta | Guía de arquitectura en Rust seguro |
| [`opus-decoder`](https://docs.rs/opus-decoder) 0.1 | MIT o Apache-2.0 | Rust seguro, porta algoritmos de libopus; 12 k líneas | Sin `unsafe` | No consta | Guía secundaria |
| `ruopus`, `oxideav-opus` | MIT | Jóvenes, sin conformidad publicada | | | No sirven |

La referencia normativa es el código del [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716) con la errata del RFC 8251.

### Vorbis

| Proyecto | Licencia | Estado | Uso |
|---|---|---|---|
| [`lewton`](https://github.com/RustAudio/lewton) 0.10 | MIT o Apache-2.0 | Maduro (desde 2015, 12 M de descargas), `forbid(unsafe_code)`, escrito desde la especificación con `stb_vorbis` de contraste; sin cambios desde 2021; 4,7 k líneas | Guía |
| [`symphonia-codec-vorbis`](https://github.com/pdeljanov/Symphonia) 0.6 | MPL-2.0 | Maduro, 2 k líneas; según su [banco](https://www.github.com/pdeljanov/Symphonia/blob/master/BENCHMARKS.md), entre un 5 y un 12 % más lento que FFmpeg | Guía |

La guía principal es la especificación Vorbis I de Xiph.

## 2. Banco de medida: la cifra que hay que igualar

### Cómo se midió
- Equipo: Intel Core i5-12600KF (6 núcleos P con HT y 4 E, 16 hilos), Windows 11, Chrome 159, Rust 1.100.1. El equipo tenía
  otra carga ajena durante las medidas, así que cada cifra se repitió entre 4 y 8 veces y se dan la mediana y el mínimo. El
  mínimo es la medida menos perturbada.
- Material, fuera del repositorio: «007 Volcano eruption of Litli-Hrútur in Iceland in 2023», de Giles Laurent (Wikimedia
  Commons, CC BY-SA 4.0). El original es VP9 de 3840x2160 a 30 fps, 23,8 s, 714 fotogramas, 18 Mb/s y audio Opus estéreo a
  48 kHz. La versión 1080p VP9 de Commons tiene 4 Mb/s.
- Chrome, sin ventana y todo por software: `--headless --disable-gpu`, un `--user-data-dir` temporal, `--mute-audio` y sin
  extensiones ni red de fondo. Las páginas y los archivos se sirven desde 127.0.0.1. Para el vídeo, WebCodecs `VideoDecoder`
  con `hardwareAcceleration: "prefer-software"` (en Chrome es libvpx): se demultiplexa el WebM en JavaScript antes de medir y
  se decodifica todo lo más rápido posible. Para el audio, `OfflineAudioContext.decodeAudioData` 40 veces (FFmpeg con libopus,
  que además demultiplexa y convierte). Se suma la CPU de todos los procesos de Chrome entre dos marcas de la página. Ese
  arnés lanza procesos, así que no está en el repositorio (la regla del proyecto prohíbe `std::process::Command`).
- Media Foundation (lo actual): `cargo run --release -p rsm-sys --example medir_webm -- <archivo.webm> video|audio [veces]`.
  Demultiplexa todo antes de medir, decodifica con los hilos del reproductor y mide la CPU del proceso
  (`rsm_sys::process::current_cpu_time`).

### Resultados

CPU por fotograma (todos los hilos), en ms:

| | Chrome (libvpx) mediana / mínimo | Media Foundation mediana / mínimo |
|---|---|---|
| VP9 1920x1080 (n = 8) | 7,5 / **4,8** | 9,3 / 7,5 |
| VP9 3840x2160 (n = 7-8) | 34,1 / **28,4** | 42,4 / 32,6 |

Opus a 48 kHz estéreo, en segundos de audio por segundo de CPU (mayor es mejor):

| | Chrome (decodeAudioData) | Media Foundation |
|---|---|---|
| Mediana / máximo (n = 7-8) | 701x / 859x | 1080x / **1454x** |

Reproducción en tiempo real en Chrome (`<video>` en silencio, 15 s): 1080p30, 54 % de un núcleo en total (36 % el renderer);
2160p30, 167 % de un núcleo y 9 fotogramas perdidos de 452.

Objetivo:
- VP9 8 bits: como mucho **5 ms de CPU por fotograma en 1080p y 28-30 ms en 2160p** con este material, medido como arriba.
  libvpx es entre 1,15 y 1,55 veces más eficiente que el decodificador de la Tienda.
- Opus: como mucho **1,2 ms de CPU por segundo de audio estéreo** (Chrome, que además demultiplexa). Lo que se mide en Chrome
  no es solo libopus: la cifra a igualar es su máximo, y conviene acercarse a la de Media Foundation, que ya es mejor. En
  números absolutos es del orden del 0,1 % de un núcleo.
- Cuando exista el decodificador propio, `medir_webm` recibirá un modo para medirlo en las mismas condiciones.

## 3. ¿Se puede igualar a libvpx sin `unsafe`?

### Lo que permite Rust 1.100 (comprobado compilando)
- Las intrínsecas de valor (`_mm_add_epi16`, `_mm_madd_epi16`...) son seguras **solo dentro de una función con
  `#[target_feature]`** que incluya su característica. Fuera de ella, incluso SSE2 (que todo x86-64 tiene) da E0133. Activar la
  característica para todo el binario (`-C target-cpu=x86-64-v3`) no cambia nada; el compilador lo avisa: «the avx target feature
  being enabled in the build configuration does not remove the requirement to list it in `#[target_feature]`».
- Una función `#[target_feature]` se puede declarar segura (no `unsafe fn`). Se puede llamar sin `unsafe` desde otra que tenga
  la misma característica, pero no desde una función normal: siempre hace falta un `unsafe` en la entrada.
- Las cargas y almacenes (`_mm_loadu_si128`, `_mm256_storeu_si256`) toman punteros y son `unsafe` siempre. `__m128i` no se
  construye desde un `[i16; 8]` con `From`, y `std::simd` sigue siendo inestable (`portable_simd`).
- Conclusión: con la regla 3 tal como está, el código de `rsm-media` no puede usar ni una intrínseca. Solo queda la
  autovectorización, con SSE2 o con la base que se fije para todo el binario. Windows 11 24H2 exige x86-64-v2 (SSE4.2), pero no
  AVX2, que falta en algunos Pentium y Celeron admitidos.

### Microbanco
`cargo run --release -p rsm-media --example medir_vp9` mide la DCT inversa 8x8 con suma al destino (`vpx_idct8x8_64_add`) y la
convolución de 8 tomas en dos pasadas de la predicción de movimiento (`vpx_convolve8`), en 8x8, 16x16 y 64x64. Cada núcleo
tiene una versión escalar como la de C y versiones escritas para el autovectorizador: carriles fijos de 32 bits, o de 16 bits
con sumas saturadas en el orden de libvpx, que es exacto. El programa comprueba que todas dan el mismo resultado. Las variantes
con intrínsecas al estilo de libvpx (SSE2 en la DCT, SSSE3 y AVX2 en la convolución) necesitan `unsafe` y se midieron fuera del
repositorio con el mismo arnés. Son mínimos de 3 pasadas fijadas a un núcleo P, en ns por bloque:

| Núcleo | Escalar | Autovectorizado, binario base (SSE2) | Autovectorizado, x86-64-v2 | Autovectorizado dentro de una función AVX2 | A mano, como libvpx |
|---|---|---|---|---|---|
| IDCT 8x8 | 323 | 89 | 63 | 42 | **26** (SSE2) |
| Convolución 8x8 | 619 | 63 | 64 | 56 | **33** (SSSE3) |
| Convolución 16x16 | 1977 | 211 | 210 | 120 | **71** (AVX2) |
| Convolución 64x64 | 10312 | 2880 | 3089 | 1582 | **662** (AVX2) |

Diferencia con lo hecho a mano: autovectorizado sin nada, 1,9-4,3 veces más lento; dentro de una función AVX2 (un `unsafe`
por tesela o fotograma), 1,6-2,4 veces. Con las mismas intrínsecas escritas en código seguro (propuesta de abajo), el código
máquina es el de la columna «a mano».

### Estimación para un decodificador completo
Estimación propia, no medida: en un decodificador VP9 como libvpx, la mitad o algo más del tiempo se va en núcleos SIMD
(predicción inter, filtro de bucle, transformadas, intra). El resto es entropía y control, escalar en C también; en Rust ahí
se pierde un 5-10 % por las comprobaciones de límites si no se cuidan. Con eso:

| Opción | Núcleos frente a libvpx | Decodificador entero frente a libvpx |
|---|---|---|
| A. Solo Rust seguro, autovectorizado | 2-4x | **1,6-2,2x** de CPU |
| B. Un `unsafe` de entrada por tesela en `rsm-sys` y autovectorizado dentro | 1,6-2,4x | 1,4-1,8x |
| C. B más intrínsecas escritas en código seguro sobre envoltorios de `rsm-sys` | ~1x | **1,0-1,1x** |

Lo publicado concuerda: `rusty_vp9`, con AVX2, queda entre 0,54 y 1,1 veces la velocidad de FFmpeg; `rav1d-safe`, sin
ensamblador, 1,5 veces más lento que dav1d; `opus-rs` y `opus-pure`, con SIMD, igualan a libopus.

**Respuesta:** sin ningún `unsafe`, no. Lo esperable es gastar entre 1,6 y 2,2 veces la CPU de Chrome en VP9, que está por
debajo de Media Foundation hoy en 4K. Con la opción C, sí, con un margen pequeño que habrá que medir pieza a pieza. En Opus
y Vorbis la regla no importa en la práctica: decodificar es del orden del 0,1 % de un núcleo, y el SIMD solo afecta a la
MDCT y a unas pocas correlaciones de CELT.

### Propuesta para la opción C (necesita el visto bueno sobre la regla 3)
Un módulo `rsm_sys::simd`, con todo su `unsafe` dentro de `rsm-sys`:
- Testigos de capacidad (`Ssse3`, `Avx2`): tipos de tamaño cero que solo construye la detección de la CPU.
- Una macro que declara, en el crate que la usa, una función `#[target_feature]` con el cuerpo escrito por el usuario y un
  envoltorio seguro que exige el testigo. La llamada `unsafe` está en el texto de la macro, en `rsm-sys`. Comprobado: con
  `unsafe_code = "deny"` en el crate usuario, la expansión compila, y un `unsafe` escrito en el cuerpo sigue rechazándose. Es
  sólido porque el testigo demuestra la característica y el cuerpo se comprueba como código seguro.
- Cargas y almacenes desde referencias de tamaño fijo (`&[u8; 16]`, `&mut [i16; 8]`...), como funciones `#[target_feature]`
  seguras.

La duda es de interpretación: la regla dice «`unsafe` solo en `rsm-sys`», y el texto lo cumple, pero el efecto se produce en
otro crate. Si no se acepta, la opción A es la que queda y el objetivo de rendimiento no se cumpliría en VP9.

## 4. Plan

Cada pieza se acepta cuando cumple su conformidad y su objetivo de rendimiento, y cuando aguanta datos hostiles: archivos
truncados y mutados con semilla fija, sin pánicos, con límites en constantes, y reservando memoria solo para tamaños ya
validados contra `MAX_VIDEO_SIDE`/`MAX_VIDEO_PIXELS`. Los vectores oficiales nunca entran en el repositorio: las pruebas
los leen de una carpeta que indica una variable de entorno y se saltan si no existe. Las sumas MD5 de los vectores se
calculan con CNG (`rsm-sys`), no con un MD5 propio (regla 2).

Los códecs irían en un crate nuevo sin dependencias del sistema, que depende solo de `std`, o en módulos de `rsm-media`.
Estimación de tamaño, en líneas de Rust con pruebas; entre paréntesis, el tamaño de los proyectos de referencia:

| Orden | Pieza | Tamaño | Conformidad |
|---|---|---|---|
| 0 | Demultiplexor WebM/Matroska (EBML, pistas, clústeres, bloques y encajes, `Cues` para saltar, tamaños desconocidos) en `rsm-media`, como `fmp4` | 1,5-2 k | Archivos de Commons y los `.webm` de los vectores de libvpx; datos mutados |
| 1 | Opus: decodificador de rango, SILK, CELT (MDCT con FFT propia), híbrido, estéreo, ocultación básica, mapeo de canales de WebM | 9-12 k (12-35 k) | Los 12 vectores de RFC 6716/8251 con la medida de calidad `opus_compare`, que hay que reescribir (~200 líneas) |
| 2 | VP9 perfil 0, 8 bits: cabeceras, probabilidades y adaptación, árbol de particiones, intra, inter (8 tomas, escalado de referencias), las cuatro transformadas de 4 a 32 y ADST, filtro de bucle, segmentación, teselas e hilos por columnas y filtro en frente de onda; luego los núcleos SIMD | 13-17 k (13,5-30 k) | Los `vp90-2-*` de libvpx de perfil 0, MD5 por fotograma |
| 3 | VP8 inter: reutiliza `crates/image/src/vp8.rs` (que pasaría a compartirse) y añade vectores de movimiento, partición, seis tomas y bilineal, referencias dorada y alternativa, probabilidades persistentes y mapa de segmentos | 3-4 k nuevas | `vp80-00-comprehensive-001` a `-017`, MD5 |
| 4 | Vorbis: cabeceras, suelo 0 y 1, residuo 0-2, acoplamiento, IMDCT y ventanas | 3-4 k (2-4,7 k) | No hay vectores oficiales: comparar con otra decodificación de referencia, por ejemplo la de Chrome, con tolerancia |
| - | `rsm_sys::simd` (si se aprueba) | ~300 | Pruebas de los envoltorios |

Integración, sin relajar nada:
- En el proceso de medios, `Container::WebM` deja de ir a Media Foundation: demultiplexor y decodificadores propios.
  Entregan fotogramas I420 (el camino de `publish` ya los acepta) y muestras `f32` entrelazadas al mismo anillo de audio. El
  reloj, la caché acotada, los saltos y el resto del reproductor no cambian. Media Source Extensions podría admitir WebM con el
  mismo demultiplexor (`isTypeSupported` respondería `true` para VP9/Opus).
- WebM se reproduce en el perfil **estricto** por defecto. `MediaProfile::Extensions`, su ajuste y su prueba se retiran cuando
  VP8 y VP9 propios estén completos. Mientras tanto, lo que aún no sea propio sigue tras el ajuste, como hoy.
- Para un proceso que solo decodifica con código propio ni siquiera hace falta `registryRead`, que existe por `MFStartup`.
  Un tercer perfil, «propio», sería exactamente el sandbox del renderer sin ninguna relajación. Es opcional, y lo decide el
  navegador al lanzar según el contenedor.
- `canPlayType` responde según lo propio, no según lo que haya instalado en Windows. `docs/ESTADO.md` se actualiza con lo que se
  reproduce y lo que no (Vorbis en Ogg u Opus en Ogg siguen fuera mientras no haya demultiplexor Ogg).
- Hilos: los mismos escalones que `video_threads` para VP9; el audio, uno por reproductor como hoy.
- Puerta de rendimiento: antes de cambiar el valor por defecto, `medir_webm` con el decodificador propio frente a las cifras de
  la sección 2, en el mismo equipo y en las mismas condiciones.

## 5. Progreso de la fase 2

Decisión tomada: decodificación por GPU (DXVA) cuando esté disponible y, si no, decodificadores propios acelerados con
`rsm_sys::simd`. No se copia código de ningún proyecto ajeno.

- Hecho: `rsm_sys::simd` (justificantes `Ssse3`/`Sse41`/`Avx2`, `simd_fn!`, cargas y almacenes desde referencias y `chunk`).
  Hay pruebas, y doctests `compile_fail` que demuestran que un `unsafe` escrito en el cuerpo y un justificante fabricado a
  mano se rechazan. Es la única vía para SIMD según `docs/NORMAS.md`.
- Hecho: `rsm_media::webm`, el demultiplexor. Lee cabeceras, pistas (VP8, VP9, AV1, Opus, Vorbis; las cifradas o comprimidas
  se marcan), bloques simples y grupos, lacing Xiph, fijo y EBML, `DiscardPadding`, segmentos y clústeres de tamaño
  desconocido, y salta por `Cues` o recorriendo clústeres. Tiene 6000 variantes mutadas con semilla fija y lee los archivos
  reales de la carpeta `RSM_WEBM_MUESTRAS` si existe. Aún no lo usa el proceso de medios.
- Hecho: Opus en el crate `rsm-codecs` (`#![forbid(unsafe_code)]`, sin dependencias en tiempo de ejecución). Incluye
  la capa SILK en el punto fijo exacto de la especificación con su remuestreo a 48 kHz, la capa CELT en coma flotante,
  los modos híbridos, la redundancia, las transiciones entre modos y la ocultación de pérdidas. Las correcciones de
  RFC 8251 están aplicadas. Además lee `OpusHead` y decodifica multiflujo (familia 1, hasta 8 canales): Media
  Foundation no decodifica el 5.1 que usa Wikimedia Commons.
  - Conformidad: los 12 vectores oficiales de RFC 8251, leídos de la carpeta `RSM_OPUS_VECTORES`. El estado final del
    decodificador de rango coincide en todos los paquetes. La calidad es de 99,2-100 en estéreo y de 96-99,8 en mono,
    medida con la misma métrica que la herramienta de comparación de la RFC, reescrita en las pruebas. La RFC
    recomienda más de 90 a 48 kHz.
  - Entradas hostiles: 40.000 paquetes aleatorios con cada configuración de TOC y todos los paquetes de los vectores
    mutados o truncados, con comprobación de desbordamientos (perfil de desarrollo), sin pánicos y sin muestras no
    finitas.
  - Rendimiento: `cargo run --release -p rsm-codecs --example medir_codecs -- <archivo.webm> audio` demultiplexa y
    decodifica dentro del tiempo medido, como `decodeAudioData`. Con la banda sonora 5.1 de Big Buck Bunny (Wikimedia
    Commons, 634 s, 4 flujos) y cinco rondas intercaladas con Chrome en el mismo equipo cargado: mediana de 212x tiempo
    real por segundo de CPU, frente a 180x de Chrome (libopus).
  - Las tablas numéricas (`silk_tables.rs` y `celt_tables.rs`) se generan desde el texto de RFC 6716 (sección 4 y su
    implementación de referencia, que la RFC declara normativa). Son datos de la especificación; todo el código es
    propio. Llevan en su cabecera la procedencia exacta y el aviso de licencia BSD de esa implementación; están en la
    lista de datos de terceros de `docs/NORMAS.md`.
  - La prueba de conformidad imprime `SUITE codec-opus vectores N` (vector y número de canales que pasan) para
    `pruebas/minimos.txt`.
- En curso: VP9 perfil 0 (8 bits, 4:2:0) en `rsm-codecs`, escrito desde el documento de la especificación (v0.7);
  cada tabla de `vp9/tables.rs` indica la sección de la que sale. Superfotogramas (anexo B), las tres referencias
  con escalado, teselas, segmentación, adaptación de probabilidades, vectores del fotograma anterior y filtro de bucle.
  - Conformidad: los 303 vectores oficiales de VP9 perfil 0 (WebM e IVF, carpeta `RSM_VP9_VECTORES`) coinciden bit a
    bit, por MD5 de cada fotograma calculado con CNG; incluidos escalado de referencias, tamaños de 2 a 19200 píxeles y
    SVC con tres capas espaciales (como libvpx, de una supertrama se muestra el último fotograma visible). Imprime
    `SUITE codec-vp9 vectores N`.
  - Entradas hostiles: 3000 paquetes aleatorios (la mitad con cabecera de fotograma clave válida) y tres vectores con
    bits cambiados en 20 rondas, sin pánicos.
  - Rendimiento (en curso; 1080p del volcán, CPU por fotograma, mínimo de varias pasadas intercaladas fijadas a un
    núcleo P con el equipo cargado por otros agentes): de 89 ms en la versión directa de la especificación a unos
    7,5 ms con el trabajo anterior y a unos 6,7 ms ahora (7,76 → 6,72 en la misma tanda; las medianas, 9,4 → 7,2).
    Chrome gasta 5 ms. Lo que hay:
    - Transformadas 1D en línea recta (`vp9/txfm.rs`) y su versión AVX2 de ocho columnas (`dsp/txfm_x8.rs`),
      generadas ejecutando simbólicamente el proceso de la especificación (en 32 bits es idéntico porque 8.7.2 limita
      los valores a 16 bits; lo prueba una comparación con la escalar). El caso de solo DC y la suma del residuo al
      destino van en SIMD (`dsp/kernels.rs`).
    - Predicción inter (`dsp/mc.rs`): una llamada AVX2 por bloque y referencia para el filtro horizontal, el vertical,
      los dos o la copia, sin memoria intermedia. Los bloques de 4, 8 y 16 de ancho llevan dos filas por registro
      (`[R(j) | R(j+1)]`): al entrelazarlo con el siguiente salen a la vez los pares de dos filas de salida, y cada par
      sirve a cuatro. Los de 32 y 64 van por tiras de 32 columnas con un anillo de pares. Es exacta: `pmaddubsw` por
      pares de tomas con la suma desplazada, comprobado sobre la tabla. Aislado, de 3 a 3,5 veces más rápido que antes
      (4x4: de 5,4 a 1,6 ns por muestra; 64x64: de 0,50 a 0,18). La predicción compuesta promedia con `pavgb`.
    - Filtro de bucle: en cuanto se decodifica una fila de superbloques se filtra la anterior, con las muestras aún en
      caché (la intra de la fila siguiente necesita la última fila sin filtrar, por eso va una por detrás). Lo que se
      filtra sale de una tabla por bloque de 8x8 del plano: una consulta decide el borde del bloque y el interior de
      4 muestras. El núcleo (`dsp/lf16.rs`) hace dos tramos de 8 por llamada en carriles de 8 bits, cada tramo con sus
      umbrales y su tamaño. Es exacto: las decisiones y el filtro estrecho caben en aritmética saturada de 8 bits, y
      la cabecera del archivo explica por qué. Los bordes verticales de una tira de 16 filas se trasponen una sola vez
      cuando hay muchos.
    - Análisis: tablas de vecinos de coeficientes, probabilidades de Pareto completas precalculadas, decodificador
      booleano que lee de 8 en 8 bytes. Se reutilizan los fotogramas y la información de modo (la del fotograma
      anterior se intercambia, no se copia).
    - Perfil del estado actual (muestreo con nombres y líneas): análisis de símbolos ~25 % (coeficientes ~11 %,
      vectores candidatos ~6 %), filtro de bucle ~25 % (núcleos ~15 %, decisiones ~7 %), predicción inter ~25 %
      (filtros ~18 %), reconstrucción ~6 %, resto (reservas, copia de bordes) ~5 %. La diferencia con Chrome
      (~1,7 ms) se reparte entre análisis y filtro; la interpolación ya no es lo que más pesa.
- Pendiente: optimizar VP9, VP8, Vorbis, integración en el perfil estricto y ruta DXVA.
