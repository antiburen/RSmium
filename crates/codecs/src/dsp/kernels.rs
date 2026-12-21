//! Nucleos SIMD de VP9 sobre `rsm_arch::simd` (sin `unsafe`). Cada uno da exactamente el mismo
//! resultado que su version escalar de `vp9/recon.rs` y `vp9/lf.rs`.
//!
//! Filtro de 8 tomas con `pmaddubsw`: las tomas de las fases distintas de cero caben en `i8`
//! (de -24 a 127) y cada par de tomas por muestras de 8 bits cabe en 16 bits con signo (como
//! mucho 32385), asi que cada producto por pares es exacto. La suma de los cuatro pares puede ir
//! de -13770 a 46410: no cabe en `i16`, pero si en 16 bits sin signo con un desplazamiento de
//! 16384, asi que se suma envolviendo y se reinterpreta (lo comprueba `filter_ranges`).

// Los nucleos reciben bloque, pasos y parametros sueltos, como las funciones escalares.
#![allow(clippy::too_many_arguments)]

use crate::vp9::tables::SUBPEL_FILTERS;
use rsm_arch::simd::{self, chunk, chunk_mut};
use std::arch::x86_64::*;

/// Mascaras de `pshufb` que forman los pares `(s[c + k], s[c + k + 1])` para `c` de 0 a 7.
pub(crate) const PAIRS: [[u8; 16]; 4] = {
    let mut m = [[0u8; 16]; 4];
    let mut p = 0;
    while p < 4 {
        let mut i = 0;
        while i < 8 {
            m[p][2 * i] = (2 * p + i) as u8;
            m[p][2 * i + 1] = (2 * p + i + 1) as u8;
            i += 1;
        }
        p += 1;
    }
    m
};

/// Tomas por pares para `pmaddubsw`, repetidas en los 8 carriles (`[t0, t1, t0, t1, ...]`,
/// `[t2, t3, ...]`...), de cada filtro y fase. La fase 0 (toma central 128) no se usa.
pub static PAIR_TAPS: [[[[i8; 16]; 4]; 16]; 4] = {
    let mut out = [[[[0i8; 16]; 4]; 16]; 4];
    let mut f = 0;
    while f < 4 {
        let mut ph = 1;
        while ph < 16 {
            let mut i = 0;
            while i < 16 {
                let mut pr = 0;
                while pr < 4 {
                    out[f][ph][pr][i] = SUBPEL_FILTERS[f * 128 + ph * 8 + 2 * pr + (i & 1)] as i8;
                    pr += 1;
                }
                i += 1;
            }
            ph += 1;
        }
        f += 1;
    }
    out
};

/// Redondeo y saturacion de 8 sumas envueltas (ver la cabecera del modulo); se expande dentro
/// de las funciones con SSSE3.
macro_rules! finish {
    ($sum:expr) => {{
        let u = _mm_add_epi16($sum, _mm_set1_epi16(16384));
        let r = _mm_srli_epi16(_mm_adds_epu16(u, _mm_set1_epi16(64)), 7);
        let v = _mm_sub_epi16(r, _mm_set1_epi16(128));
        _mm_packus_epi16(v, v)
    }};
}

/// Guarda en `dst[c..]` las 8 muestras de la mitad baja de `v`, o solo las que quedan hasta
/// `w` (4 en los bloques de 4 de ancho). Vale `false` si no caben. Se expande en funciones SIMD.
macro_rules! store_part {
    ($dst:expr, $c:expr, $w:expr, $v:expr) => {{
        if $c + 8 <= $w
            && let Some(d) = chunk_mut::<u8, 8>($dst, $c)
        {
            simd::store64(d, $v);
            true
        } else {
            store_tail!($dst, $c, $w, $v)
        }
    }};
}

