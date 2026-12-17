//! Capa CELT de Opus (RFC 6716, seccion 4.3): codificacion por transformada con energia por
//! bandas y cuantificacion vectorial piramidal, en coma flotante, para el modo de 48 kHz.
// El codigo sigue los indices de la especificacion; los bucles por indice son deliberados.
#![allow(clippy::needless_range_loop)]

use super::celt_tables as t;
use super::range::{BITRES, RangeDecoder, ilog};

pub const NB_EBANDS: usize = 21;
const OVERLAP: usize = 120;
const MAX_PERIOD: usize = 1024;
const DECODE_BUFFER_SIZE: usize = 2048;
const LPC_ORDER: usize = 24;
const SHORT_MDCT_SIZE: usize = 120;
const MAX_LM: usize = 3;
const MAX_FINE_BITS: i32 = 8;
const FINE_OFFSET: i32 = 21;
const QTHETA_OFFSET: i32 = 4;
const QTHETA_OFFSET_TWOPHASE: i32 = 16;
const ALLOC_STEPS: i32 = 6;
const LOG_MAX_PSEUDO: usize = 6;
const COMBFILTER_MINPERIOD: usize = 15;
const SPREAD_NONE: i32 = 0;
const SPREAD_NORMAL: i32 = 2;
const SPREAD_AGGRESSIVE: i32 = 3;
const PREEMPH: f32 = 0.850_006_1;
/// Ancho maximo de una banda (la ultima, con 8 bloques cortos).
const MAX_BAND: usize = 176;
const N_MAX: usize = SHORT_MDCT_SIZE << MAX_LM;

const TRIM_ICDF: [u8; 11] = [126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0];
const SPREAD_ICDF: [u8; 4] = [25, 23, 2, 0];
const TAPSET_ICDF: [u8; 3] = [2, 1, 0];
const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];
const TF_SELECT_TABLE: [[i8; 8]; 4] = [[0, -1, 0, -1, 0, -1, 0, -1], [0, -1, 0, -2, 1, 0, 1, -1], [0, -2, 0, -3, 2, 0, 1, -1], [0, -2, 0, -3, 3, 0, 1, -1]];
const PRED_COEF: [f32; 4] = [29440.0 / 32768.0, 26112.0 / 32768.0, 21248.0 / 32768.0, 16384.0 / 32768.0];
const BETA_COEF: [f32; 4] = [30147.0 / 32768.0, 22282.0 / 32768.0, 12124.0 / 32768.0, 6554.0 / 32768.0];
const BETA_INTRA: f32 = 4915.0 / 32768.0;
const COMB_GAINS: [[f32; 3]; 3] = [[0.306_640_63, 0.217_041_02, 0.129_638_67], [0.463_867_2, 0.268_066_4, 0.0], [0.799_804_7, 0.100_097_656, 0.0]];
const ORDERY_TABLE: [usize; 30] = [1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5];

#[inline]
fn ebands(i: usize) -> i32 {
    i32::from(t::EBANDS[i])
}

#[inline]
fn lcg_rand(seed: u32) -> u32 {
    1664525u32.wrapping_mul(seed).wrapping_add(1013904223)
}

#[inline]
fn frac_mul16(a: i32, b: i32) -> i32 {
    (16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

fn bitexact_cos(x: i32) -> i32 {
    let tmp = (4096 + x * x) >> 13;
    let x2 = tmp;
    let x2 = (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)));
    1 + x2
}

fn bitexact_log2tan(isin: i32, icos: i32) -> i32 {
    let lc = ilog(icos as u32);
    let ls = ilog(isin as u32);
    let icos = icos << (15 - lc);
    let isin = isin << (15 - ls);
    (ls - lc) * (1 << 11) + frac_mul16(isin, frac_mul16(isin, -2597) + 7932) - frac_mul16(icos, frac_mul16(icos, -2597) + 7932)
}

fn isqrt32(v: u32) -> u32 {
    if v == 0 {
        return 0;
    }
    let mut x = (f64::from(v)).sqrt() as u32;
    while u64::from(x) * u64::from(x) > u64::from(v) {
        x -= 1;
    }
    while u64::from(x + 1) * u64::from(x + 1) <= u64::from(v) {
        x += 1;
    }
    x
}

fn get_pulses(i: i32) -> i32 {
    if i < 8 { i } else { (8 + (i & 7)) << ((i >> 3) - 1) }
}

fn cache_for(band: usize, lm: i32) -> &'static [u8] {
    let idx = ((lm + 1) as usize) * NB_EBANDS + band;
    let start = t::CACHE_INDEX.get(idx).copied().unwrap_or(-1);
    if start < 0 { &[0] } else { &t::CACHE_BITS[start as usize..] }
}

fn bits2pulses(band: usize, lm: i32, bits: i32) -> i32 {
    let cache = cache_for(band, lm);
    let mut lo = 0usize;
    let mut hi = usize::from(cache[0]);
    let bits = bits - 1;
    for _ in 0..LOG_MAX_PSEUDO {
        let mid = (lo + hi + 1) >> 1;
        if i32::from(cache[mid]) >= bits {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let lo_bits = if lo == 0 { -1 } else { i32::from(cache[lo]) };
    if bits - lo_bits <= i32::from(cache[hi]) - bits { lo as i32 } else { hi as i32 }
}

fn pulses2bits(band: usize, lm: i32, pulses: i32) -> i32 {
    if pulses == 0 { 0 } else { i32::from(cache_for(band, lm)[pulses as usize]) + 1 }
}

// ---------------------------------------------------------------------------------------
// Energia

fn laplace_decode(rd: &mut RangeDecoder, fs0: u32, decay: u32) -> i32 {
    const MINP: u32 = 1;
    const NMIN: u32 = 16;
    let mut val = 0i32;
    let mut fl = 0u32;
    let mut fs = fs0;
    let fm = rd.decode_bin(15);
    if fm >= fs {
        val += 1;
        fl = fs;
        let ft = 32768u32.saturating_sub(MINP * (2 * NMIN)).saturating_sub(fs);
        fs = ((ft * (16384 - decay.min(16384))) >> 15) + MINP;
        while fs > MINP && fm >= fl + 2 * fs {
            fs *= 2;
            fl += fs;
            fs = (((fs - 2 * MINP) * decay) >> 15) + MINP;
            val += 1;
        }
        if fs <= MINP {
            let di = (fm - fl) >> 1;
            val += di as i32;
            fl += 2 * di * MINP;
        }
        if fm < fl + fs {
            val = -val;
        } else {
            fl += fs;
        }
    }
    let fh = (fl + fs).min(32768);
    rd.update(fl.min(fh.saturating_sub(1)), fh, 32768);
    val
}

// ---------------------------------------------------------------------------------------
// PVQ

/// V(N, K): numero de vectores de N enteros con suma de valores absolutos K.
struct Pvq {
    table: Vec<u64>,
    k1: usize,
}

impl Pvq {
    fn fill(&mut self, n: usize, k: usize) {
        self.k1 = k + 1;
        self.table.clear();
        self.table.resize((n + 1) * self.k1, 0);
        self.table[0] = 1;
        for nn in 1..=n {
            self.table[nn * self.k1] = 1;
            for kk in 1..=k {
                let a = self.table[(nn - 1) * self.k1 + kk];
                let b = self.table[nn * self.k1 + kk - 1];
                let c = self.table[(nn - 1) * self.k1 + kk - 1];
                self.table[nn * self.k1 + kk] = a.saturating_add(b).saturating_add(c);
            }
        }
    }

    #[inline]
    fn v(&self, n: usize, k: usize) -> u64 {
        self.table[n * self.k1 + k]
    }

    fn decode(&mut self, y: &mut [i32], k: usize, rd: &mut RangeDecoder) {
        let n = y.len();
        self.fill(n, k);
        let total = self.v(n, k).min(u64::from(u32::MAX));
        let mut i = u64::from(rd.uint(total as u32));
        let mut k = k;
        for j in 0..n {
            let a = self.v(n - j - 1, k);
            let b = self.v(n - j, k);
            let mut p = a.saturating_add(b) / 2;
            let sgn = if i < p {
                1
            } else {
                i -= p;
                -1
            };
            let k0 = k;
            p = p.saturating_sub(self.v(n - j - 1, k));
            while p > i && k > 0 {
                k -= 1;
                p = p.saturating_sub(self.v(n - j - 1, k));
            }
            y[j] = sgn * (k0 - k) as i32;
            i = i.saturating_sub(p);
        }
    }
}

fn exp_rotation1(x: &mut [f32], len: usize, stride: usize, c: f32, s: f32) {
    if len <= stride {
        return;
    }
    for i in 0..len - stride {
        let x1 = x[i];
        let x2 = x[i + stride];
        x[i + stride] = c * x2 + s * x1;
        x[i] = c * x1 - s * x2;
    }
    if len > 2 * stride {
        for i in (0..=len - 2 * stride - 1).rev() {
            let x1 = x[i];
            let x2 = x[i + stride];
            x[i + stride] = c * x2 + s * x1;
            x[i] = c * x1 - s * x2;
        }
    }
}

fn exp_rotation(x: &mut [f32], len: usize, dir: i32, stride: usize, k: i32, spread: i32) {
    const SPREAD_FACTOR: [i32; 3] = [15, 10, 5];
    if 2 * k >= len as i32 || spread == SPREAD_NONE {
        return;
    }
    let factor = SPREAD_FACTOR[(spread - 1) as usize];
    let gain = len as f32 / (len as i32 + factor * k) as f32;
    let theta = 0.5 * gain * gain;
    let c = (0.5 * std::f32::consts::PI * theta).cos();
    let s = (0.5 * std::f32::consts::PI * (1.0 - theta)).cos();
    let mut stride2 = 0;
    if len >= 8 * stride {
        stride2 = 1;
        while (stride2 * stride2 + stride2) * stride + (stride >> 2) < len {
            stride2 += 1;
        }
    }
    let l = len / stride;
    for i in 0..stride {
        let xs = &mut x[i * l..i * l + l];
        if dir < 0 {
            if stride2 != 0 {
                exp_rotation1(xs, l, stride2, s, c);
            }
            exp_rotation1(xs, l, 1, c, s);
        } else {
            exp_rotation1(xs, l, 1, c, -s);
            if stride2 != 0 {
                exp_rotation1(xs, l, stride2, s, -c);
            }
        }
    }
}

fn renormalise_vector(x: &mut [f32], gain: f32) {
    let e: f32 = 1e-15 + x.iter().map(|v| v * v).sum::<f32>();
    let g = gain / e.sqrt();
    for v in x.iter_mut() {
        *v *= g;
    }
}

fn extract_collapse_mask(iy: &[i32], b: usize) -> u32 {
    if b <= 1 {
        return 1;
    }
    let n0 = iy.len() / b;
    let mut mask = 0u32;
    for i in 0..b {
        if iy[i * n0..i * n0 + n0].iter().any(|&v| v != 0) {
            mask |= 1 << i;
        }
    }
    mask
}

fn haar1(x: &mut [f32], n0: usize, stride: usize) {
    let n0 = n0 >> 1;
    let s = std::f32::consts::FRAC_1_SQRT_2;
    for i in 0..stride {
        for j in 0..n0 {
            let a = s * x[stride * 2 * j + i];
            let b = s * x[stride * (2 * j + 1) + i];
            x[stride * 2 * j + i] = a + b;
            x[stride * (2 * j + 1) + i] = a - b;
        }
    }
}

fn deinterleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32; MAX_BAND]) {
    let n = n0 * stride;
    if hadamard {
        let ordery = &ORDERY_TABLE[stride - 2..];
        for i in 0..stride {
            for j in 0..n0 {
                tmp[ordery[i] * n0 + j] = x[j * stride + i];
            }
        }
    } else {
        for i in 0..stride {
            for j in 0..n0 {
                tmp[i * n0 + j] = x[j * stride + i];
            }
        }
    }
    x[..n].copy_from_slice(&tmp[..n]);
}

