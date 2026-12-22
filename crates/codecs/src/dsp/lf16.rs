//! Filtro de bucle de VP9 (8.8.5) de 16 en 16 muestras con carriles de 8 bits: dos tramos de
//! 8 seguidos sobre el mismo borde, cada uno con sus umbrales y su tamano de filtro, o apagado.
//! Mismo resultado que `vp9::lf::filter_lanes`.
//!
//! Las decisiones y el filtro estrecho caben en 8 bits sin perder nada:
//! - `|a - b|` es `subs(a, b) | subs(b, a)` sin signo, y `x > l` es `subs(x, l) != 0`.
//! - `2 |p0 - q0| + |p1 - q1| / 2` se suma saturando en 255: los umbrales no pasan de 193, asi
//!   que la comparacion no cambia.
//! - El filtro estrecho trabaja con muestras con signo (`x - 128`) y la especificacion recorta a
//!   -128..=127 tras cada paso; las sumas saturadas de 8 bits hacen justo eso. `qs0 - ps0` se
//!   satura antes de sumarse tres veces: si se pasa de 127 (o de -128), `f + 3 d` ya se pasa
//!   igual, y sumar de uno en uno un valor del mismo signo satura igual que recortar al final.
//! - Los filtros planos (7 y 15 tomas) suman en 16 bits con una suma corrida.

use rsm_arch::simd::{self, chunk, chunk_mut};
use std::arch::x86_64::*;

/// Parametros de un tramo de 8 muestras: `on` falso lo deja intacto.
#[derive(Clone, Copy, Default, Debug)]
pub struct Half {
    pub on: bool,
    /// 0: 4 tomas; 1: hasta 8; 2: hasta 16.
    pub size: u8,
    pub limit: u8,
    pub blimit: u8,
    pub thresh: u8,
}

/// Un byte por tramo repetido en los 8 carriles de su mitad.
macro_rules! per_half {
    ($h:expr, |$s:ident: &Half| $e:expr) => {{
        let h: &[Half; 2] = $h;
        let lo = {
            let $s = &h[0];
            $e
        };
        let hi = {
            let $s = &h[1];
            $e
        };
        _mm_set_epi64x(i64::from_le_bytes([hi; 8]), i64::from_le_bytes([lo; 8]))
    }};
}

/// Desplazamiento aritmetico a la derecha de bytes con signo.
macro_rules! sra8 {
    ($v:expr, $n:literal) => {{
        let v = $v;
        let z = _mm_setzero_si128();
        _mm_packs_epi16(_mm_srai_epi16(_mm_unpacklo_epi8(z, v), 8 + $n), _mm_srai_epi16(_mm_unpackhi_epi8(z, v), 8 + $n))
    }};
}

/// Trasposicion de 16 x 16 bytes: `out[c]` lleva el byte `c` de cada `rows[r]` en el carril `r`.
macro_rules! transpose16 {
    ($rows:expr) => {{
        let r: [__m128i; 16] = $rows;
        let z = _mm_setzero_si128();
        // Pares de filas: unidades de 16 bits (fila 2i, fila 2i + 1) por columna.
        let mut a = [z; 16];
        for i in 0..8 {
            a[2 * i] = _mm_unpacklo_epi8(r[2 * i], r[2 * i + 1]);
            a[2 * i + 1] = _mm_unpackhi_epi8(r[2 * i], r[2 * i + 1]);
        }
        // Grupos de 4 filas: unidades de 32 bits; `b[g][q]`, columnas 4q a 4q + 3.
        let mut b = [[z; 4]; 4];
        for g in 0..4 {
            for h in 0..2 {
                b[g][2 * h] = _mm_unpacklo_epi16(a[4 * g + h], a[4 * g + 2 + h]);
                b[g][2 * h + 1] = _mm_unpackhi_epi16(a[4 * g + h], a[4 * g + 2 + h]);
            }
        }
        // Grupos de 8 filas: unidades de 64 bits; `c[m][p]`, columnas 2p y 2p + 1.
        let mut c = [[z; 8]; 2];
        for m in 0..2 {
            for q in 0..4 {
                c[m][2 * q] = _mm_unpacklo_epi32(b[2 * m][q], b[2 * m + 1][q]);
                c[m][2 * q + 1] = _mm_unpackhi_epi32(b[2 * m][q], b[2 * m + 1][q]);
            }
        }
        let mut out = [z; 16];
        for p in 0..8 {
            out[2 * p] = _mm_unpacklo_epi64(c[0][p], c[1][p]);
            out[2 * p + 1] = _mm_unpackhi_epi64(c[0][p], c[1][p]);
        }
        out
    }};
}

