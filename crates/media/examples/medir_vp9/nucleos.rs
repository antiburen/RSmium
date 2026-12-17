//! Nucleos de VP9 en Rust seguro: transformada inversa 8x8 (DCT) y convolucion de 8 tomas de la
//! prediccion de movimiento, en version escalar (como el C de referencia) y en version pensada
//! para que el compilador vectorice (carriles fijos, sin dependencias entre carriles).

pub const COSPI_4: i32 = 16069;
pub const COSPI_8: i32 = 15137;
pub const COSPI_12: i32 = 13623;
pub const COSPI_16: i32 = 11585;
pub const COSPI_20: i32 = 9102;
pub const COSPI_24: i32 = 6270;
pub const COSPI_28: i32 = 3196;

#[inline(always)]
fn round14(x: i32) -> i32 {
    (x + (1 << 13)) >> 14
}

#[inline(always)]
fn clip_add(d: u8, r: i32) -> u8 {
    (i32::from(d) + r).clamp(0, 255) as u8
}

/// DCT inversa de 8 puntos, escalar.
#[inline(always)]
fn idct8(i: &[i32; 8]) -> [i32; 8] {
    let s4 = round14(i[1] * COSPI_28 - i[7] * COSPI_4);
    let s7 = round14(i[1] * COSPI_4 + i[7] * COSPI_28);
    let s5 = round14(i[5] * COSPI_12 - i[3] * COSPI_20);
    let s6 = round14(i[5] * COSPI_20 + i[3] * COSPI_12);
    let t0 = round14((i[0] + i[4]) * COSPI_16);
    let t1 = round14((i[0] - i[4]) * COSPI_16);
    let t2 = round14(i[2] * COSPI_24 - i[6] * COSPI_8);
    let t3 = round14(i[2] * COSPI_8 + i[6] * COSPI_24);
    let (t4, t5, t6, t7) = (s4 + s5, s4 - s5, s7 - s6, s6 + s7);
    let (u0, u1, u2, u3) = (t0 + t3, t1 + t2, t1 - t2, t0 - t3);
    let u5 = round14((t6 - t5) * COSPI_16);
    let u6 = round14((t5 + t6) * COSPI_16);
    [u0 + t7, u1 + u6, u2 + u5, u3 + t4, u3 - t4, u2 - u5, u1 - u6, u0 - t7]
}

/// `vpx_idct8x8_64_add_c`: filas, columnas, redondeo de 5 bits y suma al destino.
pub fn idct8x8_add_scalar(coef: &[i16; 64], dst: &mut [u8], stride: usize) {
    let mut mid = [[0i32; 8]; 8];
    for r in 0..8 {
        let row: [i32; 8] = std::array::from_fn(|k| i32::from(coef[r * 8 + k]));
        mid[r] = idct8(&row);
    }
    for c in 0..8 {
        let col: [i32; 8] = std::array::from_fn(|k| mid[k][c]);
        let out = idct8(&col);
        for r in 0..8 {
            let p = &mut dst[r * stride + c];
            *p = clip_add(*p, (out[r] + 16) >> 5);
        }
    }
}

type L = [i32; 8];

#[inline(always)]
fn map2(a: &L, b: &L, f: impl Fn(i32, i32) -> i32) -> L {
    std::array::from_fn(|k| f(a[k], b[k]))
}

/// La misma DCT sobre 8 vectores: el carril k es la fila (o columna) k.
#[inline(always)]
fn idct8_lanes(i: &[L; 8]) -> [L; 8] {
    let s4 = map2(&i[1], &i[7], |a, b| round14(a * COSPI_28 - b * COSPI_4));
    let s7 = map2(&i[1], &i[7], |a, b| round14(a * COSPI_4 + b * COSPI_28));
    let s5 = map2(&i[5], &i[3], |a, b| round14(a * COSPI_12 - b * COSPI_20));
    let s6 = map2(&i[5], &i[3], |a, b| round14(a * COSPI_20 + b * COSPI_12));
    let t0 = map2(&i[0], &i[4], |a, b| round14((a + b) * COSPI_16));
    let t1 = map2(&i[0], &i[4], |a, b| round14((a - b) * COSPI_16));
    let t2 = map2(&i[2], &i[6], |a, b| round14(a * COSPI_24 - b * COSPI_8));
    let t3 = map2(&i[2], &i[6], |a, b| round14(a * COSPI_8 + b * COSPI_24));
    let t4 = map2(&s4, &s5, |a, b| a + b);
    let t5 = map2(&s4, &s5, |a, b| a - b);
    let t6 = map2(&s7, &s6, |a, b| a - b);
    let t7 = map2(&s6, &s7, |a, b| a + b);
    let u0 = map2(&t0, &t3, |a, b| a + b);
    let u1 = map2(&t1, &t2, |a, b| a + b);
    let u2 = map2(&t1, &t2, |a, b| a - b);
    let u3 = map2(&t0, &t3, |a, b| a - b);
    let u5 = map2(&t6, &t5, |a, b| round14((a - b) * COSPI_16));
    let u6 = map2(&t5, &t6, |a, b| round14((a + b) * COSPI_16));
    [
        map2(&u0, &t7, |a, b| a + b),
        map2(&u1, &u6, |a, b| a + b),
        map2(&u2, &u5, |a, b| a + b),
        map2(&u3, &t4, |a, b| a + b),
        map2(&u3, &t4, |a, b| a - b),
        map2(&u2, &u5, |a, b| a - b),
        map2(&u1, &u6, |a, b| a - b),
        map2(&u0, &t7, |a, b| a - b),
    ]
}

