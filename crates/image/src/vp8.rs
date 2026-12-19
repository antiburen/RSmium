//! Decodificador VP8 (fotogramas clave de WebP con perdida), segun RFC 6386.

use crate::Error;
use crate::vp8_tables::{AC_Q, COEFF_UPDATE_PROBS, DC_Q, DEFAULT_COEFF_PROBS, KF_BMODE_PROBS};

struct Bool<'a> {
    d: &'a [u8],
    pos: usize,
    value: u64,
    range: u32,
    bits: i32,
    over: u32,
}

impl<'a> Bool<'a> {
    fn new(d: &'a [u8]) -> Self {
        let mut b = Bool { d, pos: 0, value: 0, range: 254, bits: -8, over: 0 };
        b.load();
        b
    }
    fn load(&mut self) {
        if self.pos + 7 <= self.d.len() {
            let mut v = 0u64;
            for &x in &self.d[self.pos..self.pos + 7] {
                v = (v << 8) | x as u64;
            }
            self.pos += 7;
            self.value = (self.value << 56) | v;
            self.bits += 56;
        } else if self.pos < self.d.len() {
            self.value = (self.value << 8) | self.d[self.pos] as u64;
            self.pos += 1;
            self.bits += 8;
        } else {
            self.value <<= 8;
            self.bits += 8;
            self.over += 1;
        }
    }
    #[inline]
    fn bit(&mut self, prob: u32) -> u32 {
        if self.bits < 0 {
            self.load();
        }
        let pos = self.bits as u32;
        let split = (self.range * prob) >> 8;
        let value = (self.value >> pos) as u32;
        let mut range;
        let bit;
        if value > split {
            range = self.range - split;
            self.value -= ((split + 1) as u64) << pos;
            bit = 1;
        } else {
            range = split + 1;
            bit = 0;
        }
        let shift = 7 ^ (31 - range.leading_zeros());
        range <<= shift;
        self.bits -= shift as i32;
        self.range = range - 1;
        bit
    }
    fn lit(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit(128);
        }
        v
    }
    fn signed(&mut self, n: u32) -> i32 {
        let v = self.lit(n) as i32;
        if self.bit(128) == 1 { -v } else { v }
    }
    fn flag_signed(&mut self, n: u32) -> i32 {
        if self.bit(128) == 1 { self.signed(n) } else { 0 }
    }
    /// Se leyeron bits mas alla del final.
    fn eof(&self) -> bool {
        self.over > 1
    }
}

const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const CAT3: [u8; 3] = [173, 148, 140];
const CAT4: [u8; 4] = [176, 155, 140, 135];
const CAT5: [u8; 5] = [180, 157, 141, 134, 130];
const CAT6: [u8; 11] = [254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129];

// Modos de subbloque.
const B_DC: u8 = 0;
const B_TM: u8 = 1;
const B_VE: u8 = 2;
const B_HE: u8 = 3;
const B_LD: u8 = 4;
const B_RD: u8 = 5;
const B_VR: u8 = 6;
const B_VL: u8 = 7;
const B_HD: u8 = 8;
const B_HU: u8 = 9;
// Modos de macrobloque.
const DC_PRED: u8 = 0;
const V_PRED: u8 = 1;
const H_PRED: u8 = 2;
const TM_PRED: u8 = 3;
const B_PRED: u8 = 4;

#[derive(Clone, Copy, Default)]
struct Seg {
    q: i32,
    lf: i32,
}

struct Header {
    w: usize,
    h: usize,
    seg_enabled: bool,
    seg_update_map: bool,
    seg_abs: bool,
    seg: [Seg; 4],
    seg_probs: [u32; 3],
    simple: bool,
    lf_level: i32,
    sharp: i32,
    lf_delta: bool,
    ref_delta0: i32,
    mode_delta0: i32,
    nparts: usize,
    qi: i32,
    qd: [i32; 5],
    skip_prob: Option<u32>,
}

pub(crate) fn dims(d: &[u8]) -> Result<(u32, u32), Error> {
    if d.len() < 10 {
        return Err(Error::Truncated);
    }
    if d[0] & 1 != 0 {
        return Err(Error::Unsupported("VP8 sin fotograma clave"));
    }
    if d[3..6] != [0x9d, 0x01, 0x2a] {
        return Err(Error::Corrupt("codigo de inicio VP8"));
    }
    let w = u16::from_le_bytes([d[6], d[7]]) as u32 & 0x3fff;
    let h = u16::from_le_bytes([d[8], d[9]]) as u32 & 0x3fff;
    if w == 0 || h == 0 {
        return Err(Error::Corrupt("dimensiones VP8"));
    }
    Ok((w, h))
}

pub(crate) struct Decoded {
    /// RGBA recto (alfa 255), `w * h * 4`.
    pub rgba: Vec<u8>,
    /// Filas de pixeles completamente decodificadas.
    pub rows: usize,
}

struct MbInfo {
    mode: u8,
    skip_all: bool,
    seg: u8,
    inner: bool,
}