macro_rules! store_tail {
    ($dst:expr, $c:expr, $w:expr, $v:expr) => {{
        let mut tmp = [0u8; 8];
        simd::store64(&mut tmp, $v);
        // Los bloques miden 4 o un multiplo de 8: el resto es siempre 4.
        match chunk_mut::<u8, 4>($dst, $c) {
            Some(d) if $w - $c == 4 => {
                *d = [tmp[0], tmp[1], tmp[2], tmp[3]];
                true
            }
            _ => false,
        }
    }};
}

rsm_arch::simd_fn! {
    /// Filtro horizontal de un bloque: `dst[r][c] = filtro(src[r][c..c + 8])` para `c < w` y
    /// `r < h`. Devuelve cuantas filas ha hecho enteras (el resto queda para el escalar).
    pub fn conv_h_block(Ssse3; src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, h: usize, taps: &[[i8; 16]; 4]) -> usize {
        let tv = [simd::load128(&taps[0]), simd::load128(&taps[1]), simd::load128(&taps[2]), simd::load128(&taps[3])];
        let mv = [simd::load128(&PAIRS[0]), simd::load128(&PAIRS[1]), simd::load128(&PAIRS[2]), simd::load128(&PAIRS[3])];
        for r in 0..h {
            let mut c = 0;
            while c < w {
                let Some(s) = chunk::<u8, 16>(src, r * sstride + c) else { return r };
                let x = simd::load128(s);
                let mut sum = _mm_maddubs_epi16(_mm_shuffle_epi8(x, mv[0]), tv[0]);
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_shuffle_epi8(x, mv[1]), tv[1]));
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_shuffle_epi8(x, mv[2]), tv[2]));
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_shuffle_epi8(x, mv[3]), tv[3]));
                let Some(d) = dst.get_mut(r * dstride..) else { return r };
                if !store_part!(d, c, w, finish!(sum)) {
                    return r;
                }
                c += 8;
            }
        }
        h
    }
}

rsm_arch::simd_fn! {
    /// Filtro vertical de un bloque: `dst[r][c] = filtro(src[r][c], src[r + 1][c], ...)`. Por
    /// columnas de 8, con las 8 filas de la ventana ya cargadas. Devuelve `true` si lo ha hecho
    /// todo; si no, no ha escrito nada que el escalar no vaya a repetir igual.
    pub fn conv_v_block(Ssse3; src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, h: usize, taps: &[[i8; 16]; 4]) -> bool {
        let tv = [simd::load128(&taps[0]), simd::load128(&taps[1]), simd::load128(&taps[2]), simd::load128(&taps[3])];
        let mut c = 0;
        while c < w {
            let mut win = [_mm_setzero_si128(); 8];
            for (k, v) in win.iter_mut().enumerate().take(7) {
                let Some(s) = chunk::<u8, 8>(src, k * sstride + c) else { return false };
                *v = simd::load64(s);
            }
            for r in 0..h {
                let Some(s) = chunk::<u8, 8>(src, (r + 7) * sstride + c) else { return false };
                win[7] = simd::load64(s);
                let mut sum = _mm_maddubs_epi16(_mm_unpacklo_epi8(win[0], win[1]), tv[0]);
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_unpacklo_epi8(win[2], win[3]), tv[1]));
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_unpacklo_epi8(win[4], win[5]), tv[2]));
                sum = _mm_add_epi16(sum, _mm_maddubs_epi16(_mm_unpacklo_epi8(win[6], win[7]), tv[3]));
                let Some(d) = dst.get_mut(r * dstride..) else { return false };
                if !store_part!(d, c, w, finish!(sum)) {
                    return false;
                }
                win = [win[1], win[2], win[3], win[4], win[5], win[6], win[7], win[7]];
            }
            c += 8;
        }
        true
    }
}

/// Redondeo y saturacion de 16 sumas envueltas en 256 bits; deja las 16 muestras en orden en
/// los 128 bits bajos.
macro_rules! finish256 {
    ($sum:expr) => {{
        let u = _mm256_add_epi16($sum, _mm256_set1_epi16(16384));
        let r = _mm256_srli_epi16(_mm256_adds_epu16(u, _mm256_set1_epi16(64)), 7);
        let v = _mm256_sub_epi16(r, _mm256_set1_epi16(128));
        _mm256_castsi256_si128(_mm256_permute4x64_epi64(_mm256_packus_epi16(v, v), 0b1000))
    }};
}