fn interleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32; MAX_BAND]) {
    let n = n0 * stride;
    if hadamard {
        let ordery = &ORDERY_TABLE[stride - 2..];
        for i in 0..stride {
            for j in 0..n0 {
                tmp[j * stride + i] = x[ordery[i] * n0 + j];
            }
        }
    } else {
        for i in 0..stride {
            for j in 0..n0 {
                tmp[j * stride + i] = x[i * n0 + j];
            }
        }
    }
    x[..n].copy_from_slice(&tmp[..n]);
}

fn compute_qn(n: i32, b: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
    const EXP2_TABLE8: [i32; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
    let mut n2 = 2 * n - 1;
    if stereo && n == 2 {
        n2 -= 1;
    }
    let mut qb = (b - pulse_cap - (4 << BITRES)).min((b + n2 * offset) / n2);
    qb = qb.min(8 << BITRES);
    if qb < (1 << BITRES >> 1) {
        1
    } else {
        let qn = EXP2_TABLE8[(qb & 7) as usize] >> (14 - (qb >> BITRES));
        ((qn + 1) >> 1) << 1
    }
}

fn stereo_merge(x: &mut [f32], y: &mut [f32], mid: f32) {
    let mut xp = 0f32;
    let mut side = 0f32;
    for (a, b) in x.iter().zip(y.iter()) {
        xp += a * b;
        side += b * b;
    }
    xp *= mid;
    let mid2 = mid;
    let el = mid2 * mid2 + side - 2.0 * xp;
    let er = mid2 * mid2 + side + 2.0 * xp;
    if er < 6e-4 || el < 6e-4 {
        y.copy_from_slice(x);
        return;
    }
    let lgain = 1.0 / el.sqrt();
    let rgain = 1.0 / er.sqrt();
    for (a, b) in x.iter_mut().zip(y.iter_mut()) {
        let l = mid * *a;
        let r = *b;
        *a = lgain * (l - r);
        *b = rgain * (l + r);
    }
}

/// Lo que comparten todas las bandas de una trama durante la decodificacion de PVQ.
struct BandCtx<'a, 'b> {
    rd: &'a mut RangeDecoder<'b>,
    pvq: &'a mut Pvq,
    remaining_bits: i32,
    seed: u32,
    spread: i32,
    intensity: usize,
    tf_change: i32,
    band: usize,
    iy: &'a mut [i32; MAX_BAND],
    tmp: &'a mut [f32; MAX_BAND],
}

#[allow(clippy::too_many_arguments)]
fn quant_band(
    cx: &mut BandCtx,
    x: &mut [f32],
    y: Option<&mut [f32]>,
    n: usize,
    b: i32,
    big_b: usize,
    mut lowband: Option<&mut [f32]>,
    lm: i32,
    lowband_out: Option<&mut [f32]>,
    level: i32,
    gain: f32,
    mut fill: u32,
) -> u32 {
    let i = cx.band;
    let n0 = n;
    let mut n_b = n / big_b.max(1);
    let mut b_blocks = big_b;
    let long_blocks = big_b == 1;
    let mut b0 = big_b;
    let mut time_divide = 0;
    let mut recombine = 0;
    let stereo = y.is_some();
    let mut tf_change = cx.tf_change;

    if n == 1 {
        let decode_sign = |cx: &mut BandCtx, v: &mut f32| {
            let mut sign = 0;
            if cx.remaining_bits >= 1 << BITRES {
                sign = cx.rd.bits(1);
                cx.remaining_bits -= 1 << BITRES;
            }
            *v = if sign != 0 { -1.0 } else { 1.0 };
        };
        decode_sign(cx, &mut x[0]);
        if let Some(y) = y {
            decode_sign(cx, &mut y[0]);
        }
        if let Some(lo) = lowband_out {
            lo[0] = x[0];
        }
        return 1;
    }

    if !stereo && level == 0 {
        if tf_change > 0 {
            recombine = tf_change;
        }
        const BIT_INTERLEAVE: [u32; 16] = [0, 1, 1, 1, 2, 3, 3, 3, 2, 3, 3, 3, 2, 3, 3, 3];
        for k in 0..recombine {
            if let Some(lb) = lowband.as_deref_mut() {
                haar1(lb, n >> k, 1 << k);
            }
            fill = BIT_INTERLEAVE[(fill & 0xF) as usize] | (BIT_INTERLEAVE[((fill >> 4) & 0xF) as usize] << 2);
        }
        b_blocks >>= recombine;
        n_b <<= recombine;
        while (n_b & 1) == 0 && tf_change < 0 {
            if let Some(lb) = lowband.as_deref_mut() {
                haar1(lb, n_b, b_blocks);
            }
            fill |= fill << b_blocks;
            b_blocks <<= 1;
            n_b >>= 1;
            time_divide += 1;
            tf_change += 1;
        }
        b0 = b_blocks;
        if b0 > 1
            && let Some(lb) = lowband.as_deref_mut()
        {
            deinterleave_hadamard(lb, n_b >> recombine, b0 << recombine, long_blocks, cx.tmp);
        }
    }
    let n_b0 = n_b;

    let cache = cache_for(i, lm);
    let mono_split = !stereo && lm != -1 && b > i32::from(cache[usize::from(cache[0])]) + 12 && n > 2;
    let mut cm;
    if mono_split {
        let half = n >> 1;
        let mut f = fill;
        if b_blocks == 1 {
            f = (f & 1) | (f << 1);
        }
        let bb = (b_blocks + 1) >> 1;
        let (xl, xr) = x[..n].split_at_mut(half);
        cm = split_band(cx, xl, xr, false, half, b, bb, b0, lowband, lm - 1, None, level, gain, f);
    } else if let Some(y) = y {
        cm = split_band(cx, &mut x[..n], &mut y[..n], true, n, b, b_blocks, b0, lowband, lm, lowband_out, level, gain, fill);
        return cm;
    } else {
        let mut q = bits2pulses(i, lm, b);
        let mut curr_bits = pulses2bits(i, lm, q);
        cx.remaining_bits -= curr_bits;
        while cx.remaining_bits < 0 && q > 0 {
            cx.remaining_bits += curr_bits;
            q -= 1;
            curr_bits = pulses2bits(i, lm, q);
            cx.remaining_bits -= curr_bits;
        }
        cm = 0;
        if q != 0 {
            let k = get_pulses(q);
            let iy = &mut cx.iy[..n];
            cx.pvq.decode(iy, k as usize, cx.rd);
            let ryy: f32 = iy.iter().map(|&v| (v * v) as f32).sum();
            let g = gain / ryy.max(1e-30).sqrt();
            for (o, &v) in x.iter_mut().zip(iy.iter()) {
                *o = g * v as f32;
            }
            exp_rotation(&mut x[..n], n, -1, b_blocks, k, cx.spread);
            cm = extract_collapse_mask(iy, b_blocks);
        } else {
            let cm_mask = ((1u64 << b_blocks) - 1) as u32;
            fill &= cm_mask;
            if fill == 0 {
                x[..n].fill(0.0);
            } else {
                match lowband.as_deref() {
                    None => {
                        for v in x.iter_mut().take(n) {
                            cx.seed = lcg_rand(cx.seed);
                            *v = ((cx.seed as i32) >> 20) as f32;
                        }
                        cm = cm_mask;
                    }
                    Some(lb) => {
                        for j in 0..n {
                            cx.seed = lcg_rand(cx.seed);
                            let tmp = if cx.seed & 0x8000 != 0 { 1.0 / 256.0 } else { -1.0 / 256.0 };
                            x[j] = lb.get(j).copied().unwrap_or(0.0) + tmp;
                        }
                        cm = fill;
                    }
                }
                renormalise_vector(&mut x[..n], gain);
            }
        }
    }

    if level == 0 {
        if b0 > 1 {
            interleave_hadamard(x, n_b0 >> recombine, b0 << recombine, long_blocks, cx.tmp);
        }
        let mut n_b = n_b0;
        let mut bb = b0;
        for _ in 0..time_divide {
            bb >>= 1;
            n_b <<= 1;
            cm |= cm >> bb;
            haar1(x, n_b, bb);
        }
        const BIT_DEINTERLEAVE: [u32; 16] = [0x00, 0x03, 0x0C, 0x0F, 0x30, 0x33, 0x3C, 0x3F, 0xC0, 0xC3, 0xCC, 0xCF, 0xF0, 0xF3, 0xFC, 0xFF];
        for k in 0..recombine {
            cm = BIT_DEINTERLEAVE[(cm & 0xF) as usize];
            haar1(x, n0 >> k, 1 << k);
        }
        bb <<= recombine;
        if let Some(lo) = lowband_out {
            let nn = (n0 as f32).sqrt();
            for j in 0..n0 {
                lo[j] = nn * x[j];
            }
        }
        cm &= ((1u64 << bb) - 1) as u32;
    }
    cm
}

/// Division de una banda en dos mitades (mono) o en medio y lado (estereo), con el angulo que
/// reparte los bits entre ellas.
#[allow(clippy::too_many_arguments)]
fn split_band(
    cx: &mut BandCtx,
    x: &mut [f32],
    y: &mut [f32],
    stereo: bool,
    n: usize,
    mut b: i32,
    b_blocks: usize,
    b0: usize,
    lowband: Option<&mut [f32]>,
    lm: i32,
    lowband_out: Option<&mut [f32]>,
    level: i32,
    gain: f32,
    mut fill: u32,
) -> u32 {
    let i = cx.band;
    let pulse_cap = i32::from(t::LOG_N[i]) + lm * (1 << BITRES);
    let offset = (pulse_cap >> 1) - if stereo && n == 2 { QTHETA_OFFSET_TWOPHASE } else { QTHETA_OFFSET };
    let mut qn = compute_qn(n as i32, b, offset, pulse_cap, stereo);
    if stereo && i >= cx.intensity {
        qn = 1;
    }
    let tell = cx.rd.tell_frac() as i32;
    let mut inv = false;
    let mut itheta: i32;
    if qn != 1 {
        if stereo && n > 2 {
            let p0 = 3;
            let x0 = qn / 2;
            let ft = (p0 * (x0 + 1) + x0) as u32;
            let fs = cx.rd.decode(ft) as i32;
            let xv = if fs < (x0 + 1) * p0 { fs / p0 } else { x0 + 1 + (fs - (x0 + 1) * p0) };
            let (fl, fh) = if xv <= x0 { (p0 * xv, p0 * (xv + 1)) } else { ((xv - 1 - x0) + (x0 + 1) * p0, (xv - x0) + (x0 + 1) * p0) };
            cx.rd.update(fl as u32, (fh as u32).min(ft), ft);
            itheta = xv;
        } else if b0 > 1 || stereo {
            itheta = cx.rd.uint((qn + 1) as u32) as i32;
        } else {
            let ft = ((qn >> 1) + 1) * ((qn >> 1) + 1);
            let fm = cx.rd.decode(ft as u32) as i32;
            let (fs, fl);
            if fm < (((qn >> 1) * ((qn >> 1) + 1)) >> 1) {
                itheta = (isqrt32(8 * fm as u32 + 1) as i32 - 1) >> 1;
                fs = itheta + 1;
                fl = (itheta * (itheta + 1)) >> 1;
            } else {
                itheta = (2 * (qn + 1) - isqrt32(8 * (ft - fm - 1) as u32 + 1) as i32) >> 1;
                fs = qn + 1 - itheta;
                fl = ft - (((qn + 1 - itheta) * (qn + 2 - itheta)) >> 1);
            }
            cx.rd.update(fl as u32, (fl + fs) as u32, ft as u32);
        }
        itheta = itheta * 16384 / qn;
    } else {
        if stereo {
            inv = if b > 2 << BITRES && cx.remaining_bits > 2 << BITRES { cx.rd.bit_logp(2) } else { false };
        }
        itheta = 0;
    }
    let qalloc = cx.rd.tell_frac() as i32 - tell;
    b -= qalloc;
    let orig_fill = fill;
    let (imid, iside, mut delta);
    if itheta == 0 {
        imid = 32767;
        iside = 0;
        fill &= ((1u64 << b_blocks) - 1) as u32;
        delta = -16384;
    } else if itheta == 16384 {
        imid = 0;
        iside = 32767;
        fill &= (((1u64 << b_blocks) - 1) << b_blocks) as u32;
        delta = 16384;
    } else {
        imid = bitexact_cos(itheta);
        iside = bitexact_cos(16384 - itheta);
        delta = frac_mul16(((n as i32) - 1) << 7, bitexact_log2tan(iside, imid));
    }
    let mid = imid as f32 / 32768.0;
    let side = iside as f32 / 32768.0;

    if n == 2 && stereo {
        let mut mbits = b;
        let mut sbits = 0;
        if itheta != 0 && itheta != 16384 {
            sbits = 1 << BITRES;
        }
        mbits -= sbits;
        let c = itheta > 8192;
        cx.remaining_bits -= qalloc + sbits;
        let mut sign = 0;
        if sbits != 0 {
            sign = cx.rd.bits(1) as i32;
        }
        let sign = (1 - 2 * sign) as f32;
        let cm;
        {
            let (x2, y2): (&mut [f32], &mut [f32]) = if c { (&mut *y, &mut *x) } else { (&mut *x, &mut *y) };
            cm = quant_band(cx, x2, None, n, mbits, b_blocks, lowband, lm, lowband_out, level, gain, orig_fill);
            y2[0] = -sign * x2[1];
            y2[1] = sign * x2[0];
        }
        x[0] *= mid;
        x[1] *= mid;
        y[0] *= side;
        y[1] *= side;
        for k in 0..2 {
            let tmp = x[k];
            x[k] = tmp - y[k];
            y[k] += tmp;
        }
        if inv {
            for v in y.iter_mut() {
                *v = -*v;
            }
        }
        return cm;
    }
    if b0 > 1 && !stereo && (itheta & 0x3fff) != 0 {
        if itheta > 8192 {
            delta -= delta >> (4 - lm);
        } else {
            delta = (delta + ((n as i32) << BITRES >> (5 - lm))).min(0);
        }
    }
    let mut mbits = b.min((b - delta) / 2).max(0);
    let mut sbits = b - mbits;
    cx.remaining_bits -= qalloc;
    let (lb_mid, lb_side): (Option<&mut [f32]>, Option<&mut [f32]>) = match lowband {
        Some(lb) if !stereo => {
            let (a, c) = lb.split_at_mut(n.min(lb.len()));
            (Some(a), if c.len() >= n { Some(&mut c[..n]) } else { None })
        }
        other => (other, None),
    };
    let (lo_out1, next_level) = if stereo { (lowband_out, level) } else { (None, level + 1) };
    let shift = if stereo { 0 } else { (b0 >> 1) as u32 };
    let mid_gain = if stereo { 1.0 } else { gain * mid };
    let mut rebalance = cx.remaining_bits;
    let mut cm;
    if mbits >= sbits {
        cm = quant_band(cx, x, None, n, mbits, b_blocks, lb_mid, lm, lo_out1, next_level, mid_gain, fill);
        rebalance = mbits - (rebalance - cx.remaining_bits);
        if rebalance > 3 << BITRES && itheta != 0 {
            sbits += rebalance - (3 << BITRES);
        }
        cm |= quant_band(cx, y, None, n, sbits, b_blocks, lb_side, lm, None, next_level, gain * side, fill >> b_blocks) << shift;
    } else {
        cm = quant_band(cx, y, None, n, sbits, b_blocks, lb_side, lm, None, next_level, gain * side, fill >> b_blocks) << shift;
        rebalance = sbits - (rebalance - cx.remaining_bits);
        if rebalance > 3 << BITRES && itheta != 16384 {
            mbits += rebalance - (3 << BITRES);
        }
        cm |= quant_band(cx, x, None, n, mbits, b_blocks, lb_mid, lm, lo_out1, next_level, mid_gain, fill);
    }
    if stereo {
        stereo_merge(x, y, mid);
        if inv {
            for v in y.iter_mut() {
                *v = -*v;
            }
        }
    }
    cm
}

// ---------------------------------------------------------------------------------------
// FFT y MDCT inversas

#[derive(Clone, Copy, Default)]
struct Cpx {
    r: f32,
    i: f32,
}

fn factors_for(n: usize) -> &'static [usize] {
    match n {
        480 => &[4, 4, 2, 3, 5],
        240 => &[4, 4, 3, 5],
        120 => &[4, 2, 3, 5],
        _ => &[4, 3, 5],
    }
}

