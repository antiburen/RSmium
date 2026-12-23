//! CELT: cuantificacion vectorial piramidal y reparto de bandas (RFC 6716, 4.3.4).

use super::*;

// ---------------------------------------------------------------------------------------
// PVQ

/// Pulsos de una banda como mucho (`get_pulses` de la pseudo-asignacion maxima, 40).
pub(super) const PVQ_K: usize = 128;
/// Filas y columnas de la tabla V(N, K).
const PVQ_ROWS: usize = MAX_BAND + 1;
const PVQ_COLS: usize = PVQ_K + 1;

/// V(N, K) para N <= `MAX_BAND` y K <= `PVQ_K`: numero de vectores de N enteros con suma de
/// valores absolutos K, `V(N, K) = V(N-1, K) + V(N, K-1) + V(N-1, K-1)` (saturando en `u32::MAX`:
/// el codificador no pide bandas cuyo V no quepa en 32 bits, y asi la tabla ocupa la mitad). Se calcula al
/// compilar: no depende del flujo. Por columnas de K: al decodificar, N baja de uno en uno con K
/// casi siempre igual, y las entradas que se leen quedan seguidas.
static PVQ_V: [u32; PVQ_ROWS * PVQ_COLS] = pvq_table();

const fn pvq_table() -> [u32; PVQ_ROWS * PVQ_COLS] {
    let mut t = [0u32; PVQ_ROWS * PVQ_COLS];
    t[0] = 1;
    let mut nn = 1;
    while nn < PVQ_ROWS {
        t[nn] = 1;
        let mut kk = 1;
        while kk < PVQ_COLS {
            let a = t[kk * PVQ_ROWS + nn - 1];
            let b = t[(kk - 1) * PVQ_ROWS + nn];
            let c = t[(kk - 1) * PVQ_ROWS + nn - 1];
            t[kk * PVQ_ROWS + nn] = a.saturating_add(b).saturating_add(c);
            kk += 1;
        }
        nn += 1;
    }
    t
}

/// V(n, k) de la tabla.
#[inline]
fn pvq_v(n: usize, k: usize) -> u32 {
    PVQ_V[k * PVQ_ROWS + n]
}

/// Decodifica un vector de `y.len()` enteros con suma de valores absolutos `k` (RFC 6716,
/// 4.3.4.1). `y.len() <= MAX_BAND` y `k <= PVQ_K` siempre (el tamano de banda mayor y los pulsos
/// de la pseudo-asignacion mayor); fuera de ahi, ceros.
pub(super) fn pvq_decode(y: &mut [i32], k: usize, rd: &mut RangeDecoder) {
    let n = y.len();
    if n >= PVQ_ROWS || k >= PVQ_COLS {
        y.fill(0);
        return;
    }
    let mut i = u64::from(rd.uint(pvq_v(n, k)));
    let mut k = k;
    // La columna de la tabla con los pulsos que quedan: `column[n]` es V(n, k).
    let columns = PVQ_V.as_chunks::<PVQ_ROWS>().0;
    let mut column = &columns[k];
    let mut j = 0;
    // Sin pulsos, lo que queda es cero (y `i`, 0): en las bandas con pocos, casi todo el vector.
    while j < n && k > 0 {
        let a = u64::from(column[n - j - 1]);
        let b = u64::from(column[n - j]);
        let mut p = (a + b) / 2;
        // El signo sin salto (no se puede predecir).
        let neg = i >= p;
        i -= if neg { p } else { 0 };
        let k0 = k;
        p = p.saturating_sub(a);
        while p > i && k > 0 {
            k -= 1;
            column = &columns[k];
            p = p.saturating_sub(u64::from(column[n - j - 1]));
        }
        let mag = (k0 - k) as i32;
        y[j] = if neg { -mag } else { mag };
        i = i.saturating_sub(p);
        j += 1;
    }
    y[j..].fill(0);
}

pub(super) fn exp_rotation1(x: &mut [f32], len: usize, stride: usize, c: f32, s: f32) {
    if len <= stride {
        return;
    }
    if stride == 1 {
        rotate_chain(&mut x[..len], c, s);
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

/// [`exp_rotation1`] con paso 1, donde cada giro usa lo que acaba de dejar el anterior: ese valor
/// se lleva en un registro en vez de escribirlo y volverlo a leer (las mismas operaciones).
fn rotate_chain(x: &mut [f32], c: f32, s: f32) {
    let len = x.len();
    let mut carry = x[0];
    for i in 0..len - 1 {
        let x2 = x[i + 1];
        x[i] = c * carry - s * x2;
        carry = c * x2 + s * carry;
    }
    x[len - 1] = carry;
    if len > 2 {
        let mut carry = x[len - 2];
        for i in (0..len - 2).rev() {
            let x1 = x[i];
            x[i + 1] = c * carry + s * x1;
            carry = c * x1 - s * carry;
        }
        x[0] = carry;
    }
}

pub(super) fn exp_rotation(x: &mut [f32], len: usize, dir: i32, stride: usize, k: i32, spread: i32) {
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

pub(super) fn renormalise_vector(x: &mut [f32], gain: f32) {
    let e: f32 = 1e-15 + x.iter().map(|v| v * v).sum::<f32>();
    let g = gain / e.sqrt();
    for v in x.iter_mut() {
        *v *= g;
    }
}

pub(super) fn extract_collapse_mask(iy: &[i32], b: usize) -> u32 {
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

pub(super) fn haar1(x: &mut [f32], n0: usize, stride: usize) {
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

pub(super) fn deinterleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32; MAX_BAND]) {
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

pub(super) fn interleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32; MAX_BAND]) {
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

pub(super) fn compute_qn(n: i32, b: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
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

pub(super) fn stereo_merge(x: &mut [f32], y: &mut [f32], mid: f32) {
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
pub(super) struct BandCtx<'a, 'b> {
    pub(super) rd: &'a mut RangeDecoder<'b>,
    pub(super) remaining_bits: i32,
    pub(super) seed: u32,
    pub(super) spread: i32,
    pub(super) intensity: usize,
    pub(super) tf_change: i32,
    pub(super) band: usize,
    pub(super) iy: &'a mut [i32; MAX_BAND],
    pub(super) tmp: &'a mut [f32; MAX_BAND],
}

#[allow(clippy::too_many_arguments)]
pub(super) fn quant_band(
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
            pvq_decode(iy, k as usize, cx.rd);
            // Entera: con `k` <= `PVQ_K` los cuadrados suman 16 384 como mucho, exactos tambien en
            // coma flotante, y asi se puede sumar de varios en varios.
            let ryy = iy.iter().map(|&v| v * v).sum::<i32>() as f32;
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
pub(super) fn split_band(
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