rsm_arch::simd_fn! {
    /// Como [`conv_h_block`] con AVX2, de 16 en 16 muestras; `w` multiplo de 16.
    pub fn conv_h_block16(Avx2; src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, h: usize, taps: &[[i8; 16]; 4]) -> usize {
        let t = |i: usize| _mm256_broadcastsi128_si256(simd::load128(&taps[i]));
        let m = |i: usize| _mm256_broadcastsi128_si256(simd::load128(&PAIRS[i]));
        let (t0, t1, t2, t3) = (t(0), t(1), t(2), t(3));
        let (m0, m1, m2, m3) = (m(0), m(1), m(2), m(3));
        for r in 0..h {
            let mut c = 0;
            while c + 16 <= w {
                let (Some(a), Some(b)) = (chunk::<u8, 16>(src, r * sstride + c), chunk::<u8, 16>(src, r * sstride + c + 8)) else { return r };
                let x = _mm256_inserti128_si256(_mm256_castsi128_si256(simd::load128(a)), simd::load128(b), 1);
                let mut sum = _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m0), t0);
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m1), t1));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m2), t2));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(_mm256_shuffle_epi8(x, m3), t3));
                let Some(d) = chunk_mut::<u8, 16>(dst, r * dstride + c) else { return r };
                simd::store128(d, finish256!(sum));
                c += 16;
            }
        }
        h
    }
}

rsm_arch::simd_fn! {
    /// Como [`conv_v_block`] con AVX2, de 16 en 16 columnas; `w` multiplo de 16.
    pub fn conv_v_block16(Avx2; src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, h: usize, taps: &[[i8; 16]; 4]) -> bool {
        let t = |i: usize| _mm256_broadcastsi128_si256(simd::load128(&taps[i]));
        let (t0, t1, t2, t3) = (t(0), t(1), t(2), t(3));
        // Pares de filas entrelazados: columnas 0-7 en la mitad baja y 8-15 en la alta.
        let pair = |a: __m128i, b: __m128i| _mm256_inserti128_si256(_mm256_castsi128_si256(_mm_unpacklo_epi8(a, b)), _mm_unpackhi_epi8(a, b), 1);
        let mut c = 0;
        while c + 16 <= w {
            let mut win = [_mm_setzero_si128(); 8];
            for (k, v) in win.iter_mut().enumerate().take(7) {
                let Some(s) = chunk::<u8, 16>(src, k * sstride + c) else { return false };
                *v = simd::load128(s);
            }
            for r in 0..h {
                let Some(s) = chunk::<u8, 16>(src, (r + 7) * sstride + c) else { return false };
                win[7] = simd::load128(s);
                let mut sum = _mm256_maddubs_epi16(pair(win[0], win[1]), t0);
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pair(win[2], win[3]), t1));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pair(win[4], win[5]), t2));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pair(win[6], win[7]), t3));
                let Some(d) = chunk_mut::<u8, 16>(dst, r * dstride + c) else { return false };
                simd::store128(d, finish256!(sum));
                win = [win[1], win[2], win[3], win[4], win[5], win[6], win[7], win[7]];
            }
            c += 16;
        }
        true
    }
}

