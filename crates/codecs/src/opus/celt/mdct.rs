//! CELT: FFT y MDCT inversas y filtro peine (RFC 6716, 4.3.5-4.3.7).

use super::*;
use crate::dsp::audio::{comb_run, fft_butterflies};
use rsm_arch::simd::Avx2;

// ---------------------------------------------------------------------------------------
// FFT y MDCT inversas

#[derive(Clone, Copy)]
pub(super) struct Cpx {
    pub(super) r: f32,
    pub(super) i: f32,
}

pub(super) fn factors_for(n: usize) -> &'static [usize] {
    match n {
        480 => &[4, 4, 2, 3, 5],
        240 => &[4, 4, 3, 5],
        120 => &[4, 2, 3, 5],
        _ => &[4, 3, 5],
    }
}

/// Giro `e^{+2 pi i k / 480}` (la FFT inversa usa el conjugado de la tabla directa).
#[inline(always)]
pub(super) fn tw(k: usize) -> Cpx {
    Cpx { r: t::FFT_TWIDDLES[2 * k], i: -t::FFT_TWIDDLES[2 * k + 1] }
}

#[inline(always)]
pub(super) fn cmul(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r * b.r - a.i * b.i, i: a.r * b.i + a.i * b.r }
}

#[inline(always)]
pub(super) fn cadd(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r + b.r, i: a.i + b.i }
}

#[inline(always)]
pub(super) fn csub(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r - b.r, i: a.i - b.i }
}

/// `i * z`.
#[inline(always)]
pub(super) fn cj(z: Cpx) -> Cpx {
    Cpx { r: -z.i, i: z.r }
}

#[inline(always)]
pub(super) fn cscale(z: Cpx, s: f32) -> Cpx {
    Cpx { r: z.r * s, i: z.i * s }
}

/// Una etapa de la FFT: radix, tamano del bloque interior y giros `[(q - 1) * m + k]`, con las
/// partes reales y las imaginarias por separado, como los datos.
pub(super) struct Stage {
    p: usize,
    m: usize,
    twr: Vec<f32>,
    twi: Vec<f32>,
}

/// Plan de una MDCT inversa de `1920 >> shift` muestras: permutacion de entrada de la FFT,
/// giros de cada etapa y de las rotaciones previa y posterior.
pub(super) struct MdctPlan {
    pub(super) n4: usize,
    pub(super) perm: Vec<u16>,
    /// De la interior a la exterior.
    pub(super) stages: Vec<Stage>,
    /// `(t[i << shift], t[(n4 - i) << shift])` para `i < n4`.
    pub(super) rot: Vec<(f32, f32)>,
}

impl MdctPlan {
    pub(super) fn new(shift: usize) -> MdctPlan {
        let n = 1920 >> shift;
        let n4 = n >> 2;
        let factors = factors_for(n4);
        // Permutacion: la misma recursion que el diezmado en el tiempo, sobre indices.
        fn rec(out: &mut [u16], base: usize, stride: usize, factors: &[usize], n: usize) {
            let p = factors[0];
            let m = n / p;
            if m == 1 {
                for j in 0..p {
                    out[j] = (base + j * stride) as u16;
                }
            } else {
                for q in 0..p {
                    rec(&mut out[q * m..q * m + m], base + q * stride, stride * p, &factors[1..], m);
                }
            }
        }
        let mut perm = vec![0u16; n4];
        rec(&mut perm, 0, 1, factors, n4);
        let mut stages = Vec::new();
        let mut size = 1;
        for &p in factors.iter().rev() {
            let m = size;
            size *= p;
            let step = 480 / size;
            let mut tws = Vec::with_capacity((p - 1) * m);
            for q in 1..p {
                for k in 0..m {
                    tws.push(tw(q * k * step));
                }
            }
            stages.push(Stage { p, m, twr: tws.iter().map(|w| w.r).collect(), twi: tws.iter().map(|w| w.i).collect() });
        }
        let trig = &t::MDCT_TWIDDLES;
        let rot = (0..n4).map(|i| (trig[i << shift], trig[(n4 - i) << shift])).collect();
        MdctPlan { n4, perm, stages, rot }
    }