pub(crate) fn decode(d: &[u8], max_pixels: u64) -> Result<Decoded, Error> {
    let (w, h) = dims(d)?;
    if (w as u64) * (h as u64) > max_pixels {
        return Err(Error::TooLarge);
    }
    let first_size = ((d[0] as usize) | (d[1] as usize) << 8 | (d[2] as usize) << 16) >> 5;
    let body = &d[10..];
    if body.len() < first_size.min(1) {
        return Err(Error::Truncated);
    }
    let first_end = first_size.min(body.len());
    let mut br = Bool::new(&body[..first_end]);
    let mut hd = Header {
        w: w as usize,
        h: h as usize,
        seg_enabled: false,
        seg_update_map: false,
        seg_abs: false,
        seg: [Seg::default(); 4],
        seg_probs: [255; 3],
        simple: false,
        lf_level: 0,
        sharp: 0,
        lf_delta: false,
        ref_delta0: 0,
        mode_delta0: 0,
        nparts: 1,
        qi: 0,
        qd: [0; 5],
        skip_prob: None,
    };
    br.lit(2); // espacio de color y recorte
    hd.seg_enabled = br.lit(1) == 1;
    if hd.seg_enabled {
        hd.seg_update_map = br.lit(1) == 1;
        if br.lit(1) == 1 {
            hd.seg_abs = br.lit(1) == 1;
            for s in &mut hd.seg {
                s.q = br.flag_signed(7);
            }
            for s in &mut hd.seg {
                s.lf = br.flag_signed(6);
            }
        }
        if hd.seg_update_map {
            for p in &mut hd.seg_probs {
                *p = if br.lit(1) == 1 { br.lit(8) } else { 255 };
            }
        }
    }
    hd.simple = br.lit(1) == 1;
    hd.lf_level = br.lit(6) as i32;
    hd.sharp = br.lit(3) as i32;
    hd.lf_delta = br.lit(1) == 1;
    if hd.lf_delta && br.lit(1) == 1 {
        for i in 0..4 {
            if br.lit(1) == 1 {
                let v = br.signed(6);
                if i == 0 {
                    hd.ref_delta0 = v;
                }
            }
        }
        for i in 0..4 {
            if br.lit(1) == 1 {
                let v = br.signed(6);
                if i == 0 {
                    hd.mode_delta0 = v;
                }
            }
        }
    }
    hd.nparts = 1 << br.lit(2);
    hd.qi = br.lit(7) as i32;
    for q in &mut hd.qd {
        *q = br.flag_signed(4);
    }
    br.lit(1); // refresh_entropy_probs
    let mut probs = DEFAULT_COEFF_PROBS;
    for (i, p) in probs.iter_mut().enumerate() {
        if br.bit(COEFF_UPDATE_PROBS[i] as u32) == 1 {
            *p = br.lit(8) as u8;
        }
    }
    if br.lit(1) == 1 {
        hd.skip_prob = Some(br.lit(8));
    }
    if br.eof() {
        return Err(Error::Truncated);
    }
    // Particiones de tokens.
    let rest = &body[first_end..];
    let sizes_len = 3 * (hd.nparts - 1);
    let mut parts: Vec<&[u8]> = Vec::new();
    if rest.len() < sizes_len {
        return Err(Error::Truncated);
    }
    let mut p = sizes_len;
    for i in 0..hd.nparts {
        let sz = if i + 1 < hd.nparts {
            rest[3 * i] as usize | (rest[3 * i + 1] as usize) << 8 | (rest[3 * i + 2] as usize) << 16
        } else {
            rest.len().saturating_sub(p)
        };
        let s = p.min(rest.len());
        let e = (p + sz).min(rest.len());
        parts.push(&rest[s..e]);
        p += sz;
    }
    let mut toks: Vec<Bool> = parts.iter().map(|p| Bool::new(p)).collect();

    let (mbw, mbh) = (hd.w.div_ceil(16), hd.h.div_ceil(16));
    let ys = mbw * 16;
    let cs = mbw * 8;
    let mut yp = vec![0u8; ys * mbh * 16];
    let mut up = vec![0u8; cs * mbh * 8];
    let mut vp = vec![0u8; cs * mbh * 8];
    // Cuantificadores por segmento.
    let mut dq = [[0i32; 6]; 4];
    for (s, e) in dq.iter_mut().enumerate() {
        let base = if hd.seg_enabled { if hd.seg_abs { hd.seg[s].q } else { hd.qi + hd.seg[s].q } } else { hd.qi };
        let c = |v: i32| v.clamp(0, 127) as usize;
        e[0] = DC_Q[c(base + hd.qd[0])] as i32;
        e[1] = AC_Q[c(base)] as i32;
        e[2] = DC_Q[c(base + hd.qd[1])] as i32 * 2;
        e[3] = (AC_Q[c(base + hd.qd[2])] as i32 * 155 / 100).max(8);
        e[4] = (DC_Q[c(base + hd.qd[3])] as i32).min(132);
        e[5] = AC_Q[c(base + hd.qd[4])] as i32;
    }
    let mut infos: Vec<MbInfo> = Vec::with_capacity(mbw * mbh);
    let mut top_nz = vec![[0u8; 9]; mbw];
    let mut top_modes = vec![[B_DC; 4]; mbw];
    let mut rows_done = 0usize;
    let mut coef = [0i16; 25 * 16];
    'rows: for my in 0..mbh {
        let mut left_nz = [0u8; 9];
        let mut left_modes = [B_DC; 4];
        let tb = my % hd.nparts;
        for mx in 0..mbw {
            // Modos (primera particion).
            let seg =
                if hd.seg_update_map { if br.bit(hd.seg_probs[0]) == 1 { 2 + br.bit(hd.seg_probs[2]) } else { br.bit(hd.seg_probs[1]) } } else { 0 } as u8;
            let skip = match hd.skip_prob {
                Some(p) => br.bit(p) == 1,
                None => false,
            };
            let mut bm = [B_DC; 16];
            let ymode = if br.bit(145) == 0 {
                B_PRED
            } else if br.bit(156) == 0 {
                if br.bit(163) == 0 { DC_PRED } else { V_PRED }
            } else if br.bit(128) == 0 {
                H_PRED
            } else {
                TM_PRED
            };
            if ymode == B_PRED {
                for i in 0..16 {
                    let (bx, by) = (i & 3, i >> 2);
                    let a = if by == 0 { top_modes[mx][bx] } else { bm[i - 4] } as usize;
                    let l = if bx == 0 { left_modes[by] } else { bm[i - 1] } as usize;
                    let pr = &KF_BMODE_PROBS[(a * 10 + l) * 9..(a * 10 + l) * 9 + 9];
                    bm[i] = read_bmode(&mut br, pr);
                }
            } else {
                let m = match ymode {
                    DC_PRED => B_DC,
                    V_PRED => B_VE,
                    H_PRED => B_HE,
                    _ => B_TM,
                };
                bm = [m; 16];
            }
            for i in 0..4 {
                top_modes[mx][i] = bm[12 + i];
                left_modes[i] = bm[i * 4 + 3];
            }
            let uvmode = if br.bit(142) == 0 {
                DC_PRED
            } else if br.bit(114) == 0 {
                V_PRED
            } else if br.bit(183) == 0 {
                H_PRED
            } else {
                TM_PRED
            };
            if br.eof() {
                break 'rows;
            }
            // Coeficientes.
            coef.fill(0);
            let mut nzmask = false;
            let tn = &mut top_nz[mx];
            let i16m = ymode != B_PRED;
            if !skip {
                let q = &dq[seg as usize & 3];
                let t = &mut toks[tb];
                let mut dc_inject = [0i16; 16];
                let first = if i16m {
                    let ctx = (tn[8] + left_nz[8]) as usize;
                    let mut y2 = [0i16; 16];
                    let nz = read_coefs(t, &probs, 1, ctx, 0, q[2], q[3], &mut y2);
                    let f = (nz > 0) as u8;
                    tn[8] = f;
                    left_nz[8] = f;
                    if nz > 0 {
                        inv_wht(&y2, &mut dc_inject);
                    }
                    1
                } else {
                    0
                };
                let ytype = if i16m { 0 } else { 3 };
                for by in 0..4 {
                    for bx in 0..4 {
                        let ctx = (tn[bx] + left_nz[by]) as usize;
                        let blk = &mut coef[(by * 4 + bx) * 16..(by * 4 + bx) * 16 + 16];
                        let nz = read_coefs(t, &probs, ytype, ctx, first, q[0], q[1], blk);
                        if i16m {
                            blk[0] = dc_inject[by * 4 + bx];
                        }
                        let f = (nz > first) as u8;
                        tn[bx] = f;
                        left_nz[by] = f;
                        if nz > 1 || blk[0] != 0 {
                            nzmask = true;
                        }
                    }
                }
                for pl in 0..2 {
                    for by in 0..2 {
                        for bx in 0..2 {
                            let ti = 4 + pl * 2 + bx;
                            let li = 4 + pl * 2 + by;
                            let ctx = (tn[ti] + left_nz[li]) as usize;
                            let o = (16 + pl * 4 + by * 2 + bx) * 16;
                            let blk = &mut coef[o..o + 16];
                            let nz = read_coefs(t, &probs, 2, ctx, 0, q[4], q[5], blk);
                            let f = (nz > 0) as u8;
                            tn[ti] = f;
                            left_nz[li] = f;
                            if nz > 1 || blk[0] != 0 {
                                nzmask = true;
                            }
                        }
                    }
                }
                if t.eof() {
                    break 'rows;
                }
            } else {
                for i in 0..8 {
                    tn[i] = 0;
                    left_nz[i] = 0;
                }
                if i16m {
                    tn[8] = 0;
                    left_nz[8] = 0;
                }
            }
            // Reconstruccion.
            recon(&mut yp, &mut up, &mut vp, ys, cs, mx, my, mbw, ymode, uvmode, &bm, &coef, nzmask);
            infos.push(MbInfo { mode: ymode, skip_all: !nzmask, seg, inner: ymode == B_PRED });
        }
        rows_done = my + 1;
    }
    // Filtro de bucle.
    if hd.lf_level != 0 {
        loop_filter(&hd, &infos, mbw, rows_done, &mut yp, &mut up, &mut vp, ys, cs);
    }
    let rows_px = if rows_done == mbh { hd.h } else { rows_done * 16 };
    let rgba = to_rgba(&yp, &up, &vp, ys, cs, hd.w, hd.h);
    Ok(Decoded { rgba, rows: rows_px })
}