/// Giro `e^{+2 pi i k / 480}` (la FFT inversa usa el conjugado de la tabla directa).
#[inline(always)]
fn tw(k: usize) -> Cpx {
    Cpx { r: t::FFT_TWIDDLES[2 * k], i: -t::FFT_TWIDDLES[2 * k + 1] }
}

#[inline(always)]
fn cmul(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r * b.r - a.i * b.i, i: a.r * b.i + a.i * b.r }
}

#[inline(always)]
fn cadd(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r + b.r, i: a.i + b.i }
}

#[inline(always)]
fn csub(a: Cpx, b: Cpx) -> Cpx {
    Cpx { r: a.r - b.r, i: a.i - b.i }
}

/// `i * z`.
#[inline(always)]
fn cj(z: Cpx) -> Cpx {
    Cpx { r: -z.i, i: z.r }
}

#[inline(always)]
fn cscale(z: Cpx, s: f32) -> Cpx {
    Cpx { r: z.r * s, i: z.i * s }
}

/// Plan de una MDCT inversa de `1920 >> shift` muestras: permutacion de entrada de la FFT,
/// giros de cada etapa y de las rotaciones previa y posterior.
struct MdctPlan {
    n4: usize,
    perm: Vec<u16>,
    /// Por etapa (de la interior a la exterior): radix, tamano del bloque y giros
    /// `[(q - 1) * m + k]`.
    stages: Vec<(usize, usize, Vec<Cpx>)>,
    /// `(t[i << shift], t[(n4 - i) << shift])` para `i < n4`.
    rot: Vec<(f32, f32)>,
}

impl MdctPlan {
    fn new(shift: usize) -> MdctPlan {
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
            stages.push((p, m, tws));
        }
        let trig = &t::MDCT_TWIDDLES;
        let rot = (0..n4).map(|i| (trig[i << shift], trig[(n4 - i) << shift])).collect();
        MdctPlan { n4, perm, stages, rot }
    }

    fn ifft(&self, data: &mut [Cpx]) {
        for (p, m, tws) in &self.stages {
            let (p, m) = (*p, *m);
            let size = p * m;
            for block in data[..self.n4].chunks_exact_mut(size) {
                match p {
                    2 => {
                        for k in 0..m {
                            let a0 = block[k];
                            let a1 = cmul(block[m + k], tws[k]);
                            block[k] = cadd(a0, a1);
                            block[m + k] = csub(a0, a1);
                        }
                    }
                    3 => {
                        const S3: f32 = 0.866_025_4;
                        for k in 0..m {
                            let a0 = block[k];
                            let a1 = cmul(block[m + k], tws[k]);
                            let a2 = cmul(block[2 * m + k], tws[m + k]);
                            let s = cadd(a1, a2);
                            let d = csub(a1, a2);
                            let mm = csub(a0, cscale(s, 0.5));
                            let jd = cj(cscale(d, S3));
                            block[k] = cadd(a0, s);
                            block[m + k] = cadd(mm, jd);
                            block[2 * m + k] = csub(mm, jd);
                        }
                    }
                    4 => {
                        for k in 0..m {
                            let a0 = block[k];
                            let a1 = cmul(block[m + k], tws[k]);
                            let a2 = cmul(block[2 * m + k], tws[m + k]);
                            let a3 = cmul(block[3 * m + k], tws[2 * m + k]);
                            let t0 = cadd(a0, a2);
                            let t1 = csub(a0, a2);
                            let t2 = cadd(a1, a3);
                            let t3 = cj(csub(a1, a3));
                            block[k] = cadd(t0, t2);
                            block[2 * m + k] = csub(t0, t2);
                            block[m + k] = cadd(t1, t3);
                            block[3 * m + k] = csub(t1, t3);
                        }
                    }
                    _ => {
                        const C1: f32 = 0.309_017;
                        const C2: f32 = -0.809_017;
                        const S1: f32 = 0.951_056_5;
                        const S2: f32 = 0.587_785_24;
                        for k in 0..m {
                            let a0 = block[k];
                            let a1 = cmul(block[m + k], tws[k]);
                            let a2 = cmul(block[2 * m + k], tws[m + k]);
                            let a3 = cmul(block[3 * m + k], tws[2 * m + k]);
                            let a4 = cmul(block[4 * m + k], tws[3 * m + k]);
                            let s1 = cadd(a1, a4);
                            let d1 = csub(a1, a4);
                            let s2 = cadd(a2, a3);
                            let d2 = csub(a2, a3);
                            let r1 = cadd(a0, cadd(cscale(s1, C1), cscale(s2, C2)));
                            let r2 = cadd(a0, cadd(cscale(s1, C2), cscale(s2, C1)));
                            let i1 = cj(cadd(cscale(d1, S1), cscale(d2, S2)));
                            let i2 = cj(csub(cscale(d1, S2), cscale(d2, S1)));
                            block[k] = cadd(a0, cadd(s1, s2));
                            block[m + k] = cadd(r1, i1);
                            block[4 * m + k] = csub(r1, i1);
                            block[2 * m + k] = cadd(r2, i2);
                            block[3 * m + k] = csub(r2, i2);
                        }
                    }
                }
            }
        }
    }
}

fn mdct_plans() -> &'static [MdctPlan; 4] {
    static PLANS: std::sync::OnceLock<[MdctPlan; 4]> = std::sync::OnceLock::new();
    PLANS.get_or_init(|| [MdctPlan::new(0), MdctPlan::new(1), MdctPlan::new(2), MdctPlan::new(3)])
}