/// Nucleo del filtro de bucle (8.8.5) sobre 16 vectores de 8 carriles de 16 bits (`x[k]`, la 8
/// es q0): el resultado, o `None` si no se filtra ningun carril. Se expande en funciones SSSE3.
macro_rules! lf_core {
    ($x:expr, $size:expr, $limit:expr, $blimit:expr, $thresh:expr) => {
        'core: {
            let ad = |a: __m128i, b: __m128i| _mm_abs_epi16(_mm_sub_epi16(a, b));
            let x: [__m128i; 16] = $x;
            let p = |j: usize| x[7 - j];
            let q = |j: usize| x[8 + j];
            let lim = _mm_set1_epi16($limit);
            let one = _mm_set1_epi16(1);
            let gt = |a: __m128i, b: __m128i| _mm_cmpgt_epi16(a, b);
            let thr = _mm_set1_epi16($thresh);
            let hev = _mm_or_si128(gt(ad(p(1), p(0)), thr), gt(ad(q(1), q(0)), thr));
            let mut exceed = gt(ad(p(3), p(2)), lim);
            exceed = _mm_or_si128(exceed, gt(ad(p(2), p(1)), lim));
            exceed = _mm_or_si128(exceed, gt(ad(p(1), p(0)), lim));
            exceed = _mm_or_si128(exceed, gt(ad(q(1), q(0)), lim));
            exceed = _mm_or_si128(exceed, gt(ad(q(2), q(1)), lim));
            exceed = _mm_or_si128(exceed, gt(ad(q(3), q(2)), lim));
            let edge = _mm_add_epi16(_mm_add_epi16(ad(p(0), q(0)), ad(p(0), q(0))), _mm_srli_epi16(ad(p(1), q(1)), 1));
            exceed = _mm_or_si128(exceed, gt(edge, _mm_set1_epi16($blimit)));
            let filt = _mm_xor_si128(exceed, _mm_set1_epi16(-1));
            if _mm_movemask_epi8(filt) == 0 {
                break 'core None;
            }
            let flat_of = |r: std::ops::Range<usize>| {
                let mut m = _mm_set1_epi16(-1);
                for k in r {
                    m = _mm_andnot_si128(gt(ad(p(k), p(0)), one), m);
                    m = _mm_andnot_si128(gt(ad(q(k), q(0)), one), m);
                }
                m
            };
            let flat = if $size >= 1 { _mm_and_si128(flat_of(1..4), filt) } else { _mm_setzero_si128() };
            let flat2 = if $size >= 2 { _mm_and_si128(flat_of(4..8), flat) } else { _mm_setzero_si128() };
            let narrow = _mm_andnot_si128(flat, filt);
            let flat8 = _mm_andnot_si128(flat2, flat);
            let sel = |m: __m128i, a: __m128i, b: __m128i| _mm_or_si128(_mm_and_si128(m, a), _mm_andnot_si128(m, b));
            let mut out = x;
            // Estrecho.
            let c128 = _mm_set1_epi16(128);
            let cl = |a: __m128i| _mm_max_epi16(_mm_min_epi16(a, _mm_set1_epi16(127)), _mm_set1_epi16(-128));
            let ps1 = _mm_sub_epi16(p(1), c128);
            let ps0 = _mm_sub_epi16(p(0), c128);
            let qs0 = _mm_sub_epi16(q(0), c128);
            let qs1 = _mm_sub_epi16(q(1), c128);
            let mut f = _mm_and_si128(hev, cl(_mm_sub_epi16(ps1, qs1)));
            let d = _mm_sub_epi16(qs0, ps0);
            f = cl(_mm_add_epi16(f, _mm_add_epi16(d, _mm_add_epi16(d, d))));
            let f1 = _mm_srai_epi16(cl(_mm_add_epi16(f, _mm_set1_epi16(4))), 3);
            let f2 = _mm_srai_epi16(cl(_mm_add_epi16(f, _mm_set1_epi16(3))), 3);
            out[8] = sel(narrow, _mm_add_epi16(cl(_mm_sub_epi16(qs0, f1)), c128), out[8]);
            out[7] = sel(narrow, _mm_add_epi16(cl(_mm_add_epi16(ps0, f2)), c128), out[7]);
            let fh = _mm_srai_epi16(_mm_add_epi16(f1, one), 1);
            let nh = _mm_andnot_si128(hev, narrow);
            out[9] = sel(nh, _mm_add_epi16(cl(_mm_sub_epi16(qs1, fh)), c128), out[9]);
            out[6] = sel(nh, _mm_add_epi16(cl(_mm_add_epi16(ps1, fh)), c128), out[6]);
            // Planos de 8 y 16 muestras.
            let wide = |n: isize, log2: i32, mask: __m128i, out: &mut [__m128i; 16]| {
                let at = |k: isize| x[(k + 8) as usize];
                let rnd = _mm_set1_epi16(1 << (log2 - 1));
                for i in -n..n {
                    let mut sum = _mm_add_epi16(at(i), rnd);
                    for j in -n..=n {
                        sum = _mm_add_epi16(sum, at((i + j).clamp(-(n + 1), n)));
                    }
                    let r = if log2 == 3 { _mm_srli_epi16(sum, 3) } else { _mm_srli_epi16(sum, 4) };
                    out[(i + 8) as usize] = sel(mask, r, out[(i + 8) as usize]);
                }
            };
            if _mm_movemask_epi8(flat8) != 0 {
                wide(3, 3, flat8, &mut out);
            }
            if _mm_movemask_epi8(flat2) != 0 {
                wide(7, 4, flat2, &mut out);
            }
            Some(out)
        }
    };
}