/// Filtro plano de `2n + 1` tomas (`n` 3 o 7) en 16 bits sobre una mitad: `w[k]` es la muestra
/// `k` (la 8 es q0) y escribe en `o` las salidas `8 - n..8 + n`.
macro_rules! flat_half {
    ($w:expr, $n:literal, $log2:literal, $o:expr) => {{
        let w: &[__m128i; 16] = &$w;
        let o: &mut [__m128i; 16] = $o;
        macro_rules! at {
            ($k:expr) => {
                w[(($k as isize).clamp(-($n + 1), $n) + 8) as usize]
            };
        }
        let mut s = _mm_set1_epi16(1 << ($log2 - 1));
        for j in -$n..=$n {
            s = _mm_add_epi16(s, at!(-$n + j));
        }
        for i in -$n..$n {
            o[(i + 8) as usize] = _mm_srli_epi16(_mm_add_epi16(s, at!(i)), $log2);
            s = _mm_add_epi16(_mm_sub_epi16(s, at!(i - $n)), at!(i + 1 + $n));
        }
    }};
}

/// Filtro de 16 carriles. `x[k]` es la muestra `k` de cada carril (la 8 es q0); sin `wide`
/// solo se leen y cambian las 4..12. Devuelve las nuevas o `None` si no cambia nada.
macro_rules! core16 {
    ($x:expr, $wide:expr, $h:expr) => {
        'core: {
            let x: [__m128i; 16] = $x;
            let h: &[Half; 2] = $h;
            let z = _mm_setzero_si128();
            let ones = _mm_set1_epi8(-1);
            // Macros y no cierres: un cierre que no se integra pasa cada vector por memoria.
            macro_rules! ad {
                ($a:expr, $b:expr) => {{
                    let (a, b) = ($a, $b);
                    _mm_or_si128(_mm_subs_epu8(a, b), _mm_subs_epu8(b, a))
                }};
            }
            macro_rules! over {
                ($v:expr, $l:expr) => {
                    _mm_xor_si128(_mm_cmpeq_epi8(_mm_subs_epu8($v, $l), z), ones)
                };
            }
            macro_rules! mx {
                ($a:expr, $b:expr) => {
                    _mm_max_epu8($a, $b)
                };
            }
            macro_rules! p {
                ($j:expr) => {
                    x[7 - $j]
                };
            }
            macro_rules! q {
                ($j:expr) => {
                    x[8 + $j]
                };
            }
            macro_rules! sel {
                ($m:expr, $a:expr, $b:expr) => {
                    _mm_blendv_epi8($b, $a, $m)
                };
            }
            let on = per_half!(h, |s: &Half| if s.on { 0xFFu8 } else { 0 });
            let lim = per_half!(h, |s: &Half| s.limit);
            let blim = per_half!(h, |s: &Half| s.blimit);
            let thr = per_half!(h, |s: &Half| s.thresh);
            let (ap, aq) = (ad!(p!(1), p!(0)), ad!(q!(1), q!(0)));
            let hev = over!(mx!(ap, aq), thr);
            let m = mx!(mx!(mx!(ap, aq), mx!(ad!(p!(3), p!(2)), ad!(p!(2), p!(1)))), mx!(ad!(q!(3), q!(2)), ad!(q!(2), q!(1))));
            let e0 = ad!(p!(0), q!(0));
            let e1 = _mm_and_si128(_mm_srli_epi16(ad!(p!(1), q!(1)), 1), _mm_set1_epi8(0x7F));
            let edge = _mm_adds_epu8(_mm_adds_epu8(e0, e0), e1);
            let filt = _mm_andnot_si128(_mm_or_si128(over!(m, lim), over!(edge, blim)), on);
            if _mm_movemask_epi8(filt) == 0 {
                break 'core None;
            }
            let size1 = per_half!(h, |s: &Half| if s.size >= 1 { 0xFFu8 } else { 0 });
            let fm = mx!(mx!(mx!(ap, aq), mx!(ad!(p!(2), p!(0)), ad!(q!(2), q!(0)))), mx!(ad!(p!(3), p!(0)), ad!(q!(3), q!(0))));
            let one = _mm_set1_epi8(1);
            let flat = _mm_and_si128(_mm_cmpeq_epi8(_mm_subs_epu8(fm, one), z), _mm_and_si128(filt, size1));
            let flat2 = if $wide {
                let size2 = per_half!(h, |s: &Half| if s.size >= 2 { 0xFFu8 } else { 0 });
                let mut f2 = mx!(ad!(p!(4), p!(0)), ad!(q!(4), q!(0)));
                for k in 5..8 {
                    f2 = mx!(f2, mx!(ad!(p!(k), p!(0)), ad!(q!(k), q!(0))));
                }
                _mm_and_si128(_mm_cmpeq_epi8(_mm_subs_epu8(f2, one), z), _mm_and_si128(flat, size2))
            } else {
                z
            };
            let narrow = _mm_andnot_si128(flat, filt);
            let mut out = x;
            // Estrecho, con muestras con signo.
            let s80 = _mm_set1_epi8(-128);
            let (ps1, ps0, qs0, qs1) = (_mm_xor_si128(p!(1), s80), _mm_xor_si128(p!(0), s80), _mm_xor_si128(q!(0), s80), _mm_xor_si128(q!(1), s80));
            let mut f = _mm_and_si128(_mm_subs_epi8(ps1, qs1), hev);
            let d = _mm_subs_epi8(qs0, ps0);
            f = _mm_adds_epi8(_mm_adds_epi8(_mm_adds_epi8(f, d), d), d);
            let f1 = sra8!(_mm_adds_epi8(f, _mm_set1_epi8(4)), 3);
            let f2 = sra8!(_mm_adds_epi8(f, _mm_set1_epi8(3)), 3);
            out[8] = sel!(narrow, _mm_xor_si128(_mm_subs_epi8(qs0, f1), s80), out[8]);
            out[7] = sel!(narrow, _mm_xor_si128(_mm_adds_epi8(ps0, f2), s80), out[7]);
            let fh = _mm_andnot_si128(hev, sra8!(_mm_adds_epi8(f1, one), 1));
            out[9] = sel!(narrow, _mm_xor_si128(_mm_subs_epi8(qs1, fh), s80), out[9]);
            out[6] = sel!(narrow, _mm_xor_si128(_mm_adds_epi8(ps1, fh), s80), out[6]);
            // Planos, por mitades de 8 carriles en 16 bits.
            let flat8 = _mm_andnot_si128(flat2, flat);
            for (n, mask) in [(3usize, flat8), (7usize, flat2)] {
                if _mm_movemask_epi8(mask) == 0 {
                    continue;
                }
                let (mut lo, mut hi) = ([z; 16], [z; 16]);
                for k in 0..16 {
                    lo[k] = _mm_unpacklo_epi8(x[k], z);
                    hi[k] = _mm_unpackhi_epi8(x[k], z);
                }
                let (mut ol, mut oh) = ([z; 16], [z; 16]);
                if n == 3 {
                    flat_half!(lo, 3, 3, &mut ol);
                    flat_half!(hi, 3, 3, &mut oh);
                } else {
                    flat_half!(lo, 7, 4, &mut ol);
                    flat_half!(hi, 7, 4, &mut oh);
                }
                for k in 8 - n..8 + n {
                    out[k] = sel!(mask, _mm_packus_epi16(ol[k], oh[k]), out[k]);
                }
            }
            Some(out)
        }
    };
}