/// Version para autovectorizar: los 8 carriles de cada operacion son independientes.
#[inline(always)]
pub fn idct8x8_add_lanes(coef: &[i16; 64], dst: &mut [u8], stride: usize) {
    // Pasada de filas: el vector k lleva el coeficiente k de cada fila (traspuesta al cargar).
    let v: [L; 8] = std::array::from_fn(|k| std::array::from_fn(|r| i32::from(coef[r * 8 + k])));
    let rows = idct8_lanes(&v); // rows[k][r] = salida k de la fila r = mid[r][k]
    // Pasada de columnas: el vector k lleva mid[k][c] para cada columna c.
    let w: [L; 8] = std::array::from_fn(|k| std::array::from_fn(|c| rows[c][k]));
    let cols = idct8_lanes(&w); // cols[r][c]
    for r in 0..8 {
        let line = &mut dst[r * stride..r * stride + 8];
        for c in 0..8 {
            line[c] = clip_add(line[c], (cols[r][c] + 16) >> 5);
        }
    }
}

/// Filtros de 8 tomas «regular» de VP9 (posiciones de 1/16 de pixel).
pub const FILTERS: [[i16; 8]; 16] = [
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 1, -5, 126, 8, -3, 1, 0],
    [-1, 3, -10, 122, 18, -6, 2, 0],
    [-1, 4, -13, 118, 27, -9, 3, -1],
    [-1, 4, -16, 112, 37, -11, 4, -1],
    [-1, 5, -18, 105, 48, -14, 4, -1],
    [-1, 5, -19, 97, 58, -16, 5, -1],
    [-1, 6, -19, 88, 68, -18, 5, -1],
    [-1, 6, -19, 78, 78, -19, 6, -1],
    [-1, 5, -18, 68, 88, -19, 6, -1],
    [-1, 5, -16, 58, 97, -19, 5, -1],
    [-1, 4, -14, 48, 105, -18, 5, -1],
    [-1, 4, -11, 37, 112, -16, 4, -1],
    [-1, 3, -9, 27, 118, -13, 4, -1],
    [0, 2, -6, 18, 122, -10, 3, -1],
    [0, 1, -3, 8, 126, -5, 1, 0],
];

#[inline(always)]
fn round7(x: i32) -> u8 {
    ((x + 64) >> 7).clamp(0, 255) as u8
}

#[allow(clippy::too_many_arguments)] // la firma de `vpx_convolve8_c`
/// `vpx_convolve8_c`: primero horizontal a un intermedio de `h + 7` filas, luego vertical.
/// `src` empieza 3 filas y 3 columnas antes del bloque.
pub fn convolve8_scalar(src: &[u8], ss: usize, dst: &mut [u8], ds: usize, w: usize, h: usize, fx: &[i16; 8], fy: &[i16; 8]) {
    let mut tmp = [0u8; 64 * 71];
    for y in 0..h + 7 {
        for x in 0..w {
            let mut s = 0i32;
            for k in 0..8 {
                s += i32::from(src[y * ss + x + k]) * i32::from(fx[k]);
            }
            tmp[y * 64 + x] = round7(s);
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut s = 0i32;
            for k in 0..8 {
                s += i32::from(tmp[(y + k) * 64 + x]) * i32::from(fy[k]);
            }
            dst[y * ds + x] = round7(s);
        }
    }
}

/// La misma convolucion con anchura fija `W` y filas enteras por iteracion, para que el
/// compilador vectorice a lo ancho de la fila.
#[inline(always)]
pub fn convolve8_lanes<const W: usize>(src: &[u8], ss: usize, dst: &mut [u8], ds: usize, h: usize, fx: &[i16; 8], fy: &[i16; 8]) {
    let mut tmp = [[0u8; W]; 71];
    for y in 0..h + 7 {
        let row = &src[y * ss..y * ss + W + 7];
        let mut acc = [0i32; W];
        for k in 0..8 {
            let f = i32::from(fx[k]);
            let part: &[u8; W] = row[k..k + W].try_into().unwrap();
            for x in 0..W {
                acc[x] += i32::from(part[x]) * f;
            }
        }
        for x in 0..W {
            tmp[y][x] = round7(acc[x]);
        }
    }
    for y in 0..h {
        let mut acc = [0i32; W];
        for k in 0..8 {
            let f = i32::from(fy[k]);
            let r = &tmp[y + k];
            for x in 0..W {
                acc[x] += i32::from(r[x]) * f;
            }
        }
        let out = &mut dst[y * ds..y * ds + W];
        for x in 0..W {
            out[x] = round7(acc[x]);
        }
    }
}

