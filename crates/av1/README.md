# rsm-av1

Decodificador de AV1 para imagenes fijas (AVIF), escrito desde la especificacion de AOMedia
(AV1 Bitstream & Decoding Process Specification). Escalar y sin `unsafe` (`#![forbid(unsafe_code)]`).

Decodifica la trama intra que se muestra: OBU, cabeceras de secuencia y de trama, teselas, decodificador
de simbolos con CDF adaptativas, prediccion intra (direccional con filtro y realce de bordes, DC, suave,
Paeth, filtro recursivo, paleta y croma desde luma), coeficientes, cuantizacion por segmento y delta,
matrices de cuantizacion, transformadas inversas (DCT de 4 a 64, ADST, identidad y WHT sin perdidas),
desbloqueo, CDEF y restauracion (Wiener y autoguiada), copia intra de bloques (intrabc: pila de vectores,
arbol de transformadas y tipos inter, prediccion bilineal). 8, 10 y 12 bits; 4:2:0, 4:2:2, 4:4:4 y
monocromo.

## Memoria
Una sola trama: CDEF filtra en su sitio por filas de superbloques de 64 (lee de una copia de la fila y dos
de margen) y la restauracion por franjas (lee de una copia de la franja y de las filas desbloqueadas de
sus bordes, guardadas antes de CDEF). La salida reutiliza los planos. `work_bytes` lo cuenta segun el
formato: en 4:2:0, 3 B por pixel de planos (`u16`, 1,5 muestras por pixel) mas 1 B por pixel de datos
por bloque y poco mas; una foto de 4000x3000 en 4:2:0 pide unos 56 MB.

## Dependencias permitidas
Ninguna.

## Interfaz publica
`decode_still(config, datos, limits) -> Frame` (planos `u16` sin margen), `probe(config, datos)` (solo
cabeceras), `work_bytes(ancho, alto, mono, sub_x, sub_y)`, `Frame`, `Color`, `Limits`, `Error`.

## No soportado
Devuelven `Error::Unsupported`: superresolucion, varias capas espaciales y tramas inter u ocultas. Un
vector intrabc que no cumple `is_mv_valid` (fuera de la tesela o dentro del retardo) es `Corrupt`. El grano de
pelicula se lee y no se sintetiza (la imagen sale sin grano).

## Invariantes de seguridad
- El tamano de la trama se compara con `Limits` (pixeles, lado, memoria de trabajo con `work_bytes` y, si se da, el
  tamano exacto que declara el contenedor) y con el maximo de la secuencia antes de reservar nada.
- Una tesela que se acaba se rellena con ceros, como manda la especificacion, y si se lee de mas se
  devuelve `Truncated`; ningun valor del flujo indexa fuera de las tablas ni de los planos.
- `leb128` y los tamanos de tesela se comprueban contra los datos que quedan.

## Datos de terceros
`src/tables*.rs` son tablas numericas de la especificacion (CDF iniciales, cuantizadores, ordenes de
barrido, nucleos de filtros), excepcion aprobada en `docs/NORMAS.md`. Se generaron con un script desde el
texto de la especificacion.

## Como probarlo
`cargo test -p rsm-av1`: piezas sueltas (lector de bits, decodificador de simbolos, transformadas),
cabeceras validas con teselas al azar y flujos mutados (sin panicos). Vectores externos: con
`RSM_AV1_VECTORES=<dir>` se decodifica la primera trama de cada `.ivf` del directorio y se compara con su
`.md5` (los vectores de libaom `av1-1-b8-*`, que se descargan aparte y no entran en el repositorio).

## Archivos clave
`src/lib.rs` (OBU y teselas), `src/obu.rs` (cabeceras), `src/decode.rs` (sintaxis de bloques),
`src/residual.rs` (coeficientes), `src/predict.rs`, `src/transform.rs`, `src/filter.rs`, `src/symbol.rs`.