fn read_bmode(br: &mut Bool, p: &[u8]) -> u8 {
    let b = |br: &mut Bool, i: usize| br.bit(p[i] as u32);
    if b(br, 0) == 0 {
        return B_DC;
    }
    if b(br, 1) == 0 {
        return B_TM;
    }
    if b(br, 2) == 0 {
        return B_VE;
    }
    if b(br, 3) == 0 {
        if b(br, 4) == 0 {
            return B_HE;
        }
        return if b(br, 5) == 0 { B_RD } else { B_VR };
    }
    if b(br, 6) == 0 {
        return B_LD;
    }
    if b(br, 7) == 0 {
        return B_VL;
    }
    if b(br, 8) == 0 { B_HD } else { B_HU }
}

#[allow(clippy::too_many_arguments)]
fn read_coefs(t: &mut Bool, probs: &[u8; 1056], ty: usize, ctx0: usize, first: usize, dcq: i32, acq: i32, out: &mut [i16]) -> usize {
    let pr = |ty: usize, n: usize, ctx: usize| -> usize { ((ty * 8 + BANDS[n]) * 3 + ctx) * 11 };
    let mut n = first;
    let mut p = pr(ty, n, ctx0);
    while n < 16 {
        if t.bit(probs[p] as u32) == 0 {
            return n;
        }
        while t.bit(probs[p + 1] as u32) == 0 {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = pr(ty, n, 0);
        }
        let v: i32;
        let next_ctx;
        if t.bit(probs[p + 2] as u32) == 0 {
            v = 1;
            next_ctx = 1;
        } else {
            next_ctx = 2;
            if t.bit(probs[p + 3] as u32) == 0 {
                v = if t.bit(probs[p + 4] as u32) == 0 { 2 } else { 3 + t.bit(probs[p + 5] as u32) as i32 };
            } else if t.bit(probs[p + 6] as u32) == 0 {
                if t.bit(probs[p + 7] as u32) == 0 {
                    v = 5 + t.bit(159) as i32;
                } else {
                    let a = t.bit(165) as i32;
                    v = 7 + 2 * a + t.bit(145) as i32;
                }
            } else {
                let b1 = t.bit(probs[p + 8] as u32);
                let b0 = t.bit(probs[p + 9 + b1 as usize] as u32);
                let (tab, base): (&[u8], i32) = match 2 * b1 + b0 {
                    0 => (&CAT3, 11),
                    1 => (&CAT4, 19),
                    2 => (&CAT5, 35),
                    _ => (&CAT6, 67),
                };
                let mut e = 0i32;
                for &pp in tab {
                    e = (e << 1) | t.bit(pp as u32) as i32;
                }
                v = base + e;
            }
        }
        let neg = t.bit(128) == 1;
        let q = if n == 0 { dcq } else { acq };
        let val = (if neg { -v } else { v }).wrapping_mul(q);
        out[ZIGZAG[n]] = val as i16;
        n += 1;
        p = pr(ty, n.min(16), next_ctx);
        if n == 16 {
            return 16;
        }
    }
    16
}

