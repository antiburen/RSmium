//! Prediccion intra (seccion 7.11.2), de paleta (7.11.4) y de croma desde luma (7.11.5).

use crate::consts::*;
use crate::decode::{Decoder, MAP_STRIDE};
use crate::tables::*;

/// Desplazamiento de las posiciones -2 y -1 en los bordes.
const OFF: isize = 16;
const EDGE: usize = 320;

struct Edges {
    above: [i32; EDGE],
    left: [i32; EDGE],
}

impl Edges {
    #[inline]
    fn a(&self, i: isize) -> i32 {
        self.above[(i + OFF).clamp(0, EDGE as isize - 1) as usize]
    }
    #[inline]
    fn l(&self, i: isize) -> i32 {
        self.left[(i + OFF).clamp(0, EDGE as isize - 1) as usize]
    }
    #[inline]
    fn set_a(&mut self, i: isize, v: i32) {
        self.above[(i + OFF).clamp(0, EDGE as isize - 1) as usize] = v;
    }
    #[inline]
    fn set_l(&mut self, i: isize, v: i32) {
        self.left[(i + OFF).clamp(0, EDGE as isize - 1) as usize] = v;
    }
}

fn round2(x: i32, n: u32) -> i32 {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

fn round2_signed(x: i32, n: u32) -> i32 {
    if x >= 0 { round2(x, n) } else { -round2(-x, n) }
}

fn sm_weights(log2: usize) -> &'static [u8] {
    match log2 {
        2 => &SM_WEIGHTS_TX_4X4,
        3 => &SM_WEIGHTS_TX_8X8,
        4 => &SM_WEIGHTS_TX_16X16,
        5 => &SM_WEIGHTS_TX_32X32,
        _ => &SM_WEIGHTS_TX_64X64,
    }
}

fn is_smooth_mode(mode: usize) -> bool {
    mode == SMOOTH_PRED || mode == SMOOTH_V_PRED || mode == SMOOTH_H_PRED
}

fn edge_strength(w: usize, h: usize, filter_type: bool, delta: i32) -> usize {
    let d = delta.abs();
    let blk = w + h;
    let mut s = 0;
    if !filter_type {
        if blk <= 8 {
            if d >= 56 {
                s = 1;
            }
        } else if blk <= 16 {
            if d >= 40 {
                s = 1;
            }
        } else if blk <= 24 {
            if d >= 8 {
                s = 1;
            }
            if d >= 16 {
                s = 2;
            }
            if d >= 32 {
                s = 3;
            }
        } else if blk <= 32 {
            s = 1;
            if d >= 4 {
                s = 2;
            }
            if d >= 32 {
                s = 3;
            }
        } else {
            s = 3;
        }
    } else if blk <= 8 {
        if d >= 40 {
            s = 1;
        }
        if d >= 64 {
            s = 2;
        }
    } else if blk <= 16 {
        if d >= 20 {
            s = 1;
        }
        if d >= 48 {
            s = 2;
        }
    } else if blk <= 24 {
        if d >= 4 {
            s = 3;
        }
    } else {
        s = 3;
    }
    s
}

fn use_upsample(w: usize, h: usize, filter_type: bool, delta: i32) -> bool {
    let d = delta.abs();
    let blk = w + h;
    if d <= 0 || d >= 40 {
        false
    } else if !filter_type {
        blk <= 16
    } else {
        blk <= 8
    }
}