/// MDCT inversa de `input` (coeficientes con paso `stride`) sobre `out[base..]`, con solapamiento
/// de `OVERLAP` muestras y la ventana del modo. `shift` reduce el tamano (0 = 1920).
fn mdct_backward(input: &[f32], out: &mut [f32], base: usize, shift: usize, stride: usize, ms: &mut MdctScratch) {
    let plan = &mdct_plans()[shift];
    let n = 1920 >> shift;
    let n2 = n >> 1;
    let n4 = n >> 2;
    let sine = 2.0 * std::f32::consts::PI * 0.125 / n as f32;
    // Prerrotacion, escrita ya en el orden de entrada de la FFT.
    let MdctScratch { f, f2, g } = ms;
    for i in 0..n4 {
        let x1 = input[2 * stride * i];
        let x2 = input[stride * (n2 - 1) - 2 * stride * i];
        let (a, b) = plan.rot[i];
        let yr = -x2 * a + x1 * b;
        let yi = -x2 * b - x1 * a;
        f2[i] = Cpx { r: yr - yi * sine, i: yi + yr * sine };
    }
    for (o, &p) in f[..n4].iter_mut().zip(plan.perm.iter()) {
        *o = f2[usize::from(p)];
    }
    plan.ifft(&mut f[..n4]);
    // Posrotacion y reordenacion: g[2i] = -re(f[i]), g[2i+1] = im/re de la mitad opuesta.
    for i in 0..n4 {
        let re = f[i].r;
        let im = f[i].i;
        let (a, b) = plan.rot[i];
        let yr = re * a - im * b;
        let yi = im * a + re * b;
        f[i] = Cpx { r: yr - yi * sine, i: yi + yr * sine };
    }
    for i in 0..n4 {
        g[2 * i] = -f[i].r;
        // fr(n2 - 1 - 2i): indice impar => parte imaginaria del complejo (n2 - 1 - 2i) / 2.
        g[2 * i + 1] = f[(n2 - 1 - 2 * i) >> 1].i;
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
fn comb_filter(buf: &mut [f32], off: usize, t0: usize, t1: usize, n: usize, g0: f32, g1: f32, tapset0: usize, tapset1: usize, overlap: usize) {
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
    for i in overlap..n {
        let k = off + i;
        buf[k] = buf[k] + g10 * buf[k - t1] + g11 * buf[k - t1 - 1] + g11 * buf[k - t1 + 1] + g12 * buf[k - t1 - 2] + g12 * buf[k - t1 + 2];
    }
}

// ---------------------------------------------------------------------------------------
// Decodificador

/// Memoria de trabajo de una trama, reutilizada para no rellenar de ceros decenas de KB cada vez.
struct Scratch {
    x: [[f32; N_MAX]; 2],
    freq: [f32; 2 * N_MAX],
    norm: [f32; N_MAX],
    norm2: [f32; N_MAX],
    lb: [f32; MAX_BAND],
    lb_out: [f32; MAX_BAND],
    iy: [i32; MAX_BAND],
    tmp: [f32; MAX_BAND],
    mdct: MdctScratch,
    imdct_out: [f32; N_MAX + OVERLAP + 512],
}

struct MdctScratch {
    f: [Cpx; 480],
    f2: [Cpx; 480],
    g: [f32; 960],
}

impl Scratch {
    fn new() -> Box<Scratch> {
        Box::new(Scratch {
            x: [[0.0; N_MAX]; 2],
            freq: [0.0; 2 * N_MAX],
            norm: [0.0; N_MAX],
            norm2: [0.0; N_MAX],
            lb: [0.0; MAX_BAND],
            lb_out: [0.0; MAX_BAND],
            iy: [0; MAX_BAND],
            tmp: [0.0; MAX_BAND],
            mdct: MdctScratch { f: [Cpx::default(); 480], f2: [Cpx::default(); 480], g: [0.0; 960] },
            imdct_out: [0.0; N_MAX + OVERLAP + 512],
        })
    }
}

pub struct CeltDecoder {
    /// Canales de salida.
    channels: usize,
    /// Canales del flujo (los fija el TOC de cada paquete).
    pub stream_channels: usize,
    pub start: usize,
    pub end: usize,
    pub rng: u32,
    last_pitch_index: usize,
    loss_count: u32,
    postfilter_period: usize,
    postfilter_period_old: usize,
    postfilter_gain: f32,
    postfilter_gain_old: f32,
    postfilter_tapset: usize,
    postfilter_tapset_old: usize,
    preemph_mem: [f32; 2],
    decode_mem: [Vec<f32>; 2],
    lpc: [[f32; LPC_ORDER]; 2],
    old_band_e: [f32; 2 * NB_EBANDS],
    old_log_e: [f32; 2 * NB_EBANDS],
    old_log_e2: [f32; 2 * NB_EBANDS],
    background_log_e: [f32; 2 * NB_EBANDS],
    pvq: Pvq,
    sc: Option<Box<Scratch>>,
}

impl CeltDecoder {
    pub fn new(channels: usize) -> CeltDecoder {
        let mut d = CeltDecoder {
            channels: channels.clamp(1, 2),
            stream_channels: channels.clamp(1, 2),
            start: 0,
            end: NB_EBANDS,
            rng: 0,
            last_pitch_index: 0,
            loss_count: 0,
            postfilter_period: 0,
            postfilter_period_old: 0,
            postfilter_gain: 0.0,
            postfilter_gain_old: 0.0,
            postfilter_tapset: 0,
            postfilter_tapset_old: 0,
            preemph_mem: [0.0; 2],
            decode_mem: [vec![0.0; DECODE_BUFFER_SIZE + OVERLAP], vec![0.0; DECODE_BUFFER_SIZE + OVERLAP]],
            lpc: [[0.0; LPC_ORDER]; 2],
            old_band_e: [0.0; 2 * NB_EBANDS],
            old_log_e: [-28.0; 2 * NB_EBANDS],
            old_log_e2: [-28.0; 2 * NB_EBANDS],
            background_log_e: [0.0; 2 * NB_EBANDS],
            pvq: Pvq { table: Vec::with_capacity((MAX_BAND + 1) * 129), k1: 1 },
            sc: Some(Scratch::new()),
        };
        d.reset();
        d
    }

    /// Estado inicial (OPUS_RESET_STATE): conserva canales, inicio y fin de bandas.
    pub fn reset(&mut self) {
        self.rng = 0;
        self.last_pitch_index = 0;
        self.loss_count = 0;
        self.postfilter_period = 0;
        self.postfilter_period_old = 0;
        self.postfilter_gain = 0.0;
        self.postfilter_gain_old = 0.0;
        self.postfilter_tapset = 0;
        self.postfilter_tapset_old = 0;
        self.preemph_mem = [0.0; 2];
        for m in self.decode_mem.iter_mut() {
            m.iter_mut().for_each(|v| *v = 0.0);
        }
        self.lpc = [[0.0; LPC_ORDER]; 2];
        self.old_band_e = [0.0; 2 * NB_EBANDS];
        self.old_log_e = [-28.0; 2 * NB_EBANDS];
        self.old_log_e2 = [-28.0; 2 * NB_EBANDS];
        self.background_log_e = [0.0; 2 * NB_EBANDS];
    }

    fn deemphasis(&mut self, pcm: &mut [f32], n: usize) {
        let cc = self.channels;
        for c in 0..cc {
            let mut m = self.preemph_mem[c];
            let base = DECODE_BUFFER_SIZE - n;
            for j in 0..n {
                let x = self.decode_mem[c][base + j];
                let tmp = x + m;
                m = PREEMPH * tmp;
                if j * cc + c < pcm.len() {
                    pcm[j * cc + c] = tmp * (1.0 / 32768.0);
                }
            }
            self.preemph_mem[c] = m;
        }
    }

    fn log2amp(&self, band_e: &mut [f32; 2 * NB_EBANDS], log_e: &[f32; 2 * NB_EBANDS], c_count: usize) {
        for c in 0..c_count {
            for i in 0..NB_EBANDS {
                band_e[i + c * NB_EBANDS] = if i >= self.start && i < self.end {
                    let lg = (log_e[i + c * NB_EBANDS] + f32::from(t::E_MEANS_Q4[i]) / 16.0).min(32.0);
                    lg.exp2()
                } else {
                    0.0
                };
            }
        }
    }

    /// Las muestras sintetizadas de `n` por canal ya estan al final de `decode_mem`.
    #[allow(clippy::too_many_arguments)]
    fn inverse_mdcts(&mut self, freq: &[f32], ms: &mut MdctScratch, x: &mut [f32], short_blocks: usize, n: usize, lm: usize, cc: usize) {
        let (n2, b) = if short_blocks > 0 { (SHORT_MDCT_SIZE, short_blocks) } else { (n, 1) };
        let shift = if short_blocks > 0 { MAX_LM } else { MAX_LM - lm };
        for c in 0..cc {
            // `x` lleva margen por delante; solo hace falta poner a cero donde la MDCT acumula.
            let pad = 512;
            x[pad..pad + OVERLAP].fill(0.0);
            for blk in 0..b {
                mdct_backward(&freq[blk + c * n2 * b..], x, pad + n2 * blk, shift, b, ms);
            }
            let out_start = DECODE_BUFFER_SIZE - n;
            let mem = &mut self.decode_mem[c];
            for j in 0..OVERLAP {
                mem[out_start + j] = x[pad + j] + mem[DECODE_BUFFER_SIZE + j];
            }
            mem[out_start + OVERLAP..out_start + n].copy_from_slice(&x[pad + OVERLAP..pad + n]);
            for j in 0..OVERLAP {
                mem[DECODE_BUFFER_SIZE + j] = x[pad + n + j];
            }
        }
    }

    /// Decodifica una trama de `frame_size` muestras (120, 240, 480 o 960) en `pcm` (flotante,
    /// entrelazado). Sin datos (o con 1 byte o menos) oculta la perdida.
    pub fn decode<'a>(&mut self, data: Option<&'a [u8]>, ext: Option<&mut RangeDecoder<'a>>, pcm: &mut [f32], frame_size: usize) -> Result<usize, ()> {
        let mut sc = self.sc.take().unwrap_or_else(Scratch::new);
        let r = self.decode_with(&mut sc, data, ext, pcm, frame_size);
        self.sc = Some(sc);
        r
    }

    fn decode_with<'a>(
        &mut self,
        sc: &mut Scratch,
        data: Option<&'a [u8]>,
        ext: Option<&mut RangeDecoder<'a>>,
        pcm: &mut [f32],
        frame_size: usize,
    ) -> Result<usize, ()> {
        let lm = match frame_size {
            120 => 0,
            240 => 1,
            480 => 2,
            960 => 3,
            _ => return Err(()),
        };
        let m = 1usize << lm;
        let n = m * SHORT_MDCT_SIZE;
        let cc = self.channels;
        let c_count = self.stream_channels;
        let len = data.map_or(0, <[u8]>::len);
        if len > 1275 {
            return Err(());
        }
        let eff_end = self.end.min(NB_EBANDS);
        let Some(data) = data.filter(|d| d.len() > 1) else {
            self.decode_lost(sc, pcm, n, lm);
            return Ok(frame_size);
        };
        let mut own;
        let rd: &mut RangeDecoder = match ext {
            Some(r) => r,
            None => {
                own = RangeDecoder::new(data);
                &mut own
            }
        };
        if c_count == 1 {
            for i in 0..NB_EBANDS {
                self.old_band_e[i] = self.old_band_e[i].max(self.old_band_e[NB_EBANDS + i]);
            }
        }
        let total_bits = (len * 8) as i32;
        let mut tell = rd.tell();
        let silence = if tell >= total_bits {
            true
        } else if tell == 1 {
            rd.bit_logp(15)
        } else {
            false
        };
        if silence {
            // Se consumen todos los bits que quedan.
            tell = len as i32 * 8;
            let _ = tell;
            rd.skip_to_end(total_bits);
            tell = rd.tell();
        }
        let mut postfilter_gain = 0f32;
        let mut postfilter_pitch = 0usize;
        let mut postfilter_tapset = 0usize;
        if self.start == 0 && tell + 16 <= total_bits {
            if rd.bit_logp(1) {
                let octave = rd.uint(6);
                postfilter_pitch = ((16u32 << octave) + rd.bits(4 + octave) - 1) as usize;
                let qg = rd.bits(3);
                if rd.tell() + 2 <= total_bits {
                    postfilter_tapset = rd.icdf(&TAPSET_ICDF, 2);
                }
                postfilter_gain = 0.09375 * (qg + 1) as f32;
            }
            tell = rd.tell();
        }
        let is_transient = if lm > 0 && tell + 3 <= total_bits {
            let v = rd.bit_logp(3);
            tell = rd.tell();
            v
        } else {
            false
        };
        let short_blocks = if is_transient { m } else { 0 };
        let intra = if tell + 3 <= total_bits { rd.bit_logp(3) } else { false };
        self.unquant_coarse_energy(rd, intra, c_count, lm);
        let mut tf_res = [0i32; NB_EBANDS];
        self.tf_decode(rd, is_transient, &mut tf_res, lm);
        tell = rd.tell();
        let mut spread = SPREAD_NORMAL;
        if tell + 4 <= total_bits {
            spread = rd.icdf(&SPREAD_ICDF, 5) as i32;
        }
        let mut cap = [0i32; NB_EBANDS];
        for i in 0..NB_EBANDS {
            let nn = (ebands(i + 1) - ebands(i)) << lm;
            cap[i] = ((i32::from(t::CACHE_CAPS[NB_EBANDS * (2 * lm + c_count - 1) + i]) + 64) * c_count as i32 * nn) >> 2;
        }
        let mut offsets = [0i32; NB_EBANDS];
        let mut dynalloc_logp = 6;
        let mut total_bits_frac = total_bits << BITRES;
        let mut tellf = rd.tell_frac() as i32;
        for i in self.start..self.end {
            let width = (c_count as i32 * (ebands(i + 1) - ebands(i))) << lm;
            let quanta = (width << BITRES).min((6 << BITRES).max(width));
            let mut loop_logp = dynalloc_logp;
            let mut boost = 0;
            while tellf + (loop_logp << BITRES) < total_bits_frac && boost < cap[i] {
                let flag = rd.bit_logp(loop_logp as u32);
                tellf = rd.tell_frac() as i32;
                if !flag {
                    break;
                }
                boost += quanta;
                total_bits_frac -= quanta;
                loop_logp = 1;
            }
            offsets[i] = boost;
            if boost > 0 {
                dynalloc_logp = (dynalloc_logp - 1).max(2);
            }
        }
        let alloc_trim = if tellf + (6 << BITRES) <= total_bits_frac { rd.icdf(&TRIM_ICDF, 7) as i32 } else { 5 };
        let mut bits = ((len as i32 * 8) << BITRES) - rd.tell_frac() as i32 - 1;
        let anti_collapse_rsv = if is_transient && lm >= 2 && bits >= ((lm as i32 + 2) << BITRES) { 1 << BITRES } else { 0 };
        bits -= anti_collapse_rsv;
        let mut pulses = [0i32; NB_EBANDS];
        let mut fine_quant = [0i32; NB_EBANDS];
        let mut fine_priority = [0i32; NB_EBANDS];
        let mut intensity = 0usize;
        let mut dual_stereo = false;
        let mut balance = 0i32;
        let coded_bands = compute_allocation(
            self.start,
            self.end,
            &offsets,
            &cap,
            alloc_trim,
            &mut intensity,
            &mut dual_stereo,
            bits,
            &mut balance,
            &mut pulses,
            &mut fine_quant,
            &mut fine_priority,
            c_count,
            lm as i32,
            rd,
        );
        self.unquant_fine_energy(rd, &fine_quant, c_count);

        let Scratch { x, freq, norm, norm2, lb, lb_out, iy, tmp, mdct, imdct_out } = sc;
        for xc in x.iter_mut().take(c_count) {
            // Fuera de las bandas codificadas el espectro es cero.
            xc[..m * ebands(self.start) as usize].fill(0.0);
            xc[m * ebands(eff_end) as usize..n].fill(0.0);
        }
        let mut collapse_masks = [0u8; 2 * NB_EBANDS];
        let mut seed = self.rng;
        {
            let (xa, xb) = x.split_at_mut(1);
            let bufs = BandBufs { norm, norm2, lb, lb_out, iy, tmp };
            quant_all_bands(
                self.start,
                self.end,
                &mut xa[0][..n],
                if c_count == 2 { Some(&mut xb[0][..n]) } else { None },
                &mut collapse_masks,
                &pulses,
                short_blocks,
                spread,
                dual_stereo,
                intensity,
                &tf_res,
                (len as i32 * (8 << BITRES)) - anti_collapse_rsv,
                balance,
                rd,
                lm as i32,
                coded_bands,
                &mut seed,
                &mut self.pvq,
                bufs,
            );
        }
        self.rng = seed;
        let anti_collapse_on = anti_collapse_rsv > 0 && rd.bits(1) != 0;
        let bits_left = len as i32 * 8 - rd.tell();
        self.unquant_energy_finalise(rd, &fine_quant, &fine_priority, bits_left, c_count);
        if anti_collapse_on {
            self.anti_collapse(x, &collapse_masks, lm, c_count, n, &pulses, self.rng);
        }
        let mut band_e = [0f32; 2 * NB_EBANDS];
        let old = self.old_band_e;
        self.log2amp(&mut band_e, &old, c_count);
        if silence {
            band_e = [0.0; 2 * NB_EBANDS];
            for v in self.old_band_e.iter_mut().take(c_count * NB_EBANDS) {
                *v = -28.0;
            }
        }
        for c in 0..c_count {
            for i in 0..eff_end {
                let g = band_e[i + c * NB_EBANDS];
                for j in (m * ebands(i) as usize)..(m * ebands(i + 1) as usize) {
                    freq[c * n + j] = x[c][j] * g;
                }
            }
        }
        for c in 0..cc {
            self.decode_mem[c].copy_within(n..DECODE_BUFFER_SIZE, 0);
        }
        for c in 0..c_count {
            for i in 0..m * ebands(self.start) as usize {
                freq[c * n + i] = 0.0;
            }
            for i in (m * ebands(eff_end) as usize)..n {
                freq[c * n + i] = 0.0;
            }
        }
        if cc == 2 && c_count == 1 {
            let (a, b) = freq.split_at_mut(n);
            b[..n].copy_from_slice(&a[..n]);
        }
        if cc == 1 && c_count == 2 {
            for i in 0..n {
                freq[i] = 0.5 * (freq[i] + freq[n + i]);
            }
        }
        self.inverse_mdcts(&freq[..], mdct, &mut imdct_out[..], short_blocks, n, lm, cc);
        let out_base = DECODE_BUFFER_SIZE - n;
        for c in 0..cc {
            self.postfilter_period = self.postfilter_period.max(COMBFILTER_MINPERIOD);
            self.postfilter_period_old = self.postfilter_period_old.max(COMBFILTER_MINPERIOD);
            let mem = &mut self.decode_mem[c];
            comb_filter(
                mem,
                out_base,
                self.postfilter_period_old,
                self.postfilter_period,
                SHORT_MDCT_SIZE,
                self.postfilter_gain_old,
                self.postfilter_gain,
                self.postfilter_tapset_old,
                self.postfilter_tapset,
                OVERLAP,
            );
            if lm != 0 {
                comb_filter(
                    mem,
                    out_base + SHORT_MDCT_SIZE,
                    self.postfilter_period,
                    postfilter_pitch.clamp(COMBFILTER_MINPERIOD, MAX_PERIOD - 2),
                    n - SHORT_MDCT_SIZE,
                    self.postfilter_gain,
                    postfilter_gain,
                    self.postfilter_tapset,
                    postfilter_tapset,
                    OVERLAP,
                );
            }
        }
        self.postfilter_period_old = self.postfilter_period;
        self.postfilter_gain_old = self.postfilter_gain;
        self.postfilter_tapset_old = self.postfilter_tapset;
        self.postfilter_period = postfilter_pitch.min(MAX_PERIOD - 2);
        self.postfilter_gain = postfilter_gain;
        self.postfilter_tapset = postfilter_tapset;
        if lm != 0 {
            self.postfilter_period_old = self.postfilter_period;
            self.postfilter_gain_old = self.postfilter_gain;
            self.postfilter_tapset_old = self.postfilter_tapset;
        }
        if c_count == 1 {
            for i in 0..NB_EBANDS {
                self.old_band_e[NB_EBANDS + i] = self.old_band_e[i];
            }
        }
        if !is_transient {
            self.old_log_e2 = self.old_log_e;
            self.old_log_e = self.old_band_e;
            for i in 0..2 * NB_EBANDS {
                self.background_log_e[i] = (self.background_log_e[i] + m as f32 * 0.001).min(self.old_band_e[i]);
            }
        } else {
            for i in 0..2 * NB_EBANDS {
                self.old_log_e[i] = self.old_log_e[i].min(self.old_band_e[i]);
            }
        }
        for c in 0..2 {
            for i in (0..self.start).chain(self.end..NB_EBANDS) {
                self.old_band_e[c * NB_EBANDS + i] = 0.0;
                self.old_log_e[c * NB_EBANDS + i] = -28.0;
                self.old_log_e2[c * NB_EBANDS + i] = -28.0;
            }
        }
        self.rng = rd.range();
        self.deemphasis(pcm, n);
        self.loss_count = 0;
        Ok(frame_size)
    }

    fn unquant_coarse_energy(&mut self, rd: &mut RangeDecoder, intra: bool, c_count: usize, lm: usize) {
        let prob = &t::E_PROB_MODEL[(lm * 2 + usize::from(intra)) * 42..];
        let (coef, beta) = if intra { (0.0, BETA_INTRA) } else { (PRED_COEF[lm], BETA_COEF[lm]) };
        let mut prev = [0f32; 2];
        let budget = (rd.storage() * 8) as i32;
        for i in self.start..self.end {
            for c in 0..c_count {
                let tell = rd.tell();
                let qi = if budget - tell >= 15 {
                    let pi = 2 * i.min(20);
                    laplace_decode(rd, u32::from(prob[pi]) << 7, u32::from(prob[pi + 1]) << 6)
                } else if budget - tell >= 2 {
                    let q = rd.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
                    (q >> 1) ^ -(q & 1)
                } else if budget - tell >= 1 {
                    -i32::from(rd.bit_logp(1))
                } else {
                    -1
                };
                let q = qi as f32;
                let idx = i + c * NB_EBANDS;
                self.old_band_e[idx] = self.old_band_e[idx].max(-9.0);
                let tmp = coef * self.old_band_e[idx] + prev[c] + q;
                self.old_band_e[idx] = tmp;
                prev[c] = prev[c] + q - beta * q;
            }
        }
    }

    fn unquant_fine_energy(&mut self, rd: &mut RangeDecoder, fine_quant: &[i32; NB_EBANDS], c_count: usize) {
        for i in self.start..self.end {
            let fq = fine_quant[i];
            if fq <= 0 {
                continue;
            }
            for c in 0..c_count {
                let q2 = rd.bits(fq as u32);
                let offset = (q2 as f32 + 0.5) * (1 << (14 - fq)) as f32 * (1.0 / 16384.0) - 0.5;
                self.old_band_e[i + c * NB_EBANDS] += offset;
            }
        }
    }

    fn unquant_energy_finalise(
        &mut self,
        rd: &mut RangeDecoder,
        fine_quant: &[i32; NB_EBANDS],
        fine_priority: &[i32; NB_EBANDS],
        mut bits_left: i32,
        c_count: usize,
    ) {
        for prio in 0..2 {
            let mut i = self.start;
            while i < self.end && bits_left >= c_count as i32 {
                if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
                    i += 1;
                    continue;
                }
                for c in 0..c_count {
                    let q2 = rd.bits(1);
                    let offset = (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
                    self.old_band_e[i + c * NB_EBANDS] += offset;
                    bits_left -= 1;
                }
                i += 1;
            }
        }
    }

    fn tf_decode(&self, rd: &mut RangeDecoder, is_transient: bool, tf_res: &mut [i32; NB_EBANDS], lm: usize) {
        let mut budget = (rd.storage() * 8) as u32;
        let mut tell = rd.tell() as u32;
        let mut logp: u32 = if is_transient { 2 } else { 4 };
        let tf_select_rsv = lm > 0 && tell + logp < budget;
        budget -= u32::from(tf_select_rsv);
        let mut tf_changed = 0;
        let mut curr = 0;
        for v in tf_res.iter_mut().take(self.end).skip(self.start) {
            if tell + logp <= budget {
                curr ^= i32::from(rd.bit_logp(logp));
                tell = rd.tell() as u32;
                tf_changed |= curr;
            }
            *v = curr;
            logp = if is_transient { 4 } else { 5 };
        }
        let it = 4 * usize::from(is_transient);
        let mut tf_select = 0;
        if tf_select_rsv && TF_SELECT_TABLE[lm][it + tf_changed as usize] != TF_SELECT_TABLE[lm][it + 2 + tf_changed as usize] {
            tf_select = usize::from(rd.bit_logp(1));
        }
        for v in tf_res.iter_mut().take(self.end).skip(self.start) {
            *v = i32::from(TF_SELECT_TABLE[lm][it + 2 * tf_select + *v as usize]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn anti_collapse(
        &self,
        x: &mut [[f32; N_MAX]; 2],
        masks: &[u8; 2 * NB_EBANDS],
        lm: usize,
        c_count: usize,
        _n: usize,
        pulses: &[i32; NB_EBANDS],
        mut seed: u32,
    ) {
        for i in self.start..self.end {
            let n0 = (ebands(i + 1) - ebands(i)) as usize;
            let depth = (1 + pulses[i]) / ((n0 as i32) << lm);
            let thresh = 0.5 * (-0.125 * depth as f32).exp2();
            let sqrt_1 = 1.0 / ((n0 << lm) as f32).sqrt();
            for c in 0..c_count {
                let mut prev1 = self.old_log_e[c * NB_EBANDS + i];
                let mut prev2 = self.old_log_e2[c * NB_EBANDS + i];
                if c_count == 1 {
                    prev1 = prev1.max(self.old_log_e[NB_EBANDS + i]);
                    prev2 = prev2.max(self.old_log_e2[NB_EBANDS + i]);
                }
                let ediff = (self.old_band_e[c * NB_EBANDS + i] - prev1.min(prev2)).max(0.0);
                let mut r = 2.0 * (-ediff).exp2();
                if lm == 3 {
                    r *= std::f32::consts::SQRT_2;
                }
                r = thresh.min(r) * sqrt_1;
                let base = (ebands(i) as usize) << lm;
                let xs = &mut x[c][base..base + (n0 << lm)];
                let mut renorm = false;
                for k in 0..(1usize << lm) {
                    if masks[i * c_count + c] & (1 << k) == 0 {
                        for j in 0..n0 {
                            seed = lcg_rand(seed);
                            xs[(j << lm) + k] = if seed & 0x8000 != 0 { r } else { -r };
                        }
                        renorm = true;
                    }
                }
                if renorm {
                    renormalise_vector(xs, 1.0);
                }
            }
        }
    }

    fn decode_lost(&mut self, sc: &mut Scratch, pcm: &mut [f32], n: usize, lm: usize) {
        let cc = self.channels;
        let len = n + OVERLAP;
        if self.loss_count >= 5 || self.start != 0 {
            let mut band_e = [0f32; 2 * NB_EBANDS];
            if self.loss_count >= 5 {
                let bg = self.background_log_e;
                self.log2amp(&mut band_e, &bg, cc);
            } else {
                let decay = if self.loss_count == 0 { 1.5 } else { 0.5 };
                for c in 0..cc {
                    for i in self.start..self.end {
                        self.old_band_e[c * NB_EBANDS + i] -= decay;
                    }
                }
                let old = self.old_band_e;
                self.log2amp(&mut band_e, &old, cc);
            }
            let mut seed = self.rng;
            let x = &mut sc.x;
            for c in 0..cc {
                for i in self.start..NB_EBANDS {
                    let boffs = (ebands(i) as usize) << lm;
                    let blen = ((ebands(i + 1) - ebands(i)) as usize) << lm;
                    for j in 0..blen {
                        seed = lcg_rand(seed);
                        x[c][boffs + j] = ((seed as i32) >> 20) as f32;
                    }
                    renormalise_vector(&mut x[c][boffs..boffs + blen], 1.0);
                }
            }
            self.rng = seed;
            let m = 1usize << lm;
            let eff_end = self.end.min(NB_EBANDS);
            let freq = &mut sc.freq;
            for c in 0..cc {
                for i in 0..NB_EBANDS {
                    let g = band_e[i + c * NB_EBANDS];
                    for j in (m * ebands(i) as usize)..(m * ebands(i + 1) as usize) {
                        freq[c * n + j] = x[c][j] * g;
                    }
                }
                for i in 0..m * ebands(self.start) as usize {
                    freq[c * n + i] = 0.0;
                }
                for i in (m * ebands(eff_end) as usize)..n {
                    freq[c * n + i] = 0.0;
                }
            }
            for c in 0..cc {
                self.decode_mem[c].copy_within(n..DECODE_BUFFER_SIZE, 0);
            }
            self.inverse_mdcts(&sc.freq[..], &mut sc.mdct, &mut sc.imdct_out[..], 0, n, lm, cc);
        } else {
            let mut fade = 1.0f32;
            let pitch_index;
            if self.loss_count == 0 {
                let mut pitch_buf = vec![0f32; DECODE_BUFFER_SIZE >> 1];
                pitch_downsample(&self.decode_mem, &mut pitch_buf, DECODE_BUFFER_SIZE, cc);
                let poffset = 720;
                let p = pitch_search(&pitch_buf[poffset >> 1..], &pitch_buf, DECODE_BUFFER_SIZE - poffset, poffset - 100);
                pitch_index = poffset - p.min(poffset - 1);
                self.last_pitch_index = pitch_index;
            } else {
                pitch_index = self.last_pitch_index.max(1);
                fade = 0.8;
            }
            for c in 0..cc {
                let out_mem_off = DECODE_BUFFER_SIZE - MAX_PERIOD;
                let mut exc = [0f32; MAX_PERIOD];
                let mut e = vec![0f32; MAX_PERIOD + 2 * OVERLAP];
                let mut offset = MAX_PERIOD as isize - pitch_index as isize;
                exc.copy_from_slice(&self.decode_mem[c][out_mem_off..out_mem_off + MAX_PERIOD]);
                if self.loss_count == 0 {
                    let mut ac = [0f32; LPC_ORDER + 1];
                    celt_autocorr(&exc, &mut ac, Some(&t::WINDOW), OVERLAP, LPC_ORDER, MAX_PERIOD);
                    ac[0] *= 1.0001;
                    for (i, a) in ac.iter_mut().enumerate().skip(1) {
                        *a -= *a * (0.008 * i as f32) * (0.008 * i as f32);
                    }
                    celt_lpc(&mut self.lpc[c], &ac, LPC_ORDER);
                }
                let mut mem = [0f32; LPC_ORDER];
                for (i, v) in mem.iter_mut().enumerate() {
                    *v = self.decode_mem[c][out_mem_off + MAX_PERIOD - 1 - i];
                }
                let lpc = self.lpc[c];
                let exc_in = exc;
                celt_fir(&exc_in, &lpc, &mut exc, LPC_ORDER, &mut mem);
                let mut e1 = 1f32;
                let mut e2 = 1f32;
                let period = pitch_index.min(MAX_PERIOD / 2);
                for i in 0..period {
                    let a = exc[MAX_PERIOD - period + i];
                    let b = exc[MAX_PERIOD - 2 * period + i];
                    e1 += a * a;
                    e2 += b * b;
                }
                if e1 > e2 {
                    e1 = e2;
                }
                let mut decay = (e1 / e2).sqrt();
                let mut s1 = 0f32;
                for i in 0..len + OVERLAP {
                    if offset + i as isize >= MAX_PERIOD as isize {
                        offset -= pitch_index as isize;
                        decay *= decay;
                    }
                    let k = (offset + i as isize).clamp(0, MAX_PERIOD as isize - 1) as usize;
                    e[i] = decay * exc[k];
                    let tmp = self.decode_mem[c][out_mem_off + k];
                    s1 += tmp * tmp;
                }
                for (i, v) in mem.iter_mut().enumerate() {
                    *v = self.decode_mem[c][out_mem_off + MAX_PERIOD - 1 - i];
                }
                for v in e.iter_mut().take(len + OVERLAP) {
                    *v *= fade;
                }
                celt_iir(&mut e[..len + OVERLAP], &lpc, &mut mem);
                let s2: f32 = e[..len + OVERLAP].iter().map(|v| v * v).sum();
                if s1.partial_cmp(&(0.2 * s2)) != Some(std::cmp::Ordering::Greater) {
                    e[..len + OVERLAP].fill(0.0);
                } else if s1 < s2 {
                    let ratio = ((s1 + 1.0) / (s2 + 1.0)).sqrt();
                    for v in e.iter_mut().take(len + OVERLAP) {
                        *v *= ratio;
                    }
                }
                let mem = &mut self.decode_mem[c];
                let pf = self.postfilter_period.clamp(COMBFILTER_MINPERIOD, MAX_PERIOD - 2);
                comb_filter(
                    mem,
                    out_mem_off + MAX_PERIOD,
                    pf,
                    pf,
                    OVERLAP,
                    self.postfilter_gain,
                    self.postfilter_gain,
                    self.postfilter_tapset,
                    self.postfilter_tapset,
                    0,
                );
                mem.copy_within(out_mem_off + n..out_mem_off + MAX_PERIOD + OVERLAP, out_mem_off);
                let win = &t::WINDOW;
                for i in 0..OVERLAP / 2 {
                    let tmp = win[i] * e[n + OVERLAP - 1 - i] + win[OVERLAP - i - 1] * e[n + i];
                    mem[out_mem_off + MAX_PERIOD + i] = win[OVERLAP - i - 1] * tmp;
                    mem[out_mem_off + MAX_PERIOD + OVERLAP - i - 1] = win[i] * tmp;
                }
                for i in 0..n {
                    mem[out_mem_off + MAX_PERIOD - n + i] = e[i];
                }
                // Filtro de peine inverso sobre e, tomando la historia de out_mem.
                let mut tmpbuf = vec![0f32; MAX_PERIOD + OVERLAP];
                tmpbuf[..MAX_PERIOD].copy_from_slice(&mem[out_mem_off..out_mem_off + MAX_PERIOD]);
                tmpbuf[MAX_PERIOD..MAX_PERIOD + OVERLAP].copy_from_slice(&mem[out_mem_off + MAX_PERIOD..out_mem_off + MAX_PERIOD + OVERLAP]);
                let mut eo = [0f32; OVERLAP];
                {
                    let g = -self.postfilter_gain;
                    let (g10, g11, g12) =
                        (g * COMB_GAINS[self.postfilter_tapset][0], g * COMB_GAINS[self.postfilter_tapset][1], g * COMB_GAINS[self.postfilter_tapset][2]);
                    let xs = |k: isize| tmpbuf[(MAX_PERIOD as isize + k).clamp(0, (MAX_PERIOD + OVERLAP - 1) as isize) as usize];
                    let t1 = pf as isize;
                    for (i, o) in eo.iter_mut().enumerate() {
                        let ii = i as isize;
                        *o = xs(ii) + g10 * xs(ii - t1) + g11 * xs(ii - t1 - 1) + g11 * xs(ii - t1 + 1) + g12 * xs(ii - t1 - 2) + g12 * xs(ii - t1 + 2);
                    }
                }
                mem[out_mem_off + MAX_PERIOD..out_mem_off + MAX_PERIOD + OVERLAP].copy_from_slice(&eo);
            }
        }
        self.deemphasis(pcm, n);
        self.loss_count += 1;
    }
}

fn pitch_downsample(x: &[Vec<f32>; 2], x_lp: &mut [f32], len: usize, c_count: usize) {
    let half = len >> 1;
    for c in 0..c_count {
        let xc = &x[c];
        let first = 0.5 * (0.5 * xc[1] + xc[0]);
        if c == 0 {
            x_lp[0] = first;
        } else {
            x_lp[0] += first;
        }
        for i in 1..half {
            let v = 0.5 * (0.5 * (xc[2 * i - 1] + xc[2 * i + 1]) + xc[2 * i]);
            if c == 0 {
                x_lp[i] = v;
            } else {
                x_lp[i] += v;
            }
        }
    }
    let mut ac = [0f32; 5];
    celt_autocorr(&x_lp[..half], &mut ac, None, 0, 4, half);
    ac[0] *= 1.0001;
    for (i, a) in ac.iter_mut().enumerate().skip(1) {
        *a -= *a * (0.008 * i as f32) * (0.008 * i as f32);
    }
    let mut lpc = [0f32; 4];
    celt_lpc(&mut lpc, &ac, 4);
    let mut tmp = 1.0f32;
    for v in lpc.iter_mut() {
        tmp *= 0.9;
        *v *= tmp;
    }
    let mut mem = [0f32; 4];
    let input = x_lp[..half].to_vec();
    celt_fir(&input, &lpc, &mut x_lp[..half], 4, &mut mem);
    let mut mem1 = [0f32; 1];
    let input = x_lp[..half].to_vec();
    celt_fir(&input, &[0.8], &mut x_lp[..half], 1, &mut mem1);
}

fn find_best_pitch(xcorr: &[f32], y: &[f32], len: usize, max_pitch: usize) -> [usize; 2] {
    let mut syy = 1f32;
    let mut best_num = [-1f32; 2];
    let mut best_den = [0f32; 2];
    let mut best = [0usize, 1];
    for v in y.iter().take(len) {
        syy += v * v;
    }
    for i in 0..max_pitch {
        if xcorr[i] > 0.0 {
            let x16 = xcorr[i] * 1e-12;
            let num = x16 * x16;
            if num * best_den[1] > best_num[1] * syy {
                if num * best_den[0] > best_num[0] * syy {
                    best_num[1] = best_num[0];
                    best_den[1] = best_den[0];
                    best[1] = best[0];
                    best_num[0] = num;
                    best_den[0] = syy;
                    best[0] = i;
                } else {
                    best_num[1] = num;
                    best_den[1] = syy;
                    best[1] = i;
                }
            }
        }
        syy += y[i + len] * y[i + len] - y[i] * y[i];
        syy = syy.max(1.0);
    }
    best
}

fn pitch_search(x_lp: &[f32], y: &[f32], len: usize, max_pitch: usize) -> usize {
    let lag = len + max_pitch;
    let x4: Vec<f32> = (0..len >> 2).map(|j| x_lp[2 * j]).collect();
    let y4: Vec<f32> = (0..lag >> 2).map(|j| y[2 * j]).collect();
    let mut xcorr = vec![0f32; max_pitch >> 1];
    for i in 0..max_pitch >> 2 {
        let sum: f32 = (0..len >> 2).map(|j| x4[j] * y4[i + j]).sum();
        xcorr[i] = sum.max(-1.0);
    }
    let best = find_best_pitch(&xcorr, &y4, len >> 2, max_pitch >> 2);
    for i in 0..max_pitch >> 1 {
        xcorr[i] = 0.0;
        if (i as isize - 2 * best[0] as isize).abs() > 2 && (i as isize - 2 * best[1] as isize).abs() > 2 {
            continue;
        }
        let sum: f32 = (0..len >> 1).map(|j| x_lp[j] * y[i + j]).sum();
        xcorr[i] = sum.max(-1.0);
    }
    let best = find_best_pitch(&xcorr, y, len >> 1, max_pitch >> 1);
    let offset: isize = if best[0] > 0 && best[0] < (max_pitch >> 1) - 1 {
        let a = xcorr[best[0] - 1];
        let b = xcorr[best[0]];
        let c = xcorr[best[0] + 1];
        if (c - a) > 0.7 * (b - a) {
            1
        } else if (a - c) > 0.7 * (b - c) {
            -1
        } else {
            0
        }
    } else {
        0
    };
    (2 * best[0] as isize - offset).max(0) as usize
}

fn celt_autocorr(x: &[f32], ac: &mut [f32], window: Option<&[f32]>, overlap: usize, lag: usize, n: usize) {
    let mut xx = x[..n].to_vec();
    if let Some(w) = window {
        for i in 0..overlap {
            xx[i] = x[i] * w[i];
            xx[n - i - 1] = x[n - i - 1] * w[i];
        }
    }
    for l in (0..=lag).rev() {
        let mut d = 0f32;
        for i in l..n {
            d += xx[i] * xx[i - l];
        }
        ac[l] = d;
    }
    ac[0] += 10.0;
}

fn celt_lpc(out: &mut [f32], ac: &[f32], p: usize) {
    let mut lpc = [0f32; LPC_ORDER];
    let mut error = ac[0];
    if ac[0] != 0.0 {
        for i in 0..p {
            let mut rr = 0f32;
            for j in 0..i {
                rr += lpc[j] * ac[i - j];
            }
            rr += ac[i + 1];
            let r = -rr / error;
            lpc[i] = r;
            for j in 0..(i + 1) >> 1 {
                let tmp1 = lpc[j];
                let tmp2 = lpc[i - 1 - j];
                lpc[j] = tmp1 + r * tmp2;
                lpc[i - 1 - j] = tmp2 + r * tmp1;
            }
            error -= r * r * error;
            if error < 0.001 * ac[0] {
                break;
            }
        }
    }
    out[..p].copy_from_slice(&lpc[..p]);
}

fn celt_fir(x: &[f32], num: &[f32], y: &mut [f32], ord: usize, mem: &mut [f32]) {
    for i in 0..x.len().min(y.len()) {
        let mut sum = x[i];
        for j in 0..ord {
            sum += num[j] * mem[j];
        }
        for j in (1..ord).rev() {
            mem[j] = mem[j - 1];
        }
        mem[0] = x[i];
        y[i] = sum;
    }
}

fn celt_iir(xy: &mut [f32], den: &[f32], mem: &mut [f32]) {
    let ord = den.len();
    for v in xy.iter_mut() {
        let mut sum = *v;
        for j in 0..ord {
            sum -= den[j] * mem[j];
        }
        for j in (1..ord).rev() {
            mem[j] = mem[j - 1];
        }
        mem[0] = sum;
        *v = sum;
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_allocation(
    start: usize,
    end: usize,
    offsets: &[i32; NB_EBANDS],
    cap: &[i32; NB_EBANDS],
    alloc_trim: i32,
    intensity: &mut usize,
    dual_stereo: &mut bool,
    total: i32,
    balance: &mut i32,
    bits: &mut [i32; NB_EBANDS],
    ebits: &mut [i32; NB_EBANDS],
    fine_priority: &mut [i32; NB_EBANDS],
    c_count: usize,
    lm: i32,
    rd: &mut RangeDecoder,
) -> usize {
    let c = c_count as i32;
    let mut total = total.max(0);
    let nb_alloc_vectors = 11usize;
    let mut skip_start = start;
    let skip_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
    total -= skip_rsv;
    let mut intensity_rsv = 0;
    let mut dual_stereo_rsv = 0;
    if c == 2 {
        intensity_rsv = i32::from(t::LOG2_FRAC_TABLE[end - start]);
        if intensity_rsv > total {
            intensity_rsv = 0;
        } else {
            total -= intensity_rsv;
            dual_stereo_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
            total -= dual_stereo_rsv;
        }
    }
    let mut thresh = [0i32; NB_EBANDS];
    let mut trim_offset = [0i32; NB_EBANDS];
    for j in start..end {
        let w = ebands(j + 1) - ebands(j);
        thresh[j] = (c << BITRES).max(((3 * w) << lm << BITRES) >> 4);
        trim_offset[j] = (c * w * (alloc_trim - 5 - lm) * (end as i32 - j as i32 - 1) * (1 << (lm + BITRES as i32))) >> 6;
        if w << lm == 1 {
            trim_offset[j] -= c << BITRES;
        }
    }
    let alloc = |v: usize, j: usize| i32::from(t::BAND_ALLOCATION[v * NB_EBANDS + j]);
    let mut lo = 1i32;
    let mut hi = nb_alloc_vectors as i32 - 1;
    loop {
        let mut done = false;
        let mut psum = 0i32;
        let mid = (lo + hi) >> 1;
        for j in (start..end).rev() {
            let w = ebands(j + 1) - ebands(j);
            let mut bitsj = (c * w * alloc(mid as usize, j)) << lm >> 2;
            if bitsj > 0 {
                bitsj = (bitsj + trim_offset[j]).max(0);
            }
            bitsj += offsets[j];
            if bitsj >= thresh[j] || done {
                done = true;
                psum += bitsj.min(cap[j]);
            } else if bitsj >= c << BITRES {
                psum += c << BITRES;
            }
        }
        if psum > total {
            hi = mid - 1;
        } else {
            lo = mid + 1;
        }
        if lo > hi {
            break;
        }
    }
    hi = lo;
    lo -= 1;
    let mut bits1 = [0i32; NB_EBANDS];
    let mut bits2 = [0i32; NB_EBANDS];
    for j in start..end {
        let w = ebands(j + 1) - ebands(j);
        let mut b1 = (c * w * alloc(lo as usize, j)) << lm >> 2;
        let mut b2 = if hi as usize >= nb_alloc_vectors { cap[j] } else { (c * w * alloc(hi as usize, j)) << lm >> 2 };
        if b1 > 0 {
            b1 = (b1 + trim_offset[j]).max(0);
        }
        if b2 > 0 {
            b2 = (b2 + trim_offset[j]).max(0);
        }
        if lo > 0 {
            b1 += offsets[j];
        }
        b2 += offsets[j];
        if offsets[j] > 0 {
            skip_start = j;
        }
        b2 = (b2 - b1).max(0);
        bits1[j] = b1;
        bits2[j] = b2;
    }
    interp_bits2pulses(
        start,
        end,
        skip_start,
        &bits1,
        &bits2,
        &thresh,
        cap,
        total,
        balance,
        skip_rsv,
        intensity,
        intensity_rsv,
        dual_stereo,
        dual_stereo_rsv,
        bits,
        ebits,
        fine_priority,
        c,
        lm,
        rd,
    )
}

#[allow(clippy::too_many_arguments)]
fn interp_bits2pulses(
    start: usize,
    end: usize,
    skip_start: usize,
    bits1: &[i32; NB_EBANDS],
    bits2: &[i32; NB_EBANDS],
    thresh: &[i32; NB_EBANDS],
    cap: &[i32; NB_EBANDS],
    mut total: i32,
    balance_out: &mut i32,
    skip_rsv: i32,
    intensity: &mut usize,
    mut intensity_rsv: i32,
    dual_stereo: &mut bool,
    mut dual_stereo_rsv: i32,
    bits: &mut [i32; NB_EBANDS],
    ebits: &mut [i32; NB_EBANDS],
    fine_priority: &mut [i32; NB_EBANDS],
    c: i32,
    lm: i32,
    rd: &mut RangeDecoder,
) -> usize {
    let alloc_floor = c << BITRES;
    let stereo = i32::from(c > 1);
    let log_m = lm << BITRES;
    let mut lo = 0i32;
    let mut hi = 1i32 << ALLOC_STEPS;
    for _ in 0..ALLOC_STEPS {
        let mid = (lo + hi) >> 1;
        let mut psum = 0i32;
        let mut done = false;
        for j in (start..end).rev() {
            let tmp = bits1[j] + ((mid * bits2[j]) >> ALLOC_STEPS);
            if tmp >= thresh[j] || done {
                done = true;
                psum += tmp.min(cap[j]);
            } else if tmp >= alloc_floor {
                psum += alloc_floor;
            }
        }
        if psum > total {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut psum = 0i32;
    let mut done = false;
    for j in (start..end).rev() {
        let mut tmp = bits1[j] + ((lo * bits2[j]) >> ALLOC_STEPS);
        if tmp < thresh[j] && !done {
            tmp = if tmp >= alloc_floor { alloc_floor } else { 0 };
        } else {
            done = true;
        }
        tmp = tmp.min(cap[j]);
        bits[j] = tmp;
        psum += tmp;
    }
    let eb = |j: usize| ebands(j);
    let mut coded_bands = end;
    loop {
        let j = coded_bands - 1;
        if j <= skip_start {
            total += skip_rsv;
            break;
        }
        let mut left = total - psum;
        let span = eb(coded_bands) - eb(start);
        let percoeff = left / span;
        left -= span * percoeff;
        let rem = (left - (eb(j) - eb(start))).max(0);
        let band_width = eb(coded_bands) - eb(j);
        let mut band_bits = bits[j] + percoeff * band_width + rem;
        if band_bits >= thresh[j].max(alloc_floor + (1 << BITRES)) {
            if rd.bit_logp(1) {
                break;
            }
            psum += 1 << BITRES;
            band_bits -= 1 << BITRES;
        }
        psum -= bits[j] + intensity_rsv;
        if intensity_rsv > 0 {
            intensity_rsv = i32::from(t::LOG2_FRAC_TABLE[j - start]);
        }
        psum += intensity_rsv;
        if band_bits >= alloc_floor {
            psum += alloc_floor;
            bits[j] = alloc_floor;
        } else {
            bits[j] = 0;
        }
        coded_bands -= 1;
    }
    if intensity_rsv > 0 {
        *intensity = start + rd.uint((coded_bands + 1 - start) as u32) as usize;
    } else {
        *intensity = 0;
    }
    if *intensity <= start {
        total += dual_stereo_rsv;
        dual_stereo_rsv = 0;
    }
    *dual_stereo = if dual_stereo_rsv > 0 { rd.bit_logp(1) } else { false };
    let mut left = total - psum;
    let span = eb(coded_bands) - eb(start);
    let percoeff = left / span;
    left -= span * percoeff;
    for j in start..coded_bands {
        bits[j] += percoeff * (eb(j + 1) - eb(j));
    }
    for j in start..coded_bands {
        let tmp = left.min(eb(j + 1) - eb(j));
        bits[j] += tmp;
        left -= tmp;
    }
    let mut balance = 0i32;
    let mut j = start;
    while j < coded_bands {
        let n0 = eb(j + 1) - eb(j);
        let n = n0 << lm;
        bits[j] += balance;
        let mut excess;
        if n > 1 {
            excess = (bits[j] - cap[j]).max(0);
            bits[j] -= excess;
            let den = c * n + i32::from(c == 2 && n > 2 && !*dual_stereo && j < *intensity);
            let nclogn = den * (i32::from(t::LOG_N[j]) + log_m);
            let mut offset = (nclogn >> 1) - den * FINE_OFFSET;
            if n == 2 {
                offset += den << BITRES >> 2;
            }
            if bits[j] + offset < (den * 2) << BITRES {
                offset += nclogn >> 2;
            } else if bits[j] + offset < (den * 3) << BITRES {
                offset += nclogn >> 3;
            }
            ebits[j] = ((bits[j] + offset + (den << (BITRES - 1))) / (den << BITRES)).max(0);
            if c * ebits[j] > (bits[j] >> BITRES) {
                ebits[j] = bits[j] >> stereo >> BITRES;
            }
            ebits[j] = ebits[j].min(MAX_FINE_BITS);
            fine_priority[j] = i32::from(ebits[j] * (den << BITRES) >= bits[j] + offset);
            bits[j] -= (c * ebits[j]) << BITRES;
        } else {
            excess = (bits[j] - (c << BITRES)).max(0);
            bits[j] -= excess;
            ebits[j] = 0;
            fine_priority[j] = 1;
        }
        if excess > 0 {
            let extra_fine = (excess >> (stereo + BITRES as i32)).min(MAX_FINE_BITS - ebits[j]);
            ebits[j] += extra_fine;
            let extra_bits = (extra_fine * c) << BITRES;
            fine_priority[j] = i32::from(extra_bits >= excess - balance);
            excess -= extra_bits;
        }
        balance = excess;
        j += 1;
    }
    *balance_out = balance;
    while j < end {
        ebits[j] = bits[j] >> stereo >> BITRES;
        bits[j] = 0;
        fine_priority[j] = i32::from(ebits[j] < 1);
        j += 1;
    }
    coded_bands
}

/// Bufferes de trabajo de [`quant_all_bands`].
struct BandBufs<'a> {
    norm: &'a mut [f32; N_MAX],
    norm2: &'a mut [f32; N_MAX],
    lb: &'a mut [f32; MAX_BAND],
    lb_out: &'a mut [f32; MAX_BAND],
    iy: &'a mut [i32; MAX_BAND],
    tmp: &'a mut [f32; MAX_BAND],
}

#[allow(clippy::too_many_arguments)]
fn quant_all_bands(
    start: usize,
    end: usize,
    x_all: &mut [f32],
    mut y_all: Option<&mut [f32]>,
    collapse_masks: &mut [u8; 2 * NB_EBANDS],
    pulses: &[i32; NB_EBANDS],
    short_blocks: usize,
    spread: i32,
    mut dual_stereo: bool,
    intensity: usize,
    tf_res: &[i32; NB_EBANDS],
    total_bits: i32,
    mut balance: i32,
    rd: &mut RangeDecoder,
    lm: i32,
    coded_bands: usize,
    seed: &mut u32,
    pvq: &mut Pvq,
    bufs: BandBufs,
) {
    let m = 1usize << lm;
    let big_b = if short_blocks > 0 { m } else { 1 };
    let c_count = if y_all.is_some() { 2 } else { 1 };
    let BandBufs { norm, norm2, lb, lb_out, iy, tmp } = bufs;
    let mut lowband_offset = 0usize;
    let mut update_lowband = true;
    let mut cx = BandCtx { rd, pvq, remaining_bits: 0, seed: *seed, spread, intensity, tf_change: 0, band: 0, iy, tmp };
    for i in start..end {
        let bs = m * ebands(i) as usize;
        let n = m * ebands(i + 1) as usize - bs;
        let tell = cx.rd.tell_frac() as i32;
        if i != start {
            balance -= tell;
        }
        cx.remaining_bits = total_bits - tell - 1;
        let b = if i < coded_bands {
            let curr_balance = balance / (coded_bands as i32 - i as i32).min(3);
            (cx.remaining_bits + 1).min(pulses[i] + curr_balance).clamp(0, 16383)
        } else {
            0
        };
        if (bs as i32 - n as i32 >= (m * ebands(start) as usize) as i32 || i == start + 1) && (update_lowband || lowband_offset == 0) {
            lowband_offset = i;
        }
        if i == start + 1 && start + 2 <= NB_EBANDS {
            // RFC 8251: se repite parte de la primera banda para poder plegar la segunda.
            let n1 = m * (ebands(start + 1) - ebands(start)) as usize;
            let n2 = m * (ebands(start + 2) - ebands(start + 1)) as usize;
            let off = m * ebands(start) as usize;
            if n2 > n1 {
                norm.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                if c_count == 2 {
                    norm2.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                }
            }
        }
        cx.tf_change = tf_res[i];
        cx.band = i;
        let mut effective_lowband: Option<usize> = None;
        let (x_cm, y_cm);
        if lowband_offset != 0 && (spread != SPREAD_AGGRESSIVE || big_b > 1 || cx.tf_change < 0) {
            let el = (m * ebands(start) as usize).max((m * ebands(lowband_offset) as usize).saturating_sub(n));
            effective_lowband = Some(el);
            let mut fold_start = lowband_offset;
            loop {
                fold_start -= 1;
                if m * ebands(fold_start) as usize <= el || fold_start == 0 {
                    break;
                }
            }
            let mut fold_end = lowband_offset - 1;
            loop {
                fold_end += 1;
                if !(fold_end < i && (m * ebands(fold_end) as usize) < el + n) {
                    break;
                }
            }
            let (mut xm, mut ym) = (0u32, 0u32);
            let mut fi = fold_start;
            loop {
                xm |= u32::from(collapse_masks[fi * c_count]);
                ym |= u32::from(collapse_masks[fi * c_count + c_count - 1]);
                fi += 1;
                if fi >= fold_end {
                    break;
                }
            }
            x_cm = xm;
            y_cm = ym;
        } else {
            x_cm = (1u32 << big_b) - 1;
            y_cm = x_cm;
        }
        if dual_stereo && i == intensity {
            dual_stereo = false;
            for j in (m * ebands(start) as usize)..bs {
                norm[j] = 0.5 * (norm[j] + norm2[j]);
            }
        }
        let xb = &mut x_all[bs..bs + n];
        let (xc, yc);
        if dual_stereo {
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm[e..e + n]);
                &mut lb[..n]
            });
            xc = quant_band(&mut cx, xb, None, n, b / 2, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, x_cm);
            norm[bs..bs + n].copy_from_slice(&lb_out[..n]);
            let yb = &mut y_all.as_deref_mut().unwrap_or(&mut [])[bs..bs + n];
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm2[e..e + n]);
                &mut lb[..n]
            });
            yc = quant_band(&mut cx, yb, None, n, b / 2, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, y_cm);
            norm2[bs..bs + n].copy_from_slice(&lb_out[..n]);
            collapse_masks[i * c_count] = xc as u8;
            collapse_masks[i * c_count + c_count - 1] = yc as u8;
        } else {
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm[e..e + n]);
                &mut lb[..n]
            });
            let yb = y_all.as_deref_mut().map(|y| &mut y[bs..bs + n]);
            xc = quant_band(&mut cx, xb, yb, n, b, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, x_cm | y_cm);
            norm[bs..bs + n].copy_from_slice(&lb_out[..n]);
            collapse_masks[i * c_count] = xc as u8;
            collapse_masks[i * c_count + c_count - 1] = xc as u8;
        }
        balance += pulses[i] + tell;
        update_lowband = b > (n as i32) << BITRES;
    }
    *seed = cx.seed;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imdct_amplitude() {
        let mut freq = vec![0f32; 960];
        freq[10] = 1.0;
        let mut out = vec![0f32; 3000];
        let mut ms = Scratch::new().mdct;
        mdct_backward(&freq, &mut out, 512, 0, 1, &mut ms);
        let max = out[712..1312].iter().fold(0f32, |a, v| a.max(v.abs()));
        println!("amplitud de un coeficiente: {max}");
        let mut freq2 = vec![0f32; 120];
        freq2[10] = 1.0;
        let mut out2 = vec![0f32; 1000];
        mdct_backward(&freq2, &mut out2, 512, 3, 1, &mut ms);
        let max2 = out2[572..632].iter().fold(0f32, |a, v| a.max(v.abs()));
        println!("amplitud con bloque corto: {max2}");
    }

    #[test]
    fn ifft_matches_dft() {
        for n in [480usize, 240, 120, 60] {
            let inp: Vec<Cpx> = (0..n).map(|k| Cpx { r: ((k * 7 % 13) as f32) - 6.0, i: ((k * 3 % 5) as f32) - 2.0 }).collect();
            let plan = &mdct_plans()[match n {
                480 => 0,
                240 => 1,
                120 => 2,
                _ => 3,
            }];
            let mut out: Vec<Cpx> = plan.perm.iter().map(|&p| inp[usize::from(p)]).collect();
            plan.ifft(&mut out);
            for k in [0usize, 1, 7, n / 2, n - 1] {
                let (mut r, mut i) = (0f64, 0f64);
                for (j, v) in inp.iter().enumerate() {
                    let a = 2.0 * std::f64::consts::PI * (j * k) as f64 / n as f64;
                    r += f64::from(v.r) * a.cos() - f64::from(v.i) * a.sin();
                    i += f64::from(v.r) * a.sin() + f64::from(v.i) * a.cos();
                }
                assert!((r - f64::from(out[k].r)).abs() < 1e-2 && (i - f64::from(out[k].i)).abs() < 1e-2, "n={n} k={k}: {r},{i} vs {},{}", out[k].r, out[k].i);
            }
        }
    }
}