fn inv_wht(i: &[i16; 16], o: &mut [i16; 16]) {
    let mut tmp = [0i32; 16];
    for c in 0..4 {
        let a1 = i[c] as i32 + i[12 + c] as i32;
        let b1 = i[4 + c] as i32 + i[8 + c] as i32;
        let c1 = i[4 + c] as i32 - i[8 + c] as i32;
        let d1 = i[c] as i32 - i[12 + c] as i32;
        tmp[c] = a1 + b1;
        tmp[4 + c] = c1 + d1;
        tmp[8 + c] = a1 - b1;
        tmp[12 + c] = d1 - c1;
    }
    for r in 0..4 {
        let t = &tmp[r * 4..r * 4 + 4];
        let a1 = t[0] + t[3];
        let b1 = t[1] + t[2];
        let c1 = t[1] - t[2];
        let d1 = t[0] - t[3];
        o[r * 4] = ((a1 + b1 + 3) >> 3) as i16;
        o[r * 4 + 1] = ((c1 + d1 + 3) >> 3) as i16;
        o[r * 4 + 2] = ((a1 - b1 + 3) >> 3) as i16;
        o[r * 4 + 3] = ((d1 - c1 + 3) >> 3) as i16;
    }
}

fn idct_add(c: &[i16], dst: &mut [u8], stride: usize, base: usize) {
    const S: i64 = 35468;
    const C: i64 = 20091;
    let mut tmp = [0i64; 16];
    for i in 0..4 {
        let (i0, i4, i8, i12) = (c[i] as i64, c[4 + i] as i64, c[8 + i] as i64, c[12 + i] as i64);
        let a1 = i0 + i8;
        let b1 = i0 - i8;
        let t1 = (i4 * S) >> 16;
        let t2 = i12 + ((i12 * C) >> 16);
        let c1 = t1 - t2;
        let t1 = i4 + ((i4 * C) >> 16);
        let t2 = (i12 * S) >> 16;
        let d1 = t1 + t2;
        tmp[i] = a1 + d1;
        tmp[12 + i] = a1 - d1;
        tmp[4 + i] = b1 + c1;
        tmp[8 + i] = b1 - c1;
    }
    for r in 0..4 {
        let t = &tmp[r * 4..r * 4 + 4];
        let a1 = t[0] + t[2];
        let b1 = t[0] - t[2];
        let t1 = (t[1] * S) >> 16;
        let t2 = t[3] + ((t[3] * C) >> 16);
        let c1 = t1 - t2;
        let t1 = t[1] + ((t[1] * C) >> 16);
        let t2 = (t[3] * S) >> 16;
        let d1 = t1 + t2;
        let row = [(a1 + d1 + 4) >> 3, (b1 + c1 + 4) >> 3, (b1 - c1 + 4) >> 3, (a1 - d1 + 4) >> 3];
        for (k, v) in row.iter().enumerate() {
            let o = base + r * stride + k;
            dst[o] = (dst[o] as i64 + v).clamp(0, 255) as u8;
        }
    }
}

fn add_block(c: &[i16], dst: &mut [u8], stride: usize, base: usize) {
    if c[1..].iter().all(|&v| v == 0) {
        if c[0] == 0 {
            return;
        }
        let dc = (c[0] as i32 + 4) >> 3;
        for r in 0..4 {
            for k in 0..4 {
                let o = base + r * stride + k;
                dst[o] = (dst[o] as i32 + dc).clamp(0, 255) as u8;
            }
        }
    } else {
        idct_add(c, dst, stride, base);
    }
}

/// Pixel con bordes virtuales: arriba 127, izquierda 129.
#[inline]
fn px(p: &[u8], stride: usize, x: isize, y: isize) -> u8 {
    if y < 0 {
        127
    } else if x < 0 {
        129
    } else {
        p[y as usize * stride + x as usize]
    }
}

