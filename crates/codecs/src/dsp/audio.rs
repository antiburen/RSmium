//! Nucleos AVX2 de los decodificadores de audio: mariposas de las FFT de CELT y de Vorbis y el
//! filtro de peine de CELT. Las mismas operaciones que las versiones escalares, en el mismo orden:
//! dan las mismas muestras.

use rsm_arch::simd;
use std::arch::x86_64::*;

rsm_arch::simd_fn! {
    /// Las mariposas de radix `p` (4, 3 o 2) de un bloque de `p * m` complejos de la FFT de CELT,
    /// de ocho en ocho y lo que sobra de cuatro en cuatro. Las partes reales van en `re`, las
    /// imaginarias en `im` y los giros de la rama `q`, en `twr` y `twi` desde `(q - 1) * m`.
    /// Devuelve cuantas ha hecho; las demas (y otros radix), quien llama.
    pub(crate) fn fft_butterflies(Avx2; p: usize, m: usize, re: &mut [f32], im: &mut [f32], twr: &[f32], twi: &[f32]) -> usize {
        let mut k = 0;
        // Las mismas mariposas con dos anchos: `$w` valores, con las instrucciones que
        // cargan, guardan y operan registros de ese ancho.
        macro_rules! vectors {
            ($w:literal, $load:path, $store:path, $add:ident, $sub:ident, $mul:ident, $xor:ident, $set:ident) => {
                macro_rules! load {
                    ($s:expr, $at:expr) => {
                        $load($s[$at..$at + $w].first_chunk::<$w>().unwrap_or(&[0.0; $w]))
                    };
                }
                macro_rules! store {
                    ($s:expr, $at:expr, $v:expr) => {
                        if let Some(d) = $s[$at..$at + $w].first_chunk_mut::<$w>() {
                            $store(d, $v);
                        }
                    };
                }
                // La rama `q` ya girada, como (reales, imaginarias).
                macro_rules! leg {
                    ($q:expr) => {{
                        let (ar, ai) = (load!(re, $q * m + k), load!(im, $q * m + k));
                        let (wr, wi) = (load!(twr, ($q - 1) * m + k), load!(twi, ($q - 1) * m + k));
                        ($sub($mul(ar, wr), $mul(ai, wi)), $add($mul(ar, wi), $mul(ai, wr)))
                    }};
                }
                macro_rules! put {
                    ($q:expr, $r:expr, $i:expr) => {{
                        store!(re, $q * m + k, $r);
                        store!(im, $q * m + k, $i);
                    }};
                }
                while p == 4 && k + $w <= m {
                    let (a0r, a0i) = (load!(re, k), load!(im, k));
                    let ((a1r, a1i), (a2r, a2i), (a3r, a3i)) = (leg!(1), leg!(2), leg!(3));
                    let (t0r, t0i) = ($add(a0r, a2r), $add(a0i, a2i));
                    let (t1r, t1i) = ($sub(a0r, a2r), $sub(a0i, a2i));
                    let (t2r, t2i) = ($add(a1r, a3r), $add(a1i, a3i));
                    // `i * (a1 - a3)`: cambiadas las partes, la real negada.
                    let (t3r, t3i) = ($xor($sub(a1i, a3i), $set(-0.0)), $sub(a1r, a3r));
                    put!(0, $add(t0r, t2r), $add(t0i, t2i));
                    put!(2, $sub(t0r, t2r), $sub(t0i, t2i));
                    put!(1, $add(t1r, t3r), $add(t1i, t3i));
                    put!(3, $sub(t1r, t3r), $sub(t1i, t3i));
                    k += $w;
                }
                while p == 3 && k + $w <= m {
                    let half = $set(0.5);
                    let s3 = $set(0.866_025_4);
                    let (a0r, a0i) = (load!(re, k), load!(im, k));
                    let ((a1r, a1i), (a2r, a2i)) = (leg!(1), leg!(2));
                    let (sr, si) = ($add(a1r, a2r), $add(a1i, a2i));
                    let (dr, di) = ($sub(a1r, a2r), $sub(a1i, a2i));
                    let (mr, mi) = ($sub(a0r, $mul(sr, half)), $sub(a0i, $mul(si, half)));
                    // `i * (d * S3)`: cambiadas las partes, la real negada.
                    let (jr, ji) = ($xor($mul(di, s3), $set(-0.0)), $mul(dr, s3));
                    put!(0, $add(a0r, sr), $add(a0i, si));
                    put!(1, $add(mr, jr), $add(mi, ji));
                    put!(2, $sub(mr, jr), $sub(mi, ji));
                    k += $w;
                }
                while p == 2 && k + $w <= m {
                    let (a0r, a0i) = (load!(re, k), load!(im, k));
                    let (a1r, a1i) = leg!(1);
                    put!(0, $add(a0r, a1r), $add(a0i, a1i));
                    put!(1, $sub(a0r, a1r), $sub(a0i, a1i));
                    k += $w;
                }
            };
        }
        {
            vectors!(8, simd::load_f32x8, simd::store_f32x8, _mm256_add_ps, _mm256_sub_ps, _mm256_mul_ps, _mm256_xor_ps, _mm256_set1_ps);
        }
        {
            vectors!(4, simd::load_f32x4, simd::store_f32x4, _mm_add_ps, _mm_sub_ps, _mm_mul_ps, _mm_xor_ps, _mm_set1_ps);
        }
        k
    }
}