/// Traspone 8 vectores de 8 bytes (mitad baja) en 4 vectores con dos columnas cada uno:
/// el `m` tiene la columna `2m` en la mitad baja y la `2m + 1` en la alta.
macro_rules! transpose8 {
    ($a:expr) => {{
        let a: [__m128i; 8] = $a;
        let t0 = _mm_unpacklo_epi8(a[0], a[1]);
        let t1 = _mm_unpacklo_epi8(a[2], a[3]);
        let t2 = _mm_unpacklo_epi8(a[4], a[5]);
        let t3 = _mm_unpacklo_epi8(a[6], a[7]);
        let u0 = _mm_unpacklo_epi16(t0, t1);
        let u1 = _mm_unpackhi_epi16(t0, t1);
        let u2 = _mm_unpacklo_epi16(t2, t3);
        let u3 = _mm_unpackhi_epi16(t2, t3);
        [_mm_unpacklo_epi32(u0, u2), _mm_unpackhi_epi32(u0, u2), _mm_unpacklo_epi32(u1, u3), _mm_unpackhi_epi32(u1, u3)]
    }};
}

rsm_arch::simd_fn! {
    /// Filtro de bucle de 8 carriles (8.8.5), igual que `lf::filter_lanes`: `v[k]` son las 8
    /// muestras de la posicion `k` (la 8 es q0). `size` 0, 1 o 2; umbrales del tramo.
    pub fn loop_filter_lanes(Ssse3; v: &mut [[i16; 8]; 16], size: usize, limit: i16, blimit: i16, thresh: i16) {
        let mut x = [_mm_setzero_si128(); 16];
        for (k, r) in x.iter_mut().enumerate() {
            *r = simd::load128(&v[k]);
        }
        if let Some(out) = lf_core!(x, size, limit, blimit, thresh) {
            for (k, r) in out.iter().enumerate() {
                simd::store128(&mut v[k], *r);
            }
        }
    }
}