/// Variante de carriles de 16 bits: los productos u8 x i8 caben en i16 y las sumas se hacen
/// saturando en el orden de libvpx (asi es exacta para los filtros de VP9).
#[inline(always)]
pub fn convolve8_lanes16<const W: usize>(src: &[u8], ss: usize, dst: &mut [u8], ds: usize, h: usize, fx: &[i16; 8], fy: &[i16; 8]) {
    #[inline(always)]
    #[allow(clippy::needless_range_loop)] // indice comun a las ocho filas
    fn pass<const W: usize>(rows: [&[u8; W]; 8], f: &[i16; 8], out: &mut [u8; W]) {
        let p = |k: usize, x: usize| i16::from(rows[k][x]) * f[k];
        for x in 0..W {
            let a = (p(0, x) + p(1, x)).saturating_add(p(6, x) + p(7, x));
            let (b, c) = (p(2, x) + p(3, x), p(4, x) + p(5, x));
            let s = a.saturating_add(b.min(c)).saturating_add(b.max(c));
            out[x] = ((i32::from(s) + 64) >> 7).clamp(0, 255) as u8;
        }
    }
    let mut tmp = [[0u8; W]; 71];
    for y in 0..h + 7 {
        let row = &src[y * ss..y * ss + W + 7];
        let rows: [&[u8; W]; 8] = std::array::from_fn(|k| row[k..k + W].try_into().unwrap());
        pass(rows, fx, &mut tmp[y]);
    }
    for y in 0..h {
        let rows: [&[u8; W]; 8] = std::array::from_fn(|k| &tmp[y + k]);
        let out: &mut [u8; W] = (&mut dst[y * ds..y * ds + W]).try_into().unwrap();
        pass(rows, fy, out);
    }
}

type W16 = [i16; 8];

/// round14(a * c0 + b * c1) por carril, con entradas y salida de 16 bits: el patron que el
/// compilador puede convertir en `pmaddwd`.
#[inline(always)]
fn mul2_16(a: &W16, b: &W16, c0: i32, c1: i32) -> W16 {
    std::array::from_fn(|k| round14(i32::from(a[k]) * c0 + i32::from(b[k]) * c1) as i16)
}
#[inline(always)]
fn add16(a: &W16, b: &W16) -> W16 {
    std::array::from_fn(|k| a[k].wrapping_add(b[k]))
}
#[inline(always)]
fn sub16(a: &W16, b: &W16) -> W16 {
    std::array::from_fn(|k| a[k].wrapping_sub(b[k]))
}

#[inline(always)]
fn idct8_lanes16(i: &[W16; 8]) -> [W16; 8] {
    let s4 = mul2_16(&i[1], &i[7], COSPI_28, -COSPI_4);
    let s7 = mul2_16(&i[1], &i[7], COSPI_4, COSPI_28);
    let s5 = mul2_16(&i[5], &i[3], COSPI_12, -COSPI_20);
    let s6 = mul2_16(&i[5], &i[3], COSPI_20, COSPI_12);
    let t0 = mul2_16(&i[0], &i[4], COSPI_16, COSPI_16);
    let t1 = mul2_16(&i[0], &i[4], COSPI_16, -COSPI_16);
    let t2 = mul2_16(&i[2], &i[6], COSPI_24, -COSPI_8);
    let t3 = mul2_16(&i[2], &i[6], COSPI_8, COSPI_24);
    let (t4, t5, t6, t7) = (add16(&s4, &s5), sub16(&s4, &s5), sub16(&s7, &s6), add16(&s6, &s7));
    let (u0, u1, u2, u3) = (add16(&t0, &t3), add16(&t1, &t2), sub16(&t1, &t2), sub16(&t0, &t3));
    let u5 = mul2_16(&t6, &t5, COSPI_16, -COSPI_16);
    let u6 = mul2_16(&t5, &t6, COSPI_16, COSPI_16);
    [add16(&u0, &t7), add16(&u1, &u6), add16(&u2, &u5), add16(&u3, &t4), sub16(&u3, &t4), sub16(&u2, &u5), sub16(&u1, &u6), sub16(&u0, &t7)]
}

#[inline(always)]
fn transpose16(m: &[W16; 8]) -> [W16; 8] {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c][r]))
}

/// Como `idct8x8_add_lanes`, con carriles de 16 bits (8 por registro SSE, 16 por AVX2).
#[inline(always)]
pub fn idct8x8_add_lanes16(coef: &[i16; 64], dst: &mut [u8], stride: usize) {
    let rows: [W16; 8] = std::array::from_fn(|r| coef[r * 8..r * 8 + 8].try_into().unwrap());
    let mid = idct8_lanes16(&transpose16(&rows));
    let out = idct8_lanes16(&transpose16(&mid));
    for r in 0..8 {
        let line = &mut dst[r * stride..r * stride + 8];
        for c in 0..8 {
            line[c] = clip_add(line[c], (i32::from(out[r][c]) + 16) >> 5);
        }
    }
}