/// Hace falta leer 8 muestras a cada lado si algun tramo usa el filtro de 16.
#[inline(always)]
fn wide(h: &[Half; 2]) -> bool {
    (h[0].on && h[0].size >= 2) || (h[1].on && h[1].size >= 2)
}

rsm_arch::simd_fn! {
    /// Borde horizontal de 16 muestras: q0 de la primera en `data[q0]`, filas de `stride` en
    /// `stride`. `false` (sin tocar nada) si las filas necesarias no caben.
    pub fn lf_rows16(Avx2; data: &mut [u8], q0: usize, stride: usize, halves: &[Half; 2]) -> bool {
        let wide = wide(halves);
        let (k0, k1) = if wide { (0, 16) } else { (4, 12) };
        if q0 < (8 - k0) * stride || q0 + (k1 - 9) * stride + 16 > data.len() {
            return false;
        }
        let mut x = [_mm_setzero_si128(); 16];
        for k in k0..k1 {
            let Some(r) = chunk::<u8, 16>(data, q0 + k * stride - 8 * stride) else { return false };
            x[k] = simd::load128(r);
        }
        let out = if wide { core16!(x, true, halves) } else { core16!(x, false, halves) };
        if let Some(out) = out {
            for k in k0 + 1..k1 - 1 {
                if let Some(r) = chunk_mut::<u8, 16>(data, q0 + k * stride - 8 * stride) {
                    simd::store128(r, out[k]);
                }
            }
        }
        true
    }
}

