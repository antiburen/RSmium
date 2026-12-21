//! Prediccion inter con AVX2 (8.5.2.4): filtro de 8 tomas horizontal, vertical o los dos en una
//! sola llamada por bloque, sin memoria intermedia. Mismo resultado que `vp9::recon::conv_*_scalar`.
//!
//! Las sumas y el redondeo son los de `kernels.rs` (`pmaddubsw` por pares de tomas, suma envuelta
//! con desplazamiento de 16384). Lo que cambia es como se colocan las filas para que el filtro
//! vertical no necesite barajar cada fila cuatro veces:
//!
//! - Bloques de 4 y 8 de ancho y de 16: cada registro lleva dos filas seguidas, `[R(j) | R(j+1)]`,
//!   una por mitad de 128 bits. Entrelazar `[R(j) | R(j+1)]` con `[R(j+1) | R(j+2)]` da a la vez los
//!   pares de la fila de salida `j` (mitad baja) y los de la `j + 1` (mitad alta), y cada par sirve
//!   a cuatro filas de salida.
//! - Bloques de 32 y 64: tiras de 32 columnas; los pares de dos filas se calculan una vez y los
//!   usan las cuatro filas de salida que los necesitan.
//!
//! `M` dice que filtros se aplican: [`H`], [`V`] o los dos. `src` empieza en la primera muestra que
//! lee el filtro: 3 filas encima con [`V`] y 3 columnas a la izquierda con [`H`]. Cada funcion
//! devuelve `false` si algo no cabe en los slices; entonces no ha escrito nada que el camino
//! escalar no vaya a repetir igual.

// Los nucleos reciben bloque, pasos y parametros sueltos, como las funciones escalares.
#![allow(clippy::too_many_arguments)]

use super::kernels::PAIRS;

/// `PAIRS` como bytes con signo, para cargarlos como las tomas.
const PAIRS_I8: [[i8; 16]; 4] = {
    let mut m = [[0i8; 16]; 4];
    let mut p = 0;
    while p < 4 {
        let mut i = 0;
        while i < 16 {
            m[p][i] = PAIRS[p][i] as i8;
            i += 1;
        }
        p += 1;
    }
    m
};
use rsm_arch::simd::{self, chunk, chunk_mut};
use std::arch::x86_64::*;

/// Filtro horizontal.
pub const H: u8 = 1;
/// Filtro vertical.
pub const V: u8 = 2;

/// Las cuatro parejas de tomas en los dos carriles de 128 bits.
macro_rules! taps256 {
    ($t:expr) => {{
        let t: &[[i8; 16]; 4] = $t;
        [
            _mm256_broadcastsi128_si256(simd::load128(&t[0])),
            _mm256_broadcastsi128_si256(simd::load128(&t[1])),
            _mm256_broadcastsi128_si256(simd::load128(&t[2])),
            _mm256_broadcastsi128_si256(simd::load128(&t[3])),
        ]
    }};
}

/// Suma envuelta del filtro horizontal: en cada carril de 128 bits, las 8 salidas de las 16
/// muestras que tiene (`x[c..c + 8]` para `c` de 0 a 7).
macro_rules! hsum {
    ($x:expr, $m:expr, $t:expr) => {{
        let x = $x;
        let (m, t): (&[__m256i; 4], &[__m256i; 4]) = (&$m, &$t);
        let a = _mm256_add_epi16(_mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m[0]), t[0]), _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m[1]), t[1]));
        let b = _mm256_add_epi16(_mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m[2]), t[2]), _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m[3]), t[3]));
        _mm256_add_epi16(a, b)
    }};
}

/// Suma envuelta del filtro vertical sobre cuatro pares de filas ya entrelazados.
macro_rules! vsum {
    ($p0:expr, $p1:expr, $p2:expr, $p3:expr, $t:expr) => {{
        let t: &[__m256i; 4] = &$t;
        let a = _mm256_add_epi16(_mm256_maddubs_epi16($p0, t[0]), _mm256_maddubs_epi16($p1, t[1]));
        let b = _mm256_add_epi16(_mm256_maddubs_epi16($p2, t[2]), _mm256_maddubs_epi16($p3, t[3]));
        _mm256_add_epi16(a, b)
    }};
}