#[allow(clippy::too_many_arguments)]
fn predict_block(p: &mut [u8], stride: usize, x0: usize, y0: usize, n: usize, mode: u8) {
    let (xi, yi) = (x0 as isize, y0 as isize);
    let top: Vec<u8> = (0..n as isize).map(|i| px(p, stride, xi + i, yi - 1)).collect();
    let left: Vec<u8> = (0..n as isize).map(|i| px(p, stride, xi - 1, yi + i)).collect();
    let tl = px(p, stride, xi - 1, yi - 1);
    let shift = if n == 16 { 3 } else { 2 };
    match mode {
        DC_PRED => {
            let v = match (y0 > 0, x0 > 0) {
                (true, true) => {
                    let s: u32 = top.iter().chain(left.iter()).map(|&v| v as u32).sum();
                    (s + n as u32) >> (shift + 2)
                }
                (true, false) => (top.iter().map(|&v| v as u32).sum::<u32>() + (n as u32 >> 1)) >> (shift + 1),
                (false, true) => (left.iter().map(|&v| v as u32).sum::<u32>() + (n as u32 >> 1)) >> (shift + 1),
                _ => 128,
            } as u8;
            for r in 0..n {
                p[(y0 + r) * stride + x0..(y0 + r) * stride + x0 + n].fill(v);
            }
        }
        V_PRED => {
            for r in 0..n {
                p[(y0 + r) * stride + x0..(y0 + r) * stride + x0 + n].copy_from_slice(&top);
            }
        }
        H_PRED => {
            for r in 0..n {
                p[(y0 + r) * stride + x0..(y0 + r) * stride + x0 + n].fill(left[r]);
            }
        }
        _ => {
            for r in 0..n {
                for c in 0..n {
                    p[(y0 + r) * stride + x0 + c] = (left[r] as i32 + top[c] as i32 - tl as i32).clamp(0, 255) as u8;
                }
            }
        }
    }
}

fn avg3(a: u8, b: u8, c: u8) -> u8 {
    ((a as u32 + 2 * b as u32 + c as u32 + 2) >> 2) as u8
}
fn avg2(a: u8, b: u8) -> u8 {
    ((a as u32 + b as u32 + 1) >> 1) as u8
}

fn predict4(mode: u8, a: &[u8; 8], l: &[u8; 4], p: u8) -> [[u8; 4]; 4] {
    let mut b = [[0u8; 4]; 4];
    // E: L3 L2 L1 L0 P A0 A1 A2 A3
    let e = [l[3], l[2], l[1], l[0], p, a[0], a[1], a[2], a[3]];
    match mode {
        B_DC => {
            let s: u32 = a[..4].iter().chain(l.iter()).map(|&v| v as u32).sum();
            let v = ((s + 4) >> 3) as u8;
            b = [[v; 4]; 4];
        }
        B_TM => {
            for r in 0..4 {
                for c in 0..4 {
                    b[r][c] = (l[r] as i32 + a[c] as i32 - p as i32).clamp(0, 255) as u8;
                }
            }
        }
        B_VE => {
            let ap = [p, a[0], a[1], a[2], a[3], a[4]];
            for c in 0..4 {
                let v = avg3(ap[c], ap[c + 1], ap[c + 2]);
                for r in 0..4 {
                    b[r][c] = v;
                }
            }
        }
        B_HE => {
            let rows = [avg3(p, l[0], l[1]), avg3(l[0], l[1], l[2]), avg3(l[1], l[2], l[3]), avg3(l[2], l[3], l[3])];
            for r in 0..4 {
                b[r] = [rows[r]; 4];
            }
        }
        B_LD => {
            for r in 0..4 {
                for c in 0..4 {
                    b[r][c] = if r + c == 6 { avg3(a[6], a[7], a[7]) } else { avg3(a[r + c], a[r + c + 1], a[r + c + 2]) };
                }
            }
        }
        B_RD => {
            for r in 0..4 {
                for c in 0..4 {
                    b[r][c] = avg3(e[3 - r + c], e[4 - r + c], e[5 - r + c]);
                }
            }
        }
        B_VR => {
            b[3][0] = avg3(e[1], e[2], e[3]);
            b[2][0] = avg3(e[2], e[3], e[4]);
            b[3][1] = avg3(e[3], e[4], e[5]);
            b[1][0] = b[3][1];
            b[2][1] = avg2(e[4], e[5]);
            b[0][0] = b[2][1];
            b[3][2] = avg3(e[4], e[5], e[6]);
            b[1][1] = b[3][2];
            b[2][2] = avg2(e[5], e[6]);
            b[0][1] = b[2][2];
            b[3][3] = avg3(e[5], e[6], e[7]);
            b[1][2] = b[3][3];
            b[2][3] = avg2(e[6], e[7]);
            b[0][2] = b[2][3];
            b[1][3] = avg3(e[6], e[7], e[8]);
            b[0][3] = avg2(e[7], e[8]);
        }
        B_VL => {
            b[0][0] = avg2(a[0], a[1]);
            b[1][0] = avg3(a[0], a[1], a[2]);
            b[2][0] = avg2(a[1], a[2]);
            b[0][1] = b[2][0];
            b[1][1] = avg3(a[1], a[2], a[3]);
            b[3][0] = b[1][1];
            b[2][1] = avg2(a[2], a[3]);
            b[0][2] = b[2][1];
            b[3][1] = avg3(a[2], a[3], a[4]);
            b[1][2] = b[3][1];
            b[2][2] = avg2(a[3], a[4]);
            b[0][3] = b[2][2];
            b[3][2] = avg3(a[3], a[4], a[5]);
            b[1][3] = b[3][2];
            b[2][3] = avg3(a[4], a[5], a[6]);
            b[3][3] = avg3(a[5], a[6], a[7]);
        }
        B_HD => {
            b[3][0] = avg2(e[0], e[1]);
            b[3][1] = avg3(e[0], e[1], e[2]);
            b[2][0] = avg2(e[1], e[2]);
            b[3][2] = b[2][0];
            b[2][1] = avg3(e[1], e[2], e[3]);
            b[3][3] = b[2][1];
            b[2][2] = avg2(e[2], e[3]);
            b[1][0] = b[2][2];
            b[2][3] = avg3(e[2], e[3], e[4]);
            b[1][1] = b[2][3];
            b[1][2] = avg2(e[3], e[4]);
            b[0][0] = b[1][2];
            b[1][3] = avg3(e[3], e[4], e[5]);
            b[0][1] = b[1][3];
            b[0][2] = avg3(e[4], e[5], e[6]);
            b[0][3] = avg3(e[5], e[6], e[7]);
        }
        _ => {
            b[0][0] = avg2(l[0], l[1]);
            b[0][1] = avg3(l[0], l[1], l[2]);
            b[0][2] = avg2(l[1], l[2]);
            b[1][0] = b[0][2];
            b[0][3] = avg3(l[1], l[2], l[3]);
            b[1][1] = b[0][3];
            b[1][2] = avg2(l[2], l[3]);
            b[2][0] = b[1][2];
            b[1][3] = avg3(l[2], l[3], l[3]);
            b[2][1] = b[1][3];
            b[2][2] = l[3];
            b[2][3] = l[3];
            b[3] = [l[3]; 4];
        }
    }
    b
}