rsm_arch::simd_fn! {
    /// Borde vertical de 16 filas: q0 de la primera fila en `data[q0]`. `false` (sin tocar nada)
    /// si las muestras necesarias no caben.
    pub fn lf_cols16(Avx2; data: &mut [u8], q0: usize, stride: usize, halves: &[Half; 2]) -> bool {
        let wide = wide(halves);
        let back = if wide { 8 } else { 4 };
        if q0 < back || q0 - back + 15 * stride + 2 * back > data.len() {
            return false;
        }
        let z = _mm_setzero_si128();
        let mut rows = [z; 16];
        for r in 0..16 {
            let at = q0 - back + r * stride;
            rows[r] = if wide {
                let Some(s) = chunk::<u8, 16>(data, at) else { return false };
                simd::load128(s)
            } else {
                let Some(s) = chunk::<u8, 8>(data, at) else { return false };
                simd::load64(s)
            };
        }
        let cols = transpose16!(rows);
        let out = if wide {
            core16!(cols, true, halves)
        } else {
            let mut x = [z; 16];
            x[4..12].copy_from_slice(&cols[..8]);
            match core16!(x, false, halves) {
                Some(o) => {
                    let mut c = [z; 16];
                    c[..8].copy_from_slice(&o[4..12]);
                    Some(c)
                }
                None => None,
            }
        };
        let Some(out) = out else { return true };
        let rows = transpose16!(out);
        for r in 0..16 {
            let at = q0 - back + r * stride;
            if wide {
                if let Some(d) = chunk_mut::<u8, 16>(data, at) {
                    simd::store128(d, rows[r]);
                }
            } else if let Some(d) = chunk_mut::<u8, 8>(data, at) {
                simd::store64(d, rows[r]);
            }
        }
        true
    }
}

/// Bordes verticales de una tira de 16 filas: `(columna, tramos)` en orden de izquierda a derecha,
/// con la columna relativa a la primera de la tira y multiplo de 4.
pub type StripEdge = (usize, [Half; 2]);

/// Columnas maximas de una tira (las de un superbloque de luma).
pub const STRIP_MAX: usize = 64;