/// Redondeo de las sumas envueltas: valores de 16 bits que `packus` deja en 0..=255.
macro_rules! fin {
    ($sum:expr) => {{
        let u = _mm256_add_epi16($sum, _mm256_set1_epi16(16384));
        let r = _mm256_srli_epi16(_mm256_adds_epu16(u, _mm256_set1_epi16(64)), 7);
        _mm256_sub_epi16(r, _mm256_set1_epi16(128))
    }};
}

/// Dos registros de 128 bits en uno de 256 (`a` abajo).
macro_rules! join {
    ($a:expr, $b:expr) => {
        _mm256_inserti128_si256(_mm256_castsi128_si256($a), $b, 1)
    };
}

/// Guarda los 4 u 8 bytes bajos de `v` en `d[at..]`; `false` si no caben.
macro_rules! store_w {
    ($d:expr, $at:expr, $w:expr, $v:expr) => {{
        let v: __m128i = $v;
        if $w == 8 {
            match chunk_mut::<u8, 8>($d, $at) {
                Some(d) => {
                    simd::store64(d, v);
                    true
                }
                None => false,
            }
        } else {
            match chunk_mut::<u8, 4>($d, $at) {
                Some(d) => {
                    *d = _mm_cvtsi128_si32(v).to_le_bytes();
                    true
                }
                None => false,
            }
        }
    }};
}

/// Filas que hace falta leer: las del bloque y, con filtro vertical, 7 mas.
const fn rows_needed(m: u8, h: usize) -> usize {
    if m & V != 0 { h + 7 } else { h }
}