#[allow(clippy::too_many_arguments)]
fn recon(
    yp: &mut [u8],
    up: &mut [u8],
    vp: &mut [u8],
    ys: usize,
    cs: usize,
    mx: usize,
    my: usize,
    mbw: usize,
    ymode: u8,
    uvmode: u8,
    bm: &[u8; 16],
    coef: &[i16; 400],
    _nz: bool,
) {
    let (x0, y0) = (mx * 16, my * 16);
    if ymode == B_PRED {
        // Pixeles por encima y a la derecha del macrobloque (para los subbloques de la columna 3).
        let mut tr = [127u8; 4];
        if my > 0 {
            for (i, t) in tr.iter_mut().enumerate() {
                *t = if mx + 1 < mbw { yp[(y0 - 1) * ys + x0 + 16 + i] } else { yp[(y0 - 1) * ys + x0 + 15] };
            }
        }
        for i in 0..16 {
            let (bx, by) = (i & 3, i >> 2);
            let (sx, sy) = ((x0 + bx * 4) as isize, (y0 + by * 4) as isize);
            let mut a = [0u8; 8];
            for (k, v) in a.iter_mut().enumerate().take(4) {
                *v = px(yp, ys, sx + k as isize, sy - 1);
            }
            if bx == 3 {
                a[4..8].copy_from_slice(&tr);
            } else {
                for k in 4..8 {
                    a[k] = px(yp, ys, sx + k as isize, sy - 1);
                }
            }
            let mut l = [0u8; 4];
            for (k, v) in l.iter_mut().enumerate() {
                *v = px(yp, ys, sx - 1, sy + k as isize);
            }
            let p = px(yp, ys, sx - 1, sy - 1);
            let b = predict4(bm[i], &a, &l, p);
            for r in 0..4 {
                let o = (sy as usize + r) * ys + sx as usize;
                yp[o..o + 4].copy_from_slice(&b[r]);
            }
            add_block(&coef[i * 16..i * 16 + 16], yp, ys, sy as usize * ys + sx as usize);
        }
    } else {
        predict_block(yp, ys, x0, y0, 16, ymode);
        for i in 0..16 {
            let (bx, by) = (i & 3, i >> 2);
            add_block(&coef[i * 16..i * 16 + 16], yp, ys, (y0 + by * 4) * ys + x0 + bx * 4);
        }
    }
    let (cx, cy) = (mx * 8, my * 8);
    for (pl, plane) in [up, vp].into_iter().enumerate() {
        predict_block(plane, cs, cx, cy, 8, uvmode);
        for i in 0..4 {
            let (bx, by) = (i & 1, i >> 1);
            let o = (16 + pl * 4 + i) * 16;
            add_block(&coef[o..o + 16], plane, cs, (cy + by * 4) * cs + cx + bx * 4);
        }
    }
}

// ---------------------------------------------------------------- filtro de bucle

#[inline]
fn sclip1(v: i32) -> i32 {
    v.clamp(-128, 127)
}
#[inline]
fn sclip2(v: i32) -> i32 {
    v.clamp(-16, 15)
}
#[inline]
fn clip1(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

struct Edge<'a> {
    p: &'a mut [u8],
    pos: usize,
    step: usize,
}