rsm_arch::simd_fn! {
    /// Todos los bordes verticales de una tira de 16 filas y `width` columnas (16 a
    /// [`STRIP_MAX`], multiplo de 16) que empieza en `data[q0]`: se traspone una vez la tira con 8
    /// columnas de margen a cada lado, se filtran los bordes en orden sobre las columnas
    /// traspuestas y se deshace la trasposicion. Mismo resultado que [`lf_cols16`] borde a borde;
    /// compensa cuando hay muchos bordes. `false` (sin tocar nada) si no cabe.
    pub fn lf_cols_strip(Avx2; data: &mut [u8], q0: usize, stride: usize, width: usize, edges: &[StripEdge]) -> bool {
        // Las 8 columnas de margen no pueden salirse de la fila: serian muestras de la fila de al
        // lado, que la tira tiene tambien en otro carril, y una copia pisaria a la otra.
        let x = q0 % stride.max(1);
        if x < 8 || x + width + 8 > stride {
            return false;
        }
        if q0 < 8 || width == 0 || width > STRIP_MAX || !width.is_multiple_of(16) || q0 - 8 + 15 * stride + width + 16 > data.len() {
            return false;
        }
        for &(c, _) in edges {
            if c >= width || !c.is_multiple_of(4) {
                return false;
            }
        }
        let z = _mm_setzero_si128();
        let blocks = width / 16 + 1;
        // `cols[8 + c]`: la columna `c` de la tira en los 16 carriles (uno por fila).
        let mut cols = [z; STRIP_MAX + 16];
        for b in 0..blocks {
            let mut rows = [z; 16];
            for r in 0..16 {
                let Some(s) = chunk::<u8, 16>(data, q0 - 8 + 16 * b + r * stride) else { return false };
                rows[r] = simd::load128(s);
            }
            let t = transpose16!(rows);
            cols[16 * b..16 * b + 16].copy_from_slice(&t);
        }
        let mut changed = false;
        for &(c, halves) in edges {
            let at = c + 8;
            if wide(&halves) {
                let mut x = [z; 16];
                x.copy_from_slice(&cols[at - 8..at + 8]);
                if let Some(o) = core16!(x, true, &halves) {
                    cols[at - 7..at + 7].copy_from_slice(&o[1..15]);
                    changed = true;
                }
            } else {
                let mut x = [z; 16];
                x[4..12].copy_from_slice(&cols[at - 4..at + 4]);
                if let Some(o) = core16!(x, false, &halves) {
                    cols[at - 3..at + 3].copy_from_slice(&o[5..11]);
                    changed = true;
                }
            }
        }
        if !changed {
            return true;
        }
        for b in 0..blocks {
            let mut t = [z; 16];
            t.copy_from_slice(&cols[16 * b..16 * b + 16]);
            let rows = transpose16!(t);
            for r in 0..16 {
                if let Some(d) = chunk_mut::<u8, 16>(data, q0 - 8 + 16 * b + r * stride) {
                    simd::store128(d, rows[r]);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp9::lf::{Seg, filter_lanes};
    use rsm_arch::simd::Avx2;

    struct Rng(u32);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    fn half(rng: &mut Rng) -> (Half, Seg) {
        let level = (rng.next() % 64) as i16;
        let sharp = (rng.next() % 8) as i16;
        let shift = if sharp > 4 {
            2
        } else if sharp > 0 {
            1
        } else {
            0
        };
        let limit = if sharp > 0 { (level >> shift).clamp(1, 9 - sharp) } else { (level >> shift).max(1) };
        let sg = Seg { size: (rng.next() % 3) as usize, limit, blimit: 2 * (level + 2) + limit, thresh: level >> 4 };
        let on = !rng.next().is_multiple_of(6);
        (Half { on, size: sg.size as u8, limit: limit as u8, blimit: sg.blimit as u8, thresh: sg.thresh as u8 }, sg)
    }

    /// Las dos orientaciones contra el filtro escalar, tramo a tramo, con bordes suaves (para que
    /// entren los filtros planos) y abruptos, y sin tocar nada fuera de su sitio.
    #[test]
    fn same_as_scalar() {
        let Some(a) = Avx2::detect() else { return };
        let mut rng = Rng(0x1234_5679);
        let stride = 40;
        for case in 0..30000 {
            let base = (rng.next() % 256) as i32;
            let spread = [1u32, 2, 3, 8, 255][case % 5];
            let mut img: Vec<u8> = (0..stride * 34).map(|_| (base + (rng.next() % (spread + 1)) as i32 - (spread / 2) as i32).clamp(0, 255) as u8).collect();
            if case % 7 == 0 {
                // Un escalon entre las dos mitades del borde.
                for v in img.iter_mut().step_by(3) {
                    *v = v.wrapping_add(90);
                }
            }
            let (h0, s0) = half(&mut rng);
            let (h1, s1) = half(&mut rng);
            let halves = [h0, h1];
            let vertical = case % 2 == 0;
            // q0 en la fila 9 (horizontal) o en la columna 12 de la fila 9 (vertical).
            let q0 = 9 * stride + 12;
            let mut want = img.clone();
            for (i, (h, s)) in [(h0, s0), (h1, s1)].into_iter().enumerate() {
                if !h.on {
                    continue;
                }
                let at = |k: usize, c: usize| if vertical { q0 + (8 * i + c) * stride + k - 8 } else { q0 + k * stride + 8 * i + c - 8 * stride };
                let mut v = [[0i16; 8]; 16];
                for k in 0..16 {
                    for c in 0..8 {
                        v[k][c] = i16::from(want[at(k, c)]);
                    }
                }
                filter_lanes(&mut v, s);
                for k in 0..16 {
                    for c in 0..8 {
                        want[at(k, c)] = v[k][c] as u8;
                    }
                }
            }
            let ok = if vertical { lf_cols16(a, &mut img, q0, stride, &halves) } else { lf_rows16(a, &mut img, q0, stride, &halves) };
            assert!(ok);
            assert_eq!(img, want, "caso {case} {halves:?}");
        }
    }

    /// La tira entera da lo mismo que sus bordes uno a uno con [`lf_cols16`].
    #[test]
    fn strip_same_as_edges() {
        let Some(a) = Avx2::detect() else { return };
        let mut rng = Rng(0x7777_1234);
        let stride = 96;
        for case in 0..3000 {
            let base = (rng.next() % 256) as i32;
            let spread = [1u32, 2, 3, 8, 255][case % 5];
            let img: Vec<u8> = (0..stride * 18).map(|_| (base + (rng.next() % (spread + 1)) as i32 - (spread / 2) as i32).clamp(0, 255) as u8).collect();
            let width = [16, 32, 48, 64][case % 4];
            let mut edges = Vec::new();
            for c in (0..width).step_by(4) {
                if rng.next().is_multiple_of(3) {
                    edges.push((c, [half(&mut rng).0, half(&mut rng).0]));
                }
            }
            let q0 = stride + 12;
            let mut want = img.clone();
            for &(c, h) in &edges {
                assert!(lf_cols16(a, &mut want, q0 + c, stride, &h));
            }
            let mut got = img.clone();
            assert!(lf_cols_strip(a, &mut got, q0, stride, width, &edges));
            assert_eq!(got, want, "caso {case}");
        }
    }

    #[test]
    fn short_slices_refused() {
        let Some(a) = Avx2::detect() else { return };
        let h = Half { on: true, size: 2, limit: 10, blimit: 40, thresh: 2 };
        let mut d = vec![100u8; 40 * 20];
        assert!(!lf_rows16(a, &mut d, 40 * 6, 40, &[h, h]));
        assert!(!lf_cols16(a, &mut d, 40 * 6 + 5, 40, &[h, h]));
        assert!(!lf_rows16(a, &mut d, 40 * 19, 40, &[h, h]));
        assert!(!lf_cols_strip(a, &mut d, 40 * 6 + 5, 40, 32, &[(0, [h, h])]));
        assert!(!lf_cols_strip(a, &mut d, 9, 40, 16, &[(18, [h, h])]));
        // Margen que se sale de la fila (se solaparia con la siguiente).
        assert!(!lf_cols_strip(a, &mut d, 40 + 20, 40, 16, &[(0, [h, h])]));
        assert!(!lf_cols_strip(a, &mut d, 40 + 4, 40, 16, &[(0, [h, h])]));
        assert!(d.iter().all(|&v| v == 100));
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use rsm_arch::simd::Avx2;

    /// Diagnostico: ns por llamada de cada orientacion y tamano sobre una imagen suave.
    #[test]
    #[ignore]
    fn bench_lf16() {
        let Some(a) = Avx2::detect() else { return };
        let stride = 1024;
        let mut img: Vec<u8> = (0..stride * 512).map(|i| (100 + (i % 3) + (i / stride) % 2) as u8).collect();
        for size in 0..3u8 {
            let h = Half { on: true, size, limit: 20, blimit: 60, thresh: 2 };
            for vertical in [false, true] {
                let t = std::time::Instant::now();
                let mut n = 0;
                for _ in 0..20 {
                    for y in (16..496).step_by(16) {
                        for x in (16..1008).step_by(16) {
                            let q0 = y * stride + x;
                            if vertical {
                                lf_cols16(a, &mut img, q0, stride, &[h, h])
                            } else {
                                lf_rows16(a, &mut img, q0, stride, &[h, h])
                            };
                            n += 1;
                        }
                    }
                }
                println!("tamano {size} vertical {vertical}: {:.1} ns", t.elapsed().as_secs_f64() * 1e9 / n as f64);
            }
        }
    }
}