rsm_arch::simd_fn! {
    /// Bloques de 4 u 8 de ancho y `h` par hasta 16.
    pub fn mc_w8<const M: u8>(Avx2; src: &[u8], ss: usize, dst: &mut [u8], ds: usize, w: usize, h: usize, tx: &[[i8; 16]; 4], ty: &[[i8; 16]; 4]) -> bool {
        if !(w == 4 || w == 8) || h == 0 || !h.is_multiple_of(2) || h > 16 {
            return false;
        }
        let n = rows_needed(M, h);
        // `e[i] = [R(2i) | R(2i + 1)]`, cada fila en los 8 bytes bajos de su mitad. La ultima
        // fila impar puede no existir: se repite la anterior (solo llega a una mitad sin uso).
        let mut e = [_mm256_setzero_si256(); 12];
        let ne = n.div_ceil(2);
        let mv = taps256!(&PAIRS_I8);
        let th = taps256!(tx);
        for i in 0..ne {
            let (a, b) = (2 * i * ss, (2 * i + 1).min(n - 1) * ss);
            e[i] = if M & H != 0 {
                let (Some(ra), Some(rb)) = (chunk::<u8, 16>(src, a), chunk::<u8, 16>(src, b)) else { return false };
                let s = fin!(hsum!(join!(simd::load128(ra), simd::load128(rb)), mv, th));
                _mm256_packus_epi16(s, s)
            } else {
                let (Some(ra), Some(rb)) = (chunk::<u8, 8>(src, a), chunk::<u8, 8>(src, b)) else { return false };
                join!(simd::load64(ra), simd::load64(rb))
            };
        }
        if (h - 1) * ds + w > dst.len() {
            return false;
        }
        if M & V == 0 {
            for i in 0..h / 2 {
                let (r, q) = (2 * i, e[i]);
                if !store_w!(dst, r * ds, w, _mm256_castsi256_si128(q)) || !store_w!(dst, (r + 1) * ds, w, _mm256_extracti128_si256(q, 1)) {
                    return false;
                }
            }
            return true;
        }
        // `u[i]`: pares de R(2i) y R(2i + 1) abajo, de R(2i + 1) y R(2i + 2) arriba.
        let mut u = [_mm256_setzero_si256(); 11];
        for i in 0..h / 2 + 3 {
            let odd = _mm256_permute2x128_si256(e[i], e[i + 1], 0x21);
            u[i] = _mm256_unpacklo_epi8(e[i], odd);
        }
        let tv = taps256!(ty);
        for i in 0..h / 2 {
            let r = 2 * i;
            let s = fin!(vsum!(u[i], u[i + 1], u[i + 2], u[i + 3], tv));
            let q = _mm256_packus_epi16(s, s);
            if !store_w!(dst, r * ds, w, _mm256_castsi256_si128(q)) || !store_w!(dst, (r + 1) * ds, w, _mm256_extracti128_si256(q, 1)) {
                return false;
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Bloques de 16 de ancho y `h` par hasta 32.
    pub fn mc_w16<const M: u8>(Avx2; src: &[u8], ss: usize, dst: &mut [u8], ds: usize, h: usize, tx: &[[i8; 16]; 4], ty: &[[i8; 16]; 4]) -> bool {
        if h == 0 || !h.is_multiple_of(2) || h > 32 || (h - 1) * ds + 16 > dst.len() {
            return false;
        }
        let n = rows_needed(M, h);
        let mv = taps256!(&PAIRS_I8);
        let th = taps256!(tx);
        // `E(i) = [R(2i) | R(2i + 1)]` con las 16 muestras de cada fila; la ultima fila impar
        // puede no existir y se repite la anterior (solo llega a una mitad sin uso).
        macro_rules! e {
            ($i:expr) => {{
                let i: usize = $i;
                let (a, b) = (2 * i * ss, (2 * i + 1).min(n - 1) * ss);
                if M & H != 0 {
                    match (chunk::<u8, 16>(src, a), chunk::<u8, 16>(src, a + 8), chunk::<u8, 16>(src, b), chunk::<u8, 16>(src, b + 8)) {
                        (Some(a0), Some(a8), Some(b0), Some(b8)) => {
                            let lo = fin!(hsum!(join!(simd::load128(a0), simd::load128(b0)), mv, th));
                            let hi = fin!(hsum!(join!(simd::load128(a8), simd::load128(b8)), mv, th));
                            Some(_mm256_packus_epi16(lo, hi))
                        }
                        _ => None,
                    }
                } else {
                    match (chunk::<u8, 16>(src, a), chunk::<u8, 16>(src, b)) {
                        (Some(ra), Some(rb)) => Some(join!(simd::load128(ra), simd::load128(rb))),
                        _ => None,
                    }
                }
            }};
        }
        // Guarda las filas `r` y `r + 1` (mitades de `q`).
        macro_rules! put {
            ($r:expr, $q:expr) => {{
                let (r, q): (usize, __m256i) = ($r, $q);
                match chunk_mut::<u8, 16>(dst, r * ds) {
                    Some(d) => {
                        simd::store128(d, _mm256_castsi256_si128(q));
                        match chunk_mut::<u8, 16>(dst, (r + 1) * ds) {
                            Some(d) => {
                                simd::store128(d, _mm256_extracti128_si256(q, 1));
                                true
                            }
                            None => false,
                        }
                    }
                    None => false,
                }
            }};
        }
        if M & V == 0 {
            for i in 0..h / 2 {
                let Some(q) = e!(i) else { return false };
                if !put!(2 * i, q) {
                    return false;
                }
            }
            return true;
        }
        // `U(i)`: pares de R(2i) y R(2i + 1) abajo y de R(2i + 1) y R(2i + 2) arriba, columnas
        // 0-7 en `ul` y 8-15 en `uh`; anillo de cuatro.
        let z = _mm256_setzero_si256();
        let (mut ul, mut uh) = ([z; 4], [z; 4]);
        let Some(mut cur) = e!(0) else { return false };
        for i in 0..3 {
            let Some(next) = e!(i + 1) else { return false };
            let odd = _mm256_permute2x128_si256(cur, next, 0x21);
            ul[i] = _mm256_unpacklo_epi8(cur, odd);
            uh[i] = _mm256_unpackhi_epi8(cur, odd);
            cur = next;
        }
        let tv = taps256!(ty);
        for i in 0..h / 2 {
            let Some(next) = e!(i + 4) else { return false };
            let odd = _mm256_permute2x128_si256(cur, next, 0x21);
            ul[(i + 3) & 3] = _mm256_unpacklo_epi8(cur, odd);
            uh[(i + 3) & 3] = _mm256_unpackhi_epi8(cur, odd);
            cur = next;
            let lo = fin!(vsum!(ul[i & 3], ul[(i + 1) & 3], ul[(i + 2) & 3], ul[(i + 3) & 3], tv));
            let hi = fin!(vsum!(uh[i & 3], uh[(i + 1) & 3], uh[(i + 2) & 3], uh[(i + 3) & 3], tv));
            if !put!(2 * i, _mm256_packus_epi16(lo, hi)) {
                return false;
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Bloques de ancho multiplo de 32 (hasta 64) y `h` hasta 64, por tiras de 32 columnas.
    pub fn mc_w32<const M: u8>(Avx2; src: &[u8], ss: usize, dst: &mut [u8], ds: usize, w: usize, h: usize, tx: &[[i8; 16]; 4], ty: &[[i8; 16]; 4]) -> bool {
        if w == 0 || !w.is_multiple_of(32) || w > 64 || h == 0 || h > 64 {
            return false;
        }
        if (h - 1) * ds + w > dst.len() {
            return false;
        }
        let mv = taps256!(&PAIRS_I8);
        let th = taps256!(tx);
        let tv = taps256!(ty);
        // Fila `j` de la tira que empieza en la columna `c`, ya filtrada en horizontal si toca.
        macro_rules! row {
            ($j:expr, $c:expr) => {{
                let o = $j * ss + $c;
                if M & H != 0 {
                    match (chunk::<u8, 16>(src, o), chunk::<u8, 16>(src, o + 16), chunk::<u8, 16>(src, o + 8), chunk::<u8, 16>(src, o + 24)) {
                        (Some(a), Some(b), Some(c8), Some(d)) => {
                            let lo = fin!(hsum!(join!(simd::load128(a), simd::load128(b)), mv, th));
                            let hi = fin!(hsum!(join!(simd::load128(c8), simd::load128(d)), mv, th));
                            Some(_mm256_packus_epi16(lo, hi))
                        }
                        _ => None,
                    }
                } else {
                    match chunk::<u8, 32>(src, o) {
                        Some(a) => Some(simd::load256(a)),
                        None => None,
                    }
                }
            }};
        }
        for strip in 0..w / 32 {
            let c = 32 * strip;
            if M & V == 0 {
                for r in 0..h {
                    let (Some(v), Some(d)) = (row!(r, c), chunk_mut::<u8, 32>(dst, r * ds + c)) else { return false };
                    simd::store256(d, v);
                }
                continue;
            }
            // Pares de filas `j` y `j + 1` (columnas 0-7 y 16-23 en `pl`, 8-15 y 24-31 en `ph`),
            // en un anillo de ocho: la fila de salida `r` usa los pares `r`, `r + 2`, `r + 4` y
            // `r + 6`.
            let z = _mm256_setzero_si256();
            let (mut pl, mut ph) = ([z; 8], [z; 8]);
            let Some(mut prev) = row!(0, c) else { return false };
            for j in 0..6 {
                let Some(next) = row!(j + 1, c) else { return false };
                pl[j] = _mm256_unpacklo_epi8(prev, next);
                ph[j] = _mm256_unpackhi_epi8(prev, next);
                prev = next;
            }
            for r in 0..h {
                let Some(next) = row!(r + 7, c) else { return false };
                pl[(r + 6) & 7] = _mm256_unpacklo_epi8(prev, next);
                ph[(r + 6) & 7] = _mm256_unpackhi_epi8(prev, next);
                prev = next;
                let lo = fin!(vsum!(pl[r & 7], pl[(r + 2) & 7], pl[(r + 4) & 7], pl[(r + 6) & 7], tv));
                let hi = fin!(vsum!(ph[r & 7], ph[(r + 2) & 7], ph[(r + 4) & 7], ph[(r + 6) & 7], tv));
                let Some(d) = chunk_mut::<u8, 32>(dst, r * ds + c) else { return false };
                simd::store256(d, _mm256_packus_epi16(lo, hi));
            }
        }
        true
    }
}

/// Lee 4 bytes en la parte baja de un registro.
macro_rules! load4 {
    ($s:expr) => {{
        let s: &[u8; 4] = $s;
        _mm_cvtsi32_si128(i32::from_le_bytes(*s))
    }};
}

rsm_arch::simd_fn! {
    /// Prediccion compuesta: `dst = (dst + src + 1) >> 1` en un bloque de `w` (4 a 64) por `h`;
    /// `src` va seguido, con paso `w`. Comprueba los tamanos antes de escribir nada.
    pub fn avg(Avx2; dst: &mut [u8], ds: usize, src: &[u8], w: usize, h: usize) -> bool {
        if !matches!(w, 4 | 8 | 16 | 32 | 64) || h == 0 || (h - 1) * ds + w > dst.len() || h * w > src.len() {
            return false;
        }
        for r in 0..h {
            let (d, s) = (r * ds, r * w);
            if w >= 16 {
                for k in 0..w / 16 {
                    let c = 16 * k;
                    let (Some(a), Some(b)) = (chunk::<u8, 16>(src, s + c), chunk_mut::<u8, 16>(dst, d + c)) else { return false };
                    simd::store128(b, _mm_avg_epu8(simd::load128(b), simd::load128(a)));
                }
            } else if w == 8 {
                let (Some(a), Some(b)) = (chunk::<u8, 8>(src, s), chunk_mut::<u8, 8>(dst, d)) else { return false };
                simd::store64(b, _mm_avg_epu8(simd::load64(b), simd::load64(a)));
            } else {
                let (Some(a), Some(b)) = (chunk::<u8, 4>(src, s), chunk_mut::<u8, 4>(dst, d)) else { return false };
                *b = _mm_cvtsi128_si32(_mm_avg_epu8(load4!(b), load4!(a))).to_le_bytes();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::kernels::PAIR_TAPS;
    use crate::vp9::tables::SUBPEL_FILTERS;
    use rsm_arch::simd::Avx2;

    fn filt(k: &[i32; 8], get: impl Fn(usize) -> u8) -> u8 {
        let s: i32 = (0..8).map(|i| k[i] * i32::from(get(i))).sum();
        ((s + 64) >> 7).clamp(0, 255) as u8
    }

    /// Prediccion escalar de referencia (como `recon::conv_*_scalar`).
    fn scalar(src: &[u8], ss: usize, w: usize, h: usize, m: u8, kx: &[i32; 8], ky: &[i32; 8]) -> Vec<u8> {
        let rows = if m & V != 0 { h + 7 } else { h };
        let mid: Vec<u8> = (0..rows * w)
            .map(|i| {
                let (r, c) = (i / w, i % w);
                if m & H != 0 { filt(kx, |k| src[r * ss + c + k]) } else { src[r * ss + c] }
            })
            .collect();
        (0..h * w).map(|i| if m & V != 0 { filt(ky, |k| mid[(i / w + k) * w + i % w]) } else { mid[i] }).collect()
    }

    /// Los tres nucleos dan lo mismo que el escalar en todos los tamanos de bloque, filtros,
    /// fases y modos, y no escriben fuera del bloque.
    #[test]
    fn same_as_scalar() {
        let Some(a) = Avx2::detect() else { return };
        let mut seed = 0x2545_F491u32;
        let ss = 96;
        let src: Vec<u8> = (0..ss * 80)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // Zonas extremas para que se sature por arriba y por abajo.
                if i % 37 < 5 { [0, 255][(seed & 1) as usize] } else { seed as u8 }
            })
            .collect();
        let sizes = [(4, 4), (4, 8), (8, 4), (8, 8), (8, 16), (16, 8), (16, 16), (16, 32), (32, 16), (32, 32), (32, 64), (64, 32), (64, 64)];
        let ds = 80;
        for (n, f) in SUBPEL_FILTERS.chunks(8).enumerate() {
            let (filter, phase) = (n / 16, n % 16);
            // Fase horizontal y vertical distintas para no esconder un cruce de tomas.
            let phy = (phase * 7 + 3) % 16;
            let kx: [i32; 8] = std::array::from_fn(|i| i32::from(f[i]));
            let ky: [i32; 8] = std::array::from_fn(|i| i32::from(SUBPEL_FILTERS[filter * 128 + phy * 8 + i]));
            let (tx, ty) = (&PAIR_TAPS[filter][phase], &PAIR_TAPS[filter][phy]);
            for &(w, h) in &sizes {
                for m in [0, H, V, H | V] {
                    if (m & H != 0 && phase == 0) || (m & V != 0 && phy == 0) {
                        continue;
                    }
                    let off = (n * 5) % 9;
                    let want = scalar(&src[off..], ss, w, h, m, &kx, &ky);
                    let mut dst = vec![0xA5u8; ds * 65];
                    let ok = match (w, m) {
                        (4 | 8, 0) => mc_w8::<0>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (16, 0) => mc_w16::<0>(a, &src[off..], ss, &mut dst, ds, h, tx, ty),
                        (_, 0) => mc_w32::<0>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (4 | 8, H) => mc_w8::<H>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (4 | 8, V) => mc_w8::<V>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (4 | 8, _) => mc_w8::<3>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (16, H) => mc_w16::<H>(a, &src[off..], ss, &mut dst, ds, h, tx, ty),
                        (16, V) => mc_w16::<V>(a, &src[off..], ss, &mut dst, ds, h, tx, ty),
                        (16, _) => mc_w16::<3>(a, &src[off..], ss, &mut dst, ds, h, tx, ty),
                        (_, H) => mc_w32::<H>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        (_, V) => mc_w32::<V>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                        _ => mc_w32::<3>(a, &src[off..], ss, &mut dst, ds, w, h, tx, ty),
                    };
                    assert!(ok, "{w}x{h} modo {m}");
                    for r in 0..65 {
                        for c in 0..ds {
                            let expect = if r < h && c < w { want[r * w + c] } else { 0xA5 };
                            assert_eq!(dst[r * ds + c], expect, "{w}x{h} modo {m} filtro {filter} fases {phase},{phy} en {r},{c}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn avg_same_as_scalar() {
        let Some(a) = Avx2::detect() else { return };
        let src: Vec<u8> = (0..64 * 64).map(|i| (i * 37 + i / 64 * 11) as u8).collect();
        for &(w, h) in &[(4, 4), (4, 8), (8, 8), (16, 8), (32, 32), (64, 64)] {
            let base: Vec<u8> = (0..70 * 65).map(|i| (i * 13 + 5) as u8).collect();
            let mut want = base.clone();
            for r in 0..h {
                for c in 0..w {
                    want[r * 70 + c] = ((u16::from(base[r * 70 + c]) + u16::from(src[r * w + c]) + 1) >> 1) as u8;
                }
            }
            let mut got = base.clone();
            assert!(avg(a, &mut got, 70, &src, w, h));
            assert_eq!(got, want, "{w}x{h}");
        }
        let mut short = vec![0u8; 100];
        assert!(!avg(a, &mut short, 70, &src, 8, 3));
        assert!(short.iter().all(|&v| v == 0));
    }

    /// Sin sitio para leer o escribir, se niegan sin entrar en panico.
    #[test]
    fn short_slices_refused() {
        let Some(a) = Avx2::detect() else { return };
        let t = &PAIR_TAPS[0][5];
        let src = vec![7u8; 40 * 20];
        let mut dst = vec![0u8; 40 * 8];
        assert!(!mc_w8::<3>(a, &src, 40, &mut dst, 40, 8, 16, t, t));
        assert!(!mc_w16::<3>(a, &src[..100], 40, &mut dst, 40, 8, t, t));
        assert!(!mc_w32::<3>(a, &src, 40, &mut dst[..300], 40, 32, 8, t, t));
        assert!(!mc_w8::<3>(a, &src, 40, &mut dst, 40, 6, 4, t, t));
        assert!(!mc_w8::<H>(a, &src[..60], 40, &mut dst, 40, 8, 4, t, t));
    }
}