rsm_arch::simd_fn! {
    /// Borde horizontal de 8 muestras: q0 empieza en `data[q0]` y las filas van de `stride` en
    /// `stride`. Devuelve `false` (sin tocar nada) si las filas necesarias no caben.
    pub fn loop_filter_rows(Ssse3; data: &mut [u8], q0: usize, stride: usize, size: usize, limit: i16, blimit: i16, thresh: i16) -> bool {
        let (k0, k1) = if size == 2 { (0, 16) } else { (4, 12) };
        if q0 < (8 - k0) * stride {
            return false;
        }
        let zero = _mm_setzero_si128();
        let mut x = [zero; 16];
        for k in k0..k1 {
            let Some(r) = chunk::<u8, 8>(data, q0 + k * stride - 8 * stride) else { return false };
            x[k] = _mm_unpacklo_epi8(simd::load64(r), zero);
        }
        if let Some(out) = lf_core!(x, size, limit, blimit, thresh) {
            for k in k0..k1 {
                if let Some(r) = chunk_mut::<u8, 8>(data, q0 + k * stride - 8 * stride) {
                    simd::store64(r, _mm_packus_epi16(out[k], out[k]));
                }
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Borde vertical de 8 filas: q0 de la primera fila en `data[q0]`. Lee y escribe las 16
    /// muestras de cada fila alrededor del borde; `false` si no caben.
    pub fn loop_filter_cols(Ssse3; data: &mut [u8], q0: usize, stride: usize, size: usize, limit: i16, blimit: i16, thresh: i16) -> bool {
        if q0 < 8 {
            return false;
        }
        let mut rows = [_mm_setzero_si128(); 8];
        for (r, v) in rows.iter_mut().enumerate() {
            let Some(s) = chunk::<u8, 16>(data, q0 - 8 + r * stride) else { return false };
            *v = simd::load128(s);
        }
        let lo = transpose8!(rows);
        let hi = transpose8!(rows.map(|r| _mm_srli_si128(r, 8)));
        let zero = _mm_setzero_si128();
        let mut x = [zero; 16];
        for m in 0..4 {
            x[2 * m] = _mm_unpacklo_epi8(lo[m], zero);
            x[2 * m + 1] = _mm_unpackhi_epi8(lo[m], zero);
            x[8 + 2 * m] = _mm_unpacklo_epi8(hi[m], zero);
            x[9 + 2 * m] = _mm_unpackhi_epi8(hi[m], zero);
        }
        if let Some(out) = lf_core!(x, size, limit, blimit, thresh) {
            // Vuelta: cada `out[k]` a bytes en su mitad baja y la misma trasposicion.
            let b: [__m128i; 16] = out.map(|v| _mm_packus_epi16(v, v));
            let lo = transpose8!([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            let hi = transpose8!([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]);
            for m in 0..4 {
                let rows2 = [_mm_unpacklo_epi64(lo[m], hi[m]), _mm_unpackhi_epi64(lo[m], hi[m])];
                for (h, v) in rows2.iter().enumerate() {
                    if let Some(d) = chunk_mut::<u8, 16>(data, q0 - 8 + (2 * m + h) * stride) {
                        simd::store128(d, *v);
                    }
                }
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Suma `v` a un bloque de `n` x `n` (4 a 32) y satura a 0..=255: la transformada de un solo
    /// coeficiente DC. Comprueba el tamano antes de escribir nada.
    pub fn add_const(Avx2; dst: &mut [u8], stride: usize, n: usize, v: i32) -> bool {
        if !matches!(n, 4 | 8 | 16 | 32) || (n - 1) * stride + n > dst.len() {
            return false;
        }
        // Mas alla de 255 el resultado ya no cambia: cabe en 16 bits sin desbordar.
        let k = _mm_set1_epi16(v.clamp(-256, 256) as i16);
        let zero = _mm_setzero_si128();
        for r in 0..n {
            let o = r * stride;
            if n >= 16 {
                for c in (0..n).step_by(16) {
                    let Some(d) = chunk_mut::<u8, 16>(dst, o + c) else { return false };
                    let x = simd::load128(d);
                    let lo = _mm_add_epi16(_mm_unpacklo_epi8(x, zero), k);
                    let hi = _mm_add_epi16(_mm_unpackhi_epi8(x, zero), k);
                    simd::store128(d, _mm_packus_epi16(lo, hi));
                }
            } else if n == 8 {
                let Some(d) = chunk_mut::<u8, 8>(dst, o) else { return false };
                let x = _mm_add_epi16(_mm_unpacklo_epi8(simd::load64(d), zero), k);
                simd::store64(d, _mm_packus_epi16(x, x));
            } else {
                let Some(d) = chunk_mut::<u8, 4>(dst, o) else { return false };
                let x = _mm_add_epi16(_mm_unpacklo_epi8(_mm_cvtsi32_si128(i32::from_le_bytes(*d)), zero), k);
                *d = _mm_cvtsi128_si32(_mm_packus_epi16(x, x)).to_le_bytes();
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Suma a 8 columnas de `rows.len()` filas el residuo `Round2(rows[k], shift)` (`shift` de 1
    /// a 31) y satura a 0..=255. Comprueba el tamano antes de escribir nada.
    pub fn add_residual8(Avx2; dst: &mut [u8], stride: usize, rows: &[[i32; 8]], shift: u32) -> bool {
        if rows.is_empty() || !(1..32).contains(&shift) || (rows.len() - 1) * stride + 8 > dst.len() {
            return false;
        }
        let rnd = _mm256_set1_epi32(1 << (shift - 1));
        let cnt = _mm_cvtsi32_si128(shift as i32);
        let zero = _mm_setzero_si128();
        for (k, row) in rows.iter().enumerate() {
            let Some(d) = chunk_mut::<u8, 8>(dst, k * stride) else { return false };
            let r = _mm256_sra_epi32(_mm256_add_epi32(simd::load256(row), rnd), cnt);
            let r16 = _mm_packs_epi32(_mm256_castsi256_si128(r), _mm256_extracti128_si256(r, 1));
            let s = _mm_adds_epi16(_mm_unpacklo_epi8(simd::load64(d), zero), r16);
            simd::store64(d, _mm_packus_epi16(s, s));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_arch::simd::Ssse3;

    /// Los margenes de la cabecera, comprobados sobre la tabla entera.
    #[test]
    fn filter_ranges() {
        for f in SUBPEL_FILTERS.chunks(8) {
            if f[3] == 128 {
                continue;
            }
            let pos: i32 = f.iter().filter(|&&v| v > 0).map(|&v| i32::from(v)).sum();
            let neg: i32 = f.iter().filter(|&&v| v < 0).map(|&v| i32::from(v)).sum();
            assert!(255 * pos + 64 < 49152 && 255 * neg >= -16384);
            for p in f.chunks(2) {
                assert!(p.iter().all(|&v| (-128..128).contains(&v)));
                let hi: i32 = p.iter().map(|&v| i32::from(v.max(0))).sum();
                let lo: i32 = p.iter().map(|&v| i32::from(v.min(0))).sum();
                assert!(255 * hi <= 32767 && 255 * lo >= -32768);
            }
        }
    }

    #[test]
    fn same_as_scalar() {
        let Some(t) = Ssse3::detect() else { return };
        let mut seed = 0x1234_5678u32;
        let src: Vec<u8> = (0..64 * 40)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 24) as u8
            })
            .collect();
        for (n, f) in SUBPEL_FILTERS.chunks(8).enumerate() {
            if f[3] == 128 {
                continue;
            }
            let k: [i32; 8] = std::array::from_fn(|i| i32::from(f[i]));
            let taps = PAIR_TAPS[n / 16][n % 16];
            let scalar = |get: &dyn Fn(usize) -> u8| -> u8 {
                let s: i32 = (0..8).map(|i| k[i] * i32::from(get(i))).sum();
                ((s + 64) >> 7).clamp(0, 255) as u8
            };
            if let Some(a) = rsm_arch::simd::Avx2::detect() {
                let mut d1 = [0u8; 32 * 4];
                let mut d2 = [0u8; 32 * 4];
                assert_eq!(conv_h_block16(a, &src[n..], 64, &mut d1, 32, 32, 4, &taps), 4);
                assert_eq!(conv_h_block(t, &src[n..], 64, &mut d2, 32, 32, 4, &taps), 4);
                assert_eq!(d1, d2, "h16 fase {n}");
                assert!(conv_v_block16(a, &src[n..], 64, &mut d1, 32, 32, 4, &taps));
                assert!(conv_v_block(t, &src[n..], 64, &mut d2, 32, 32, 4, &taps));
                assert_eq!(d1, d2, "v16 fase {n}");
            }
            for w in [4usize, 8, 32] {
                let mut dst = [0u8; 32 * 4];
                assert_eq!(conv_h_block(t, &src[n..], 64, &mut dst, 32, w, 4, &taps), 4);
                for r in 0..4 {
                    for c in 0..w {
                        assert_eq!(dst[r * 32 + c], scalar(&|i| src[n + r * 64 + c + i]), "h fase {n} c {c}");
                    }
                }
                assert!(conv_v_block(t, &src[n..], 64, &mut dst, 32, w, 4, &taps));
                for r in 0..4 {
                    for c in 0..w {
                        assert_eq!(dst[r * 32 + c], scalar(&|i| src[n + (r + i) * 64 + c]), "v fase {n} c {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn add_kernels_same_as_scalar() {
        let Some(a) = rsm_arch::simd::Avx2::detect() else { return };
        let base: Vec<u8> = (0..40 * 33).map(|i| (i * 29 + i / 40 * 3) as u8).collect();
        for n in [4usize, 8, 16, 32] {
            for v in [-300, -256, -255, -17, -1, 0, 1, 5, 200, 255, 256, 1000, i32::MIN, i32::MAX] {
                let mut want = base.clone();
                for r in 0..n {
                    for c in 0..n {
                        let x = &mut want[r * 40 + c];
                        *x = (i64::from(*x) + i64::from(v)).clamp(0, 255) as u8;
                    }
                }
                let mut got = base.clone();
                assert!(add_const(a, &mut got, 40, n, v));
                assert_eq!(got, want, "n {n} v {v}");
            }
        }
        let mut seed = 77u32;
        let rows: Vec<[i32; 8]> = (0..32)
            .map(|_| {
                std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (seed >> 8) as i32 % 40000 - 20000
                })
            })
            .collect();
        for shift in [4u32, 5, 6] {
            let mut want = base.clone();
            for (k, row) in rows.iter().enumerate() {
                for l in 0..8 {
                    let x = &mut want[k * 40 + 8 + l];
                    *x = (i32::from(*x) + ((row[l] + (1 << (shift - 1))) >> shift)).clamp(0, 255) as u8;
                }
            }
            let mut got = base.clone();
            assert!(add_residual8(a, &mut got[8..], 40, &rows, shift));
            assert_eq!(got, want, "desplazamiento {shift}");
        }
        let mut short = vec![0u8; 50];
        assert!(!add_const(a, &mut short, 40, 8, 3) && !add_residual8(a, &mut short, 40, &rows[..3], 4));
        assert!(short.iter().all(|&v| v == 0));
    }

    #[test]
    fn loop_filter_same_as_scalar() {
        use crate::vp9::lf::{Seg, filter_lanes};
        let Some(t) = Ssse3::detect() else { return };
        let mut seed = 0x9E37_79B9u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for case in 0..20000 {
            // Bordes suaves (para que entren los filtros planos) y abruptos.
            let base = (rnd() % 256) as i16;
            let spread = [1u32, 2, 4, 16, 255][case % 5];
            let mut v = [[0i16; 8]; 16];
            for row in v.iter_mut() {
                for x in row.iter_mut() {
                    *x = (base + (rnd() % (spread + 1)) as i16 - (spread / 2) as i16).clamp(0, 255);
                }
            }
            let level = (rnd() % 64) as i16;
            let sharp = (rnd() % 8) as i16;
            let shift = if sharp > 4 {
                2
            } else if sharp > 0 {
                1
            } else {
                0
            };
            let limit = if sharp > 0 { (level >> shift).clamp(1, 9 - sharp) } else { (level >> shift).max(1) };
            let sg = Seg { size: case % 3, limit, blimit: 2 * (level + 2) + limit, thresh: level >> 4 };
            let mut a = v;
            filter_lanes(&mut a, sg);
            let mut b = v;
            loop_filter_lanes(t, &mut b, sg.size, sg.limit, sg.blimit, sg.thresh);
            assert_eq!(a, b, "caso {case}");
        }
    }
}