    /// La FFT inversa de `n4` puntos, con la entrada ya en el orden de `perm`: partes reales en
    /// `re` e imaginarias en `im`. Con `simd`, las mariposas van de varias en varias
    /// ([`fft_butterflies`]) y salen las mismas muestras.
    #[inline(always)]
    pub(super) fn fft(&self, re: &mut [f32], im: &mut [f32], simd: Option<Avx2>) {
        let (re, im) = (&mut re[..self.n4], &mut im[..self.n4]);
        for s in &self.stages {
            if s.p == 5 && s.m == 1 {
                first_stage(s, re, im);
                continue;
            }
            let size = s.p * s.m;
            for (re, im) in re.chunks_exact_mut(size).zip(im.chunks_exact_mut(size)) {
                let done = simd.map_or(0, |token| fft_butterflies(token, s.p, s.m, re, im, &s.twr, &s.twi));
                butterflies(s, re, im, done);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn ifft(&self, data: &mut [Cpx]) {
        let mut re: Vec<f32> = data.iter().map(|c| c.r).collect();
        let mut im: Vec<f32> = data.iter().map(|c| c.i).collect();
        self.fft(&mut re, &mut im, Avx2::detect());
        for (c, (r, i)) in data.iter_mut().zip(re.into_iter().zip(im)) {
            *c = Cpx { r, i };
        }
    }
}

/// Las mariposas de una etapa en un bloque de `p * m` complejos, desde `from`, de una en una.
#[inline(always)]
fn butterflies(stage: &Stage, re: &mut [f32], im: &mut [f32], from: usize) {
    let (p, m, twr, twi) = (stage.p, stage.m, &stage.twr[..], &stage.twi[..]);
    macro_rules! get {
        ($at:expr) => {{
            let at = $at;
            Cpx { r: re[at], i: im[at] }
        }};
    }
    macro_rules! put {
        ($at:expr, $v:expr) => {{
            let (at, v) = ($at, $v);
            re[at] = v.r;
            im[at] = v.i;
        }};
    }
    macro_rules! turn {
        ($at:expr) => {{
            let at = $at;
            Cpx { r: twr[at], i: twi[at] }
        }};
    }
    match p {
        2 => {
            for k in from..m {
                let a0 = get!(k);
                let a1 = cmul(get!(m + k), turn!(k));
                put!(k, cadd(a0, a1));
                put!(m + k, csub(a0, a1));
            }
        }
        3 => {
            const S3: f32 = 0.866_025_4;
            for k in from..m {
                let a0 = get!(k);
                let a1 = cmul(get!(m + k), turn!(k));
                let a2 = cmul(get!(2 * m + k), turn!(m + k));
                let s = cadd(a1, a2);
                let d = csub(a1, a2);
                let mm = csub(a0, cscale(s, 0.5));
                let jd = cj(cscale(d, S3));
                put!(k, cadd(a0, s));
                put!(m + k, cadd(mm, jd));
                put!(2 * m + k, csub(mm, jd));
            }
        }
        4 => {
            for k in from..m {
                let a0 = get!(k);
                let a1 = cmul(get!(m + k), turn!(k));
                let a2 = cmul(get!(2 * m + k), turn!(m + k));
                let a3 = cmul(get!(3 * m + k), turn!(2 * m + k));
                let t0 = cadd(a0, a2);
                let t1 = csub(a0, a2);
                let t2 = cadd(a1, a3);
                let t3 = cj(csub(a1, a3));
                put!(k, cadd(t0, t2));
                put!(2 * m + k, csub(t0, t2));
                put!(m + k, cadd(t1, t3));
                put!(3 * m + k, csub(t1, t3));
            }
        }
        _ => {
            for k in from..m {
                let a = [
                    get!(k),
                    cmul(get!(m + k), turn!(k)),
                    cmul(get!(2 * m + k), turn!(m + k)),
                    cmul(get!(3 * m + k), turn!(2 * m + k)),
                    cmul(get!(4 * m + k), turn!(3 * m + k)),
                ];
                for (q, y) in radix5(a).into_iter().enumerate() {
                    put!(q * m + k, y);
                }
            }
        }
    }
}

/// La mariposa de radix 5 sobre las ramas ya giradas.
#[inline(always)]
fn radix5([a0, a1, a2, a3, a4]: [Cpx; 5]) -> [Cpx; 5] {
    const C1: f32 = 0.309_017;
    const C2: f32 = -0.809_017;
    const S1: f32 = 0.951_056_5;
    const S2: f32 = 0.587_785_24;
    let s1 = cadd(a1, a4);
    let d1 = csub(a1, a4);
    let s2 = cadd(a2, a3);
    let d2 = csub(a2, a3);
    let r1 = cadd(a0, cadd(cscale(s1, C1), cscale(s2, C2)));
    let r2 = cadd(a0, cadd(cscale(s1, C2), cscale(s2, C1)));
    let i1 = cj(cadd(cscale(d1, S1), cscale(d2, S2)));
    let i2 = cj(csub(cscale(d1, S2), cscale(d2, S1)));
    [cadd(a0, cadd(s1, s2)), cadd(r1, i1), cadd(r2, i2), csub(r2, i2), csub(r1, i1)]
}

/// La primera etapa, de radix 5 con `m` = 1: muchos bloques de cinco, sin indices que comprobar.
/// Sus giros son todos `tw(0)`, pero se multiplica igual, como en [`butterflies`].
#[inline(always)]
fn first_stage(stage: &Stage, re: &mut [f32], im: &mut [f32]) {
    if let (Some(twr), Some(twi)) = (stage.twr.first_chunk::<4>(), stage.twi.first_chunk::<4>()) {
        let turn = |q: usize| Cpx { r: twr[q], i: twi[q] };
        for (re, im) in re.as_chunks_mut::<5>().0.iter_mut().zip(im.as_chunks_mut::<5>().0) {
            let at = |q: usize| Cpx { r: re[q], i: im[q] };
            let y = radix5([at(0), cmul(at(1), turn(0)), cmul(at(2), turn(1)), cmul(at(3), turn(2)), cmul(at(4), turn(3))]);
            for q in 0..5 {
                re[q] = y[q].r;
                im[q] = y[q].i;
            }
        }
    }
}

pub(super) fn mdct_plans() -> &'static [MdctPlan; 4] {
    static PLANS: std::sync::OnceLock<[MdctPlan; 4]> = std::sync::OnceLock::new();
    PLANS.get_or_init(|| [MdctPlan::new(0), MdctPlan::new(1), MdctPlan::new(2), MdctPlan::new(3)])
}

/// MDCT inversa de `input` (coeficientes con paso `stride`) sobre `out[base..]`, con solapamiento
/// de `OVERLAP` muestras y la ventana del modo. `shift` reduce el tamano (0 = 1920).
pub(super) fn mdct_backward(input: &[f32], out: &mut [f32], base: usize, shift: usize, stride: usize, ms: &mut MdctScratch) {
    match ms.simd {
        Some(token) => mdct_avx2(token, input, out, base, shift, stride, ms),
        None => mdct_body(input, out, base, shift, stride, ms),
    }
}

rsm_arch::simd_fn! {
    /// [`mdct_body`] compilado con AVX2: las rotaciones y la ventana, las mismas operaciones de
    /// ocho en ocho.
    fn mdct_avx2(Avx2; input: &[f32], out: &mut [f32], base: usize, shift: usize, stride: usize, ms: &mut MdctScratch) {
        mdct_body(input, out, base, shift, stride, ms);
    }
}

#[inline(always)]
fn mdct_body(input: &[f32], out: &mut [f32], base: usize, shift: usize, stride: usize, ms: &mut MdctScratch) {
    let plan = &mdct_plans()[shift];
    let n = 1920 >> shift;
    let n2 = n >> 1;
    let n4 = n >> 2;
    let sine = 2.0 * std::f32::consts::PI * 0.125 / n as f32;
    // Prerrotacion, escrita ya en el orden de entrada de la FFT.
    let MdctScratch { re, im, g, simd } = ms;
    let (re, im) = (&mut re[..n4], &mut im[..n4]);
    for ((r, m), &p) in re.iter_mut().zip(im.iter_mut()).zip(plan.perm.iter()) {
        let i = usize::from(p);
        let x1 = input[2 * stride * i];
        let x2 = input[stride * (n2 - 1) - 2 * stride * i];
        let (a, b) = plan.rot[i];
        let yr = -x2 * a + x1 * b;
        let yi = -x2 * b - x1 * a;
        *r = yr - yi * sine;
        *m = yi + yr * sine;
    }
    plan.fft(re, im, *simd);
    // Posrotacion y reordenacion: g[2i] = -re(f[i]), g[2i+1] = im/re de la mitad opuesta.
    for (i, (r, m)) in re.iter_mut().zip(im.iter_mut()).enumerate() {
        let (a, b) = plan.rot[i];
        let yr = *r * a - *m * b;
        let yi = *m * a + *r * b;
        *r = yr - yi * sine;
        *m = yi + yr * sine;
    }
    let g = &mut g[..n2];
    for ((pair, &r), &m) in g.as_chunks_mut::<2>().0.iter_mut().zip(re.iter()).zip(im.iter().rev()) {
        // fr(n2 - 1 - 2i): indice impar => parte imaginaria del complejo (n2 - 1 - 2i) / 2.
        *pair = [-r, m];
    }
    let win = &t::WINDOW;
    let ov = OVERLAP;
    let o = base - (n2 - ov) / 2;
    let half = n4 - ov / 2;
    // Primera mitad: la parte sin solapamiento se copia invertida; la del solapamiento se suma
    // ventaneada en los dos extremos.
    for i in 0..half {
        out[o + n2 - 1 - i] = g[n4 - 1 - i];
    }
    for j in 0..ov / 2 {
        let x1 = g[n4 - 1 - half - j];
        out[o + half + j] += -win[j] * x1;
        out[o + n2 - 1 - half - j] += win[ov - 1 - j] * x1;
    }
    for i in 0..half {
        out[o + n2 + i] = g[n4 + i];
    }
    for j in 0..ov / 2 {
        let x2 = g[n4 + half + j];
        out[o + n - 1 - half - j] = win[j] * x2;
        out[o + n2 + half + j] = win[ov - 1 - j] * x2;
    }
}

/// Filtro de peine del posfiltro, en el sitio (`y` = `x` = `buf[off..]`): como en la referencia,
/// las muestras ya filtradas alimentan las siguientes.
#[allow(clippy::too_many_arguments)]
pub(super) fn comb_filter(buf: &mut [f32], off: usize, t0: usize, t1: usize, n: usize, g0: f32, g1: f32, tapset0: usize, tapset1: usize, overlap: usize) {
    if off < t0.max(t1) + 2 || off + n > buf.len() {
        return;
    }
    let g00 = g0 * COMB_GAINS[tapset0][0];
    let g01 = g0 * COMB_GAINS[tapset0][1];
    let g02 = g0 * COMB_GAINS[tapset0][2];
    let g10 = g1 * COMB_GAINS[tapset1][0];
    let g11 = g1 * COMB_GAINS[tapset1][1];
    let g12 = g1 * COMB_GAINS[tapset1][2];
    for i in 0..overlap.min(n) {
        let k = off + i;
        let w = t::WINDOW[i];
        let f = w * w;
        let a = 1.0 - f;
        buf[k] = buf[k]
            + a * g00 * buf[k - t0]
            + a * g01 * buf[k - t0 - 1]
            + a * g01 * buf[k - t0 + 1]
            + a * g02 * buf[k - t0 - 2]
            + a * g02 * buf[k - t0 + 2]
            + f * g10 * buf[k - t1]
            + f * g11 * buf[k - t1 - 1]
            + f * g11 * buf[k - t1 + 1]
            + f * g12 * buf[k - t1 - 2]
            + f * g12 * buf[k - t1 + 2];
    }
    // Cada muestra lee como mucho la de `t1 - 2` atras: en tramos de `t1 - 2` (o menos), lo que
    // lee ya esta calculado y el tramo se hace de una vez (las mismas operaciones).
    if t1 < 3 {
        // Sin periodo (`t1` es al menos 15 con el filtro activo): muestra a muestra.
        for i in overlap..n {
            let k = off + i;
            buf[k] = buf[k] + g10 * buf[k - t1] + g11 * buf[k - t1 - 1] + g11 * buf[k - t1 + 1] + g12 * buf[k - t1 - 2] + g12 * buf[k - t1 + 2];
        }
        return;
    }
    let step = t1 - 2;
    let simd = Avx2::detect();
    let mut i = overlap.min(n);
    while i < n {
        let len = step.min(n - i);
        let k = off + i;
        let (past, cur) = buf.split_at_mut(k);
        let src = &past[k - t1 - 2..];
        let cur = &mut cur[..len];
        let done = simd.map_or(0, |token| comb_run(token, cur, src, &[g10, g11, g12]));
        for (j, x) in cur.iter_mut().enumerate().skip(done) {
            let s = &src[j..j + 5];
            *x = *x + g10 * s[2] + g11 * s[1] + g11 * s[3] + g12 * s[0] + g12 * s[4];
        }
        i += len;
    }
}