impl Edge<'_> {
    #[inline]
    fn g(&self, k: isize) -> i32 {
        self.p[(self.pos as isize + k * self.step as isize) as usize] as i32
    }
    #[inline]
    fn s(&mut self, k: isize, v: u8) {
        let i = (self.pos as isize + k * self.step as isize) as usize;
        self.p[i] = v;
    }
    fn needs(&self, t: i32) -> bool {
        let (p1, p0, q0, q1) = (self.g(-2), self.g(-1), self.g(0), self.g(1));
        4 * (p0 - q0).abs() + (p1 - q1).abs() <= t
    }
    fn needs2(&self, t: i32, it: i32) -> bool {
        if !self.needs(t) {
            return false;
        }
        let (p3, p2, p1, p0, q0, q1, q2, q3) = (self.g(-4), self.g(-3), self.g(-2), self.g(-1), self.g(0), self.g(1), self.g(2), self.g(3));
        (p3 - p2).abs() <= it && (p2 - p1).abs() <= it && (p1 - p0).abs() <= it && (q3 - q2).abs() <= it && (q2 - q1).abs() <= it && (q1 - q0).abs() <= it
    }
    fn hev(&self, th: i32) -> bool {
        (self.g(-2) - self.g(-1)).abs() > th || (self.g(1) - self.g(0)).abs() > th
    }
    fn do2(&mut self) {
        let (p1, p0, q0, q1) = (self.g(-2), self.g(-1), self.g(0), self.g(1));
        let a = 3 * (q0 - p0) + sclip1(p1 - q1);
        let a1 = sclip2((a + 4) >> 3);
        let a2 = sclip2((a + 3) >> 3);
        self.s(-1, clip1(p0 + a2));
        self.s(0, clip1(q0 - a1));
    }
    fn do4(&mut self) {
        let (p1, p0, q0, q1) = (self.g(-2), self.g(-1), self.g(0), self.g(1));
        let a = 3 * (q0 - p0);
        let a1 = sclip2((a + 4) >> 3);
        let a2 = sclip2((a + 3) >> 3);
        let a3 = (a1 + 1) >> 1;
        self.s(-2, clip1(p1 + a3));
        self.s(-1, clip1(p0 + a2));
        self.s(0, clip1(q0 - a1));
        self.s(1, clip1(q1 - a3));
    }
    fn do6(&mut self) {
        let (p2, p1, p0, q0, q1, q2) = (self.g(-3), self.g(-2), self.g(-1), self.g(0), self.g(1), self.g(2));
        let a = sclip1(3 * (q0 - p0) + sclip1(p1 - q1));
        let a1 = (27 * a + 63) >> 7;
        let a2 = (18 * a + 63) >> 7;
        let a3 = (9 * a + 63) >> 7;
        self.s(-3, clip1(p2 + a3));
        self.s(-2, clip1(p1 + a2));
        self.s(-1, clip1(p0 + a1));
        self.s(0, clip1(q0 - a1));
        self.s(1, clip1(q1 - a2));
        self.s(2, clip1(q2 - a3));
    }
}