rsm_arch::simd_fn! {
    /// Un tramo del filtro de peine de CELT de ocho en ocho muestras, con `src` desde dos antes de la de
    /// hace un periodo: las mismas sumas en el mismo orden. Devuelve las que ha hecho.
    pub(crate) fn comb_run(Avx2; cur: &mut [f32], src: &[f32], g: &[f32; 3]) -> usize {
        let [g10, g11, g12] = [_mm256_set1_ps(g[0]), _mm256_set1_ps(g[1]), _mm256_set1_ps(g[2])];
        let mut done = 0;
        for x in cur.as_chunks_mut::<8>().0 {
            // Las ocho de hace un periodo y las de dos antes a dos despues de cada una.
            let Some(s) = src.get(done..).and_then(|s| s.first_chunk::<12>()) else { break };
            macro_rules! at {
                ($q:literal) => {
                    simd::load_f32x8(s[$q..].first_chunk::<8>().unwrap_or(&[0.0; 8]))
                };
            }
            let mut y = _mm256_add_ps(simd::load_f32x8(x), _mm256_mul_ps(g10, at!(2)));
            y = _mm256_add_ps(y, _mm256_mul_ps(g11, at!(1)));
            y = _mm256_add_ps(y, _mm256_mul_ps(g11, at!(3)));
            y = _mm256_add_ps(y, _mm256_mul_ps(g12, at!(0)));
            y = _mm256_add_ps(y, _mm256_mul_ps(g12, at!(4)));
            simd::store_f32x8(x, y);
            done += 8;
        }
        done
    }
}

rsm_arch::simd_fn! {
    /// Las etapas de mariposas de 1, 2 y 4 de la FFT de Vorbis (base 2, partes reales e
    /// imaginarias aparte), de dieciseis en dieciseis valores:
    /// se separan las mitades de arriba y de abajo en dos registros, se hace la misma mariposa que
    /// en la version escalar y se vuelven a juntar.
    pub(crate) fn small_stages(Avx2; re: &mut [f32], im: &mut [f32], tw_c: &[f32], tw_s: &[f32]) {
        let Some((c, s)) = tw_c.first_chunk::<7>().zip(tw_s.first_chunk::<7>()) else { return };
        // Los giros de las etapas van seguidos: el de 1, los dos de 2 y los cuatro de 4.
        let c1 = _mm256_set1_ps(c[0]);
        let s1 = _mm256_set1_ps(s[0]);
        let c2 = simd::load_f32x8(&[c[1], c[2], c[1], c[2], c[1], c[2], c[1], c[2]]);
        let s2 = simd::load_f32x8(&[s[1], s[2], s[1], s[2], s[1], s[2], s[1], s[2]]);
        let c4 = simd::load_f32x8(&[c[3], c[4], c[5], c[6], c[3], c[4], c[5], c[6]]);
        let s4 = simd::load_f32x8(&[s[3], s[4], s[5], s[6], s[3], s[4], s[5], s[6]]);
        for (re, im) in re.as_chunks_mut::<16>().0.iter_mut().zip(im.as_chunks_mut::<16>().0) {
            let (Some((ra, rb)), Some((ia, ib))) = (re.split_first_chunk_mut::<8>(), im.split_first_chunk_mut::<8>()) else { return };
            let (Some(rb), Some(ib)) = (rb.first_chunk_mut::<8>(), ib.first_chunk_mut::<8>()) else { return };
            let (mut a, mut b) = (simd::load_f32x8(ra), simd::load_f32x8(rb));
            let (mut d, mut e) = (simd::load_f32x8(ia), simd::load_f32x8(ib));
            // `$top` y `$bottom` reparten `a` y `b` en las mitades de arriba y de abajo de cada
            // bloque, y `$first` y `$second` las devuelven a su sitio.
            macro_rules! stage {
                ($c:expr, $s:expr, $top:expr, $bottom:expr, $first:expr, $second:expr) => {{
                    let (xr, yr) = ($top(a, b), $bottom(a, b));
                    let (xi, yi) = ($top(d, e), $bottom(d, e));
                    let tr = _mm256_sub_ps(_mm256_mul_ps(yr, $c), _mm256_mul_ps(yi, $s));
                    let ti = _mm256_add_ps(_mm256_mul_ps(yr, $s), _mm256_mul_ps(yi, $c));
                    let (yr, yi) = (_mm256_sub_ps(xr, tr), _mm256_sub_ps(xi, ti));
                    let (xr, xi) = (_mm256_add_ps(xr, tr), _mm256_add_ps(xi, ti));
                    (a, b) = ($first(xr, yr), $second(xr, yr));
                    (d, e) = ($first(xi, yi), $second(xi, yi));
                }};
            }
            // Bloques de 2: los pares arriba y los impares abajo.
            stage!(c1, s1, |a, b| _mm256_shuffle_ps::<0x88>(a, b), |a, b| _mm256_shuffle_ps::<0xDD>(a, b), |x, y| _mm256_unpacklo_ps(x, y), |x, y| _mm256_unpackhi_ps(x, y));
            // Bloques de 4: de dos en dos.
            stage!(c2, s2, |a, b| _mm256_shuffle_ps::<0x44>(a, b), |a, b| _mm256_shuffle_ps::<0xEE>(a, b), |x, y| _mm256_shuffle_ps::<0x44>(x, y), |x, y| _mm256_shuffle_ps::<0xEE>(x, y));
            // Bloques de 8: las mitades de 128 bits.
            stage!(c4, s4, |a, b| _mm256_permute2f128_ps::<0x20>(a, b), |a, b| _mm256_permute2f128_ps::<0x31>(a, b), |x, y| _mm256_permute2f128_ps::<0x20>(x, y), |x, y| _mm256_permute2f128_ps::<0x31>(x, y));
            simd::store_f32x8(ra, a);
            simd::store_f32x8(rb, b);
            simd::store_f32x8(ia, d);
            simd::store_f32x8(ib, e);
        }
    }
}