impl Decoder<'_> {
    fn clip1(&self, v: i32) -> i32 {
        v.clamp(0, (1 << self.bit_depth) - 1)
    }

    /// `predict_intra()`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn predict_intra(
        &mut self,
        plane: usize,
        x: usize,
        y: usize,
        have_left: bool,
        have_above: bool,
        have_above_right: bool,
        have_below_left: bool,
        mode: usize,
        log2w: usize,
        log2h: usize,
    ) {
        let w = 1usize << log2w;
        let h = 1usize << log2h;
        let (sx, sy) = self.sub(plane);
        let max_x = ((self.mi_cols * MI_SIZE) >> sx) as isize - 1;
        let max_y = ((self.mi_rows * MI_SIZE) >> sy) as isize - 1;
        let bd = self.bit_depth;
        let mut e = Edges { above: [0; EDGE], left: [0; EDGE] };
        let p = &self.cur[plane];
        let (xi, yi) = (x as isize, y as isize);
        for i in 0..(w + h) as isize {
            let v = if !have_above && have_left {
                p.get(x - 1, y)
            } else if !have_above {
                (1 << (bd - 1)) - 1
            } else {
                let limit = max_x.min(xi + if have_above_right { 2 * w as isize } else { w as isize } - 1);
                p.get(limit.min(xi + i) as usize, y - 1)
            };
            e.set_a(i, v);
            let v = if !have_left && have_above {
                p.get(x, y - 1)
            } else if !have_left {
                (1 << (bd - 1)) + 1
            } else {
                let limit = max_y.min(yi + if have_below_left { 2 * h as isize } else { h as isize } - 1);
                p.get(x - 1, limit.min(yi + i) as usize)
            };
            e.set_l(i, v);
        }
        let corner = if have_above && have_left {
            p.get(x - 1, y - 1)
        } else if have_above {
            p.get(x, y - 1)
        } else if have_left {
            p.get(x - 1, y)
        } else {
            1 << (bd - 1)
        };
        e.set_a(-1, corner);
        e.set_l(-1, corner);

        let mut buf = std::mem::take(&mut self.intra);
        let pred = &mut buf[..];
        if plane == 0 && self.b.use_filter_intra {
            self.recursive_pred(&e, w, h, pred);
        } else if (V_PRED..=D67_PRED).contains(&mode) {
            self.directional_pred(&mut e, plane, x, y, have_left, have_above, mode, w, h, max_x, max_y, pred);
        } else if is_smooth_mode(mode) {
            let wx = sm_weights(log2w);
            let wy = sm_weights(log2h);
            for i in 0..h {
                for j in 0..w {
                    let v = match mode {
                        SMOOTH_PRED => {
                            let s = i32::from(wy[i]) * e.a(j as isize)
                                + (256 - i32::from(wy[i])) * e.l(h as isize - 1)
                                + i32::from(wx[j]) * e.l(i as isize)
                                + (256 - i32::from(wx[j])) * e.a(w as isize - 1);
                            round2(s, 9)
                        }
                        SMOOTH_V_PRED => {
                            let s = i32::from(wy[i]) * e.a(j as isize) + (256 - i32::from(wy[i])) * e.l(h as isize - 1);
                            round2(s, 8)
                        }
                        _ => {
                            let s = i32::from(wx[j]) * e.l(i as isize) + (256 - i32::from(wx[j])) * e.a(w as isize - 1);
                            round2(s, 8)
                        }
                    };
                    pred[i * 64 + j] = v;
                }
            }
        } else if mode == DC_PRED {
            let v = if have_left && have_above {
                let mut sum = 0i32;
                for k in 0..h {
                    sum += e.l(k as isize);
                }
                for k in 0..w {
                    sum += e.a(k as isize);
                }
                sum += ((w + h) >> 1) as i32;
                sum / (w + h) as i32
            } else if have_left {
                let mut sum = 0i32;
                for k in 0..h {
                    sum += e.l(k as isize);
                }
                self.clip1((sum + (h >> 1) as i32) >> log2h)
            } else if have_above {
                let mut sum = 0i32;
                for k in 0..w {
                    sum += e.a(k as isize);
                }
                self.clip1((sum + (w >> 1) as i32) >> log2w)
            } else {
                1 << (bd - 1)
            };
            for i in 0..h {
                pred[i * 64..i * 64 + w].fill(v);
            }
        } else {
            // PAETH_PRED
            let tl = e.a(-1);
            for i in 0..h {
                for j in 0..w {
                    let (a, l) = (e.a(j as isize), e.l(i as isize));
                    let base = a + l - tl;
                    let p_left = (base - l).abs();
                    let p_top = (base - a).abs();
                    let p_tl = (base - tl).abs();
                    pred[i * 64 + j] = if p_left <= p_top && p_left <= p_tl {
                        l
                    } else if p_top <= p_tl {
                        a
                    } else {
                        tl
                    };
                }
            }
        }
        let p = &mut self.cur[plane];
        for (i, row) in pred.chunks(64).take(h).enumerate() {
            let at = (y + i) * p.stride + x;
            for (d, &v) in p.data[at..at + w].iter_mut().zip(row) {
                *d = v as u16;
            }
        }
        self.intra = buf;
    }

    fn recursive_pred(&self, e: &Edges, w: usize, h: usize, pred: &mut [i32]) {
        let w4 = w >> 2;
        let h2 = h >> 1;
        let mode = self.b.filter_intra_mode;
        for i2 in 0..h2 {
            for j4 in 0..w4 {
                let mut p = [0i32; 7];
                for (i, item) in p.iter_mut().enumerate() {
                    *item = if i < 5 {
                        if i2 == 0 {
                            e.a(((j4 << 2) + i) as isize - 1)
                        } else if j4 == 0 && i == 0 {
                            e.l(((i2 << 1) as isize) - 1)
                        } else {
                            pred[((i2 << 1) - 1) * 64 + (j4 << 2) + i - 1]
                        }
                    } else if j4 == 0 {
                        e.l(((i2 << 1) + i - 5) as isize)
                    } else {
                        pred[((i2 << 1) + i - 5) * 64 + (j4 << 2) - 1]
                    };
                }
                for i1 in 0..2 {
                    for j1 in 0..4 {
                        let mut pr = 0;
                        for (i, &pv) in p.iter().enumerate() {
                            pr += INTRA_FILTER_TAPS[mode][(i1 << 2) + j1][i] * pv;
                        }
                        pred[((i2 << 1) + i1) * 64 + (j4 << 2) + j1] = self.clip1(round2_signed(pr, INTRA_FILTER_SCALE_BITS as u32));
                    }
                }
            }
        }
    }

    fn filter_type(&self, plane: usize) -> bool {
        let b = &self.b;
        let mut above = false;
        let mut left = false;
        let avail_u = if plane == 0 { b.avail_u } else { b.avail_u_chroma };
        let avail_l = if plane == 0 { b.avail_l } else { b.avail_l_chroma };
        let smooth = |r: usize, c: usize| {
            let i = self.mi(r, c);
            let mode = if plane == 0 { usize::from(self.y_modes[i]) } else { usize::from(self.uv_modes[i]) };
            is_smooth_mode(mode)
        };
        if avail_u {
            let mut r = b.mi_row - 1;
            let mut c = b.mi_col;
            if plane > 0 {
                if self.ssx == 1 && b.mi_col & 1 == 0 {
                    c += 1;
                }
                if self.ssy == 1 && b.mi_row & 1 == 1 {
                    r -= 1;
                }
            }
            above = smooth(r, c.min(self.mi_cols - 1));
        }
        if avail_l {
            let mut r = b.mi_row;
            let mut c = b.mi_col - 1;
            if plane > 0 {
                if self.ssx == 1 && b.mi_col & 1 == 1 {
                    c -= 1;
                }
                if self.ssy == 1 && b.mi_row & 1 == 0 {
                    r += 1;
                }
            }
            left = smooth(r.min(self.mi_rows - 1), c);
        }
        above || left
    }

    #[allow(clippy::too_many_arguments)]
    fn directional_pred(
        &self,
        e: &mut Edges,
        plane: usize,
        x: usize,
        y: usize,
        have_left: bool,
        have_above: bool,
        mode: usize,
        w: usize,
        h: usize,
        max_x: isize,
        max_y: isize,
        pred: &mut [i32],
    ) {
        let angle_delta = if plane == 0 { self.b.angle_delta_y } else { self.b.angle_delta_uv };
        let p_angle = MODE_TO_ANGLE[mode] + angle_delta * ANGLE_STEP as i32;
        let mut up_above = 0u32;
        let mut up_left = 0u32;
        if self.seq.enable_intra_edge_filter && p_angle != 90 && p_angle != 180 {
            if p_angle > 90 && p_angle < 180 && (w + h) >= 24 {
                let s = e.l(0) * 5 + e.a(-1) * 6 + e.a(0) * 5;
                let v = round2(s, 4);
                e.set_l(-1, v);
                e.set_a(-1, v);
            }
            let filter_type = self.filter_type(plane);
            if have_above {
                let strength = edge_strength(w, h, filter_type, p_angle - 90);
                let num_px = (w as isize).min(max_x - x as isize + 1) + if p_angle < 90 { h as isize } else { 0 } + 1;
                edge_filter(e, num_px, strength, false);
            }
            if have_left {
                let strength = edge_strength(w, h, filter_type, p_angle - 180);
                let num_px = (h as isize).min(max_y - y as isize + 1) + if p_angle > 180 { w as isize } else { 0 } + 1;
                edge_filter(e, num_px, strength, true);
            }
            if use_upsample(w, h, filter_type, p_angle - 90) {
                up_above = 1;
                let num_px = (w + if p_angle < 90 { h } else { 0 }) as isize;
                self.upsample(e, num_px, false);
            }
            if use_upsample(w, h, filter_type, p_angle - 180) {
                up_left = 1;
                let num_px = (h + if p_angle > 180 { w } else { 0 }) as isize;
                self.upsample(e, num_px, true);
            }
        }
        let deriv = |a: i32| DR_INTRA_DERIVATIVE[a.clamp(0, 89) as usize];
        if p_angle < 90 {
            let dx = deriv(p_angle);
            let max_base_x = ((w + h - 1) << up_above) as isize;
            for i in 0..h {
                for j in 0..w {
                    let idx = (i as i32 + 1) * dx;
                    let base = ((idx >> (6 - up_above)) + ((j as i32) << up_above)) as isize;
                    let shift = ((idx << up_above) >> 1) & 0x1f;
                    pred[i * 64 + j] = if base < max_base_x { round2(e.a(base) * (32 - shift) + e.a(base + 1) * shift, 5) } else { e.a(max_base_x) };
                }
            }
        } else if p_angle > 90 && p_angle < 180 {
            let dx = deriv(180 - p_angle);
            let dy = deriv(p_angle - 90);
            for i in 0..h {
                for j in 0..w {
                    let idx = ((j as i32) << 6) - (i as i32 + 1) * dx;
                    let base = idx >> (6 - up_above);
                    pred[i * 64 + j] = if base >= -(1 << up_above) {
                        let shift = ((idx << up_above) >> 1) & 0x1f;
                        round2(e.a(base as isize) * (32 - shift) + e.a(base as isize + 1) * shift, 5)
                    } else {
                        let idx = ((i as i32) << 6) - (j as i32 + 1) * dy;
                        let base = idx >> (6 - up_left);
                        let shift = ((idx << up_left) >> 1) & 0x1f;
                        round2(e.l(base as isize) * (32 - shift) + e.l(base as isize + 1) * shift, 5)
                    };
                }
            }
        } else if p_angle > 180 {
            let dy = deriv(270 - p_angle);
            for i in 0..h {
                for j in 0..w {
                    let idx = (j as i32 + 1) * dy;
                    let base = (idx >> (6 - up_left)) + ((i as i32) << up_left);
                    let shift = ((idx << up_left) >> 1) & 0x1f;
                    pred[i * 64 + j] = round2(e.l(base as isize) * (32 - shift) + e.l(base as isize + 1) * shift, 5);
                }
            }
        } else if p_angle == 90 {
            for i in 0..h {
                for j in 0..w {
                    pred[i * 64 + j] = e.a(j as isize);
                }
            }
        } else {
            for i in 0..h {
                for j in 0..w {
                    pred[i * 64 + j] = e.l(i as isize);
                }
            }
        }
    }

    fn upsample(&self, e: &mut Edges, num_px: isize, left: bool) {
        let get = |e: &Edges, i: isize| if left { e.l(i) } else { e.a(i) };
        let mut dup = [0i32; 64];
        let n = num_px.clamp(0, 60);
        dup[0] = get(e, -1);
        for i in -1..n {
            dup[(i + 2) as usize] = get(e, i);
        }
        dup[(n + 2) as usize] = get(e, n - 1);
        let set = |e: &mut Edges, i: isize, v: i32| if left { e.set_l(i, v) } else { e.set_a(i, v) };
        set(e, -2, dup[0]);
        for i in 0..n as usize {
            let s = -dup[i] + 9 * dup[i + 1] + 9 * dup[i + 2] - dup[i + 3];
            let s = self.clip1(round2(s, 4));
            set(e, 2 * i as isize - 1, s);
            set(e, 2 * i as isize, dup[i + 2]);
        }
    }

    /// Prediccion de paleta de una teselas de transformada.
    pub(crate) fn predict_palette(&mut self, plane: usize, sx: usize, sy: usize, x: usize, y: usize, tx: usize) {
        let w = usize::from(TX_WIDTH[tx]);
        let h = usize::from(TX_HEIGHT[tx]);
        let palette = match plane {
            0 => self.b.palette_y,
            1 => self.b.palette_u,
            _ => self.b.palette_v,
        };
        let map = if plane == 0 { &self.color_map_y } else { &self.color_map_uv };
        let p = &mut self.cur[plane];
        for i in 0..h {
            for j in 0..w {
                let (mr, mc) = ((y * 4 + i).min(MAP_STRIDE - 1), (x * 4 + j).min(MAP_STRIDE - 1));
                let idx = usize::from(map[mr * MAP_STRIDE + mc]) & 7;
                p.set(sx + j, sy + i, i32::from(palette[idx]));
            }
        }
    }

    /// `predict_chroma_from_luma()`.
    pub(crate) fn predict_cfl(&mut self, plane: usize, sx: usize, sy: usize, tx: usize) {
        let w = usize::from(TX_WIDTH[tx]);
        let h = usize::from(TX_HEIGHT[tx]);
        let (ssx, ssy) = (self.ssx, self.ssy);
        let alpha = if plane == 1 { self.b.cfl_alpha_u } else { self.b.cfl_alpha_v };
        let mut l = [0i32; 32 * 32];
        let mut avg = 0i32;
        let luma = &self.cur[0];
        let max_w = self.b.max_luma_w.max(1 << ssx);
        let max_h = self.b.max_luma_h.max(1 << ssy);
        for i in 0..h {
            let ly = ((sy + i) << ssy).min(max_h - (1 << ssy));
            for j in 0..w {
                let lx = ((sx + j) << ssx).min(max_w - (1 << ssx));
                let mut t = 0;
                for dy in 0..=ssy {
                    for dx in 0..=ssx {
                        t += luma.get(lx + dx, ly + dy);
                    }
                }
                let v = t << (3 - ssx - ssy);
                l[i * 32 + j] = v;
                avg += v;
            }
        }
        let avg = round2(avg, u32::from(TX_WIDTH_LOG2[tx]) + u32::from(TX_HEIGHT_LOG2[tx]));
        let max = (1 << self.bit_depth) - 1;
        let p = &mut self.cur[plane];
        for i in 0..h {
            for j in 0..w {
                let dc = p.get(sx + j, sy + i);
                let scaled = round2_signed(alpha * (l[i * 32 + j] - avg), 6);
                p.set(sx + j, sy + i, (dc + scaled).clamp(0, max));
            }
        }
    }
}

fn edge_filter(e: &mut Edges, sz: isize, strength: usize, left: bool) {
    if strength == 0 {
        return;
    }
    let sz = sz.clamp(0, 140);
    let mut edge = [0i32; 160];
    for i in 0..sz {
        edge[i as usize] = if left { e.l(i - 1) } else { e.a(i - 1) };
    }
    for i in 1..sz {
        let mut s = 0;
        for j in 0..INTRA_EDGE_TAPS as isize {
            let k = (i - 2 + j).clamp(0, sz - 1);
            s += INTRA_EDGE_KERNEL[strength - 1][j as usize] * edge[k as usize];
        }
        let v = (s + 8) >> 4;
        if left {
            e.set_l(i - 1, v);
        } else {
            e.set_a(i - 1, v);
        }
    }
}