/// Filtra una arista de `len` pixeles. `pos` es el primer pixel q0; `along` el paso a lo largo de la
/// arista y `across` el paso perpendicular.
#[allow(clippy::too_many_arguments)]
fn filter_edge(p: &mut [u8], pos: usize, along: usize, across: usize, len: usize, kind: u8, thresh: i32, ilimit: i32, hev: i32) {
    let t2 = 2 * thresh + 1;
    for i in 0..len {
        let mut e = Edge { p: &mut *p, pos: pos + i * along, step: across };
        match kind {
            0 => {
                if e.needs(t2) {
                    e.do2();
                }
            }
            1 => {
                if e.needs2(t2, ilimit) {
                    if e.hev(hev) { e.do2() } else { e.do4() }
                }
            }
            _ => {
                if e.needs2(t2, ilimit) {
                    if e.hev(hev) { e.do2() } else { e.do6() }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn loop_filter(hd: &Header, infos: &[MbInfo], mbw: usize, rows: usize, yp: &mut [u8], up: &mut [u8], vp: &mut [u8], ys: usize, cs: usize) {
    for my in 0..rows {
        for mx in 0..mbw {
            let Some(m) = infos.get(my * mbw + mx) else { return };
            let mut level = if hd.seg_enabled {
                let l = hd.seg[m.seg as usize & 3].lf;
                if hd.seg_abs { l } else { l + hd.lf_level }
            } else {
                hd.lf_level
            };
            if hd.lf_delta {
                level += hd.ref_delta0;
                if m.mode == B_PRED {
                    level += hd.mode_delta0;
                }
            }
            let level = level.clamp(0, 63);
            if level == 0 {
                continue;
            }
            let mut il = level;
            if hd.sharp > 0 {
                il >>= if hd.sharp > 4 { 2 } else { 1 };
                il = il.min(9 - hd.sharp);
            }
            il = il.max(1);
            let limit = 2 * level + il;
            let hev = if level >= 40 {
                2
            } else if level >= 15 {
                1
            } else {
                0
            };
            let inner = m.inner || !m.skip_all;
            let (yo, co) = (my * 16 * ys + mx * 16, my * 8 * cs + mx * 8);
            if hd.simple {
                if mx > 0 {
                    filter_edge(yp, yo, ys, 1, 16, 0, limit + 4, il, hev);
                }
                if inner {
                    for k in [4, 8, 12] {
                        filter_edge(yp, yo + k, ys, 1, 16, 0, limit, il, hev);
                    }
                }
                if my > 0 {
                    filter_edge(yp, yo, 1, ys, 16, 0, limit + 4, il, hev);
                }
                if inner {
                    for k in [4, 8, 12] {
                        filter_edge(yp, yo + k * ys, 1, ys, 16, 0, limit, il, hev);
                    }
                }
                continue;
            }
            if mx > 0 {
                filter_edge(yp, yo, ys, 1, 16, 2, limit + 4, il, hev);
                filter_edge(up, co, cs, 1, 8, 2, limit + 4, il, hev);
                filter_edge(vp, co, cs, 1, 8, 2, limit + 4, il, hev);
            }
            if inner {
                for k in [4, 8, 12] {
                    filter_edge(yp, yo + k, ys, 1, 16, 1, limit, il, hev);
                }
                filter_edge(up, co + 4, cs, 1, 8, 1, limit, il, hev);
                filter_edge(vp, co + 4, cs, 1, 8, 1, limit, il, hev);
            }
            if my > 0 {
                filter_edge(yp, yo, 1, ys, 16, 2, limit + 4, il, hev);
                filter_edge(up, co, 1, cs, 8, 2, limit + 4, il, hev);
                filter_edge(vp, co, 1, cs, 8, 2, limit + 4, il, hev);
            }
            if inner {
                for k in [4, 8, 12] {
                    filter_edge(yp, yo + k * ys, 1, ys, 16, 1, limit, il, hev);
                }
                filter_edge(up, co + 4 * cs, 1, cs, 8, 1, limit, il, hev);
                filter_edge(vp, co + 4 * cs, 1, cs, 8, 1, limit, il, hev);
            }
        }
    }
}

// ---------------------------------------------------------------- YUV -> RGBA (como libwebp)

#[inline]
fn mult_hi(v: i32, c: i32) -> i32 {
    (v * c) >> 8
}
#[inline]
fn clip8(v: i32) -> u8 {
    if v & !16383 == 0 {
        (v >> 6) as u8
    } else if v < 0 {
        0
    } else {
        255
    }
}
#[inline]
fn yuv(y: i32, u: i32, v: i32, o: &mut [u8]) {
    let yy = mult_hi(y, 19077);
    o[0] = clip8(yy + mult_hi(v, 26149) - 14234);
    o[1] = clip8(yy - mult_hi(u, 6419) - mult_hi(v, 13320) + 8708);
    o[2] = clip8(yy + mult_hi(u, 33050) - 17685);
    o[3] = 255;
}

#[allow(clippy::too_many_arguments)]
fn upsample_pair(top_y: &[u8], bot_y: Option<&[u8]>, tu: &[u8], tv: &[u8], cu: &[u8], cv: &[u8], top: &mut [u8], bot: Option<&mut [u8]>, len: usize) {
    let load = |u: u8, v: u8| -> u32 { u as u32 | (v as u32) << 16 };
    let last = (len - 1) >> 1;
    let mut tl = load(tu[0], tv[0]);
    let mut l = load(cu[0], cv[0]);
    let mut bot = bot;
    let uv0 = (3 * tl + l + 0x0002_0002) >> 2;
    yuv(top_y[0] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut top[0..4]);
    if let (Some(by), Some(b)) = (bot_y, bot.as_mut()) {
        let uv0 = (3 * l + tl + 0x0002_0002) >> 2;
        yuv(by[0] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut b[0..4]);
    }
    for x in 1..=last {
        let t = load(tu[x], tv[x]);
        let uv = load(cu[x], cv[x]);
        let avg = tl + t + l + uv + 0x0008_0008;
        let d12 = (avg + 2 * (t + l)) >> 3;
        let d03 = (avg + 2 * (tl + uv)) >> 3;
        let uv0 = (d12 + tl) >> 1;
        let uv1 = (d03 + t) >> 1;
        yuv(top_y[2 * x - 1] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut top[(2 * x - 1) * 4..(2 * x - 1) * 4 + 4]);
        yuv(top_y[2 * x] as i32, (uv1 & 0xff) as i32, (uv1 >> 16) as i32, &mut top[2 * x * 4..2 * x * 4 + 4]);
        if let (Some(by), Some(b)) = (bot_y, bot.as_mut()) {
            let uv0 = (d03 + l) >> 1;
            let uv1 = (d12 + uv) >> 1;
            yuv(by[2 * x - 1] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut b[(2 * x - 1) * 4..(2 * x - 1) * 4 + 4]);
            yuv(by[2 * x] as i32, (uv1 & 0xff) as i32, (uv1 >> 16) as i32, &mut b[2 * x * 4..2 * x * 4 + 4]);
        }
        tl = t;
        l = uv;
    }
    if len & 1 == 0 {
        let uv0 = (3 * tl + l + 0x0002_0002) >> 2;
        yuv(top_y[len - 1] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut top[(len - 1) * 4..len * 4]);
        if let (Some(by), Some(b)) = (bot_y, bot.as_mut()) {
            let uv0 = (3 * l + tl + 0x0002_0002) >> 2;
            yuv(by[len - 1] as i32, (uv0 & 0xff) as i32, (uv0 >> 16) as i32, &mut b[(len - 1) * 4..len * 4]);
        }
    }
}

fn to_rgba(yp: &[u8], up: &[u8], vp: &[u8], ys: usize, cs: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let yrow = |r: usize| &yp[r * ys..r * ys + w];
    let cw = w.div_ceil(2);
    let urow = |r: usize| &up[r * cs..r * cs + cw];
    let vrow = |r: usize| &vp[r * cs..r * cs + cw];
    // Fila 0 sola.
    {
        let (first, _) = out.split_at_mut(w * 4);
        upsample_pair(yrow(0), None, urow(0), vrow(0), urow(0), vrow(0), first, None, w);
    }
    let mut r = 1;
    while r + 1 < h {
        let k = r / 2;
        let (a, b) = out[r * w * 4..(r + 2) * w * 4].split_at_mut(w * 4);
        upsample_pair(yrow(r), Some(yrow(r + 1)), urow(k), vrow(k), urow(k + 1), vrow(k + 1), a, Some(b), w);
        r += 2;
    }
    if h % 2 == 0 && h > 1 {
        let k = h / 2 - 1;
        let o = &mut out[(h - 1) * w * 4..h * w * 4];
        upsample_pair(yrow(h - 1), None, urow(k), vrow(k), urow(k), vrow(k), o, None, w);
    }
    out
}
