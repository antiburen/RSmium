//! Filtros de la trama ya reconstruida: desbloqueo (seccion 7.14), CDEF (7.15) y restauracion
//! (7.17). Sin superresolucion, la trama ampliada es la misma.

use crate::consts::*;
use crate::decode::{Decoder, Plane, block_height, block_width};
use crate::tables::*;

fn round2(x: i32, n: u32) -> i32 {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

fn round2_64(x: i64, n: u32) -> i64 {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

fn floor_log2(x: i32) -> i32 {
    31 - (x as u32).leading_zeros() as i32
}

impl Decoder<'_> {
    /// Desbloqueo de toda la trama.
    pub(crate) fn loop_filter(&mut self) {
        let h = self.h;
        if h.loop_filter_level[0] == 0 && h.loop_filter_level[1] == 0 {
            return;
        }
        for plane in 0..self.num_planes {
            if plane == 0 || h.loop_filter_level[1 + plane] != 0 {
                for pass in 0..2 {
                    let (sx, sy) = self.sub(plane);
                    let row_step = 1 << sy;
                    let col_step = 1 << sx;
                    let mut row = 0;
                    while row < self.mi_rows {
                        let mut col = 0;
                        while col < self.mi_cols {
                            self.edge(plane, pass, row, col);
                            col += col_step;
                        }
                        row += row_step;
                    }
                }
            }
        }
    }

    fn edge(&mut self, plane: usize, pass: usize, row: usize, col: usize) {
        let (sx, sy) = self.sub(plane);
        let (dx, dy) = if pass == 0 { (1usize, 0usize) } else { (0, 1) };
        let x = col * MI_SIZE;
        let y = row * MI_SIZE;
        let row = row | sy;
        let col = col | sx;
        let on_screen = !(x >= self.h.frame_width as usize || y >= self.h.frame_height as usize || (pass == 0 && x == 0) || (pass == 1 && y == 0));
        if !on_screen || row >= self.mi_rows || col >= self.mi_cols {
            return;
        }
        let xp = x >> sx;
        let yp = y >> sy;
        let prev_row = row - (dy << sy);
        let prev_col = col - (dx << sx);
        let mi_size = usize::from(self.mi_sizes[self.mi(row, col)]);
        let tx = usize::from(self.lf_tx_sizes[plane][self.mi(row >> sy, col >> sx)]);
        let plane_size = usize::from(SUBSAMPLED_SIZE[mi_size][sx][sy]);
        if plane_size == BLOCK_INVALID {
            return;
        }
        let prev_tx = usize::from(self.lf_tx_sizes[plane][self.mi(prev_row >> sy, prev_col >> sx)]);
        let is_tx_edge = if pass == 0 { xp.is_multiple_of(usize::from(TX_WIDTH[tx])) } else { yp.is_multiple_of(usize::from(TX_HEIGHT[tx])) };
        // Todos los bloques son intra: basta con que sea borde de transformada.
        if !is_tx_edge {
            return;
        }
        let _ = (block_width(plane_size), block_height(plane_size));
        let base = if pass == 0 { TX_WIDTH[prev_tx].min(TX_WIDTH[tx]) } else { TX_HEIGHT[prev_tx].min(TX_HEIGHT[tx]) } as usize;
        let filter_size = if plane == 0 { base.min(16) } else { base.min(8) };
        let (mut lvl, mut limit, mut blimit, mut thresh) = self.strength(row, col, plane, pass);
        if lvl == 0 {
            (lvl, limit, blimit, thresh) = self.strength(prev_row, prev_col, plane, pass);
        }
        if lvl == 0 {
            return;
        }
        for i in 0..MI_SIZE {
            self.sample_filter(xp + dy * i, yp + dx * i, plane, limit, blimit, thresh, dx, dy, filter_size);
        }
    }

    fn strength(&self, row: usize, col: usize, plane: usize, pass: usize) -> (i32, i32, i32, i32) {
        let h = self.h;
        let k = self.mi(row, col);
        let segment = usize::from(self.segment_ids[k]);
        let i = if plane == 0 { pass } else { plane + 1 };
        let delta_lf = match self.delta_lfs.get(k) {
            Some(d) if h.delta_lf_multi => i32::from(d[i]),
            Some(d) => i32::from(d[0]),
            None => 0,
        };
        let m = MAX_LOOP_FILTER as i32;
        let base = (delta_lf + h.loop_filter_level[i]).clamp(0, m);
        let mut lvl = base;
        let feature = SEG_LVL_ALT_LF_Y_V + i;
        if h.seg_feature_active(segment, feature) {
            lvl = (lvl + h.feature_data[segment][feature]).clamp(0, m);
        }
        if h.loop_filter_delta_enabled {
            let n_shift = lvl >> 5;
            // Bloque intra: solo cuenta el delta de INTRA_FRAME.
            lvl = (lvl + (h.loop_filter_ref_deltas[0] << n_shift)).clamp(0, m);
        }
        let sharp = h.loop_filter_sharpness;
        let shift = if sharp > 4 {
            2
        } else if sharp > 0 {
            1
        } else {
            0
        };
        let limit = if sharp > 0 { (lvl >> shift).clamp(1, 9 - sharp) } else { (lvl >> shift).max(1) };
        (lvl, limit, 2 * (lvl + 2) + limit, lvl >> 4)
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_filter(&mut self, x: usize, y: usize, plane: usize, limit: i32, blimit: i32, thresh: i32, dx: usize, dy: usize, filter_size: usize) {
        let bd = self.bit_depth;
        let p = &mut self.cur[plane];
        let stride = p.stride as isize;
        let step = dy as isize * stride + dx as isize;
        let base = (y * p.stride + x) as isize;
        let n = p.data.len() as isize;
        let at = |p: &Plane, k: isize| -> i32 {
            let i = base + k * step;
            if i < 0 || i >= n { 0 } else { i32::from(p.data[i as usize]) }
        };
        let q0 = at(p, 0);
        let q1 = at(p, 1);
        let q2 = at(p, 2);
        let q3 = at(p, 3);
        let p0 = at(p, -1);
        let p1 = at(p, -2);
        let p2 = at(p, -3);
        let p3 = at(p, -4);
        let sh = bd - 8;
        let thresh_bd = thresh << sh;
        let hev = (p1 - p0).abs() > thresh_bd || (q1 - q0).abs() > thresh_bd;
        let filter_len = if filter_size == 4 {
            4
        } else if plane != 0 {
            6
        } else if filter_size == 8 {
            8
        } else {
            16
        };
        let limit_bd = limit << sh;
        let blimit_bd = blimit << sh;
        let mut mask = (p1 - p0).abs() > limit_bd || (q1 - q0).abs() > limit_bd || (p0 - q0).abs() * 2 + (p1 - q1).abs() / 2 > blimit_bd;
        if filter_len >= 6 {
            mask |= (p2 - p1).abs() > limit_bd || (q2 - q1).abs() > limit_bd;
        }
        if filter_len >= 8 {
            mask |= (p3 - p2).abs() > limit_bd || (q3 - q2).abs() > limit_bd;
        }
        if mask {
            return;
        }
        let one = 1 << sh;
        let mut flat = false;
        if filter_size >= 8 {
            let mut m = (p1 - p0).abs() > one || (q1 - q0).abs() > one || (p2 - p0).abs() > one || (q2 - q0).abs() > one;
            if filter_len >= 8 {
                m |= (p3 - p0).abs() > one || (q3 - q0).abs() > one;
            }
            flat = !m;
        }
        let mut flat2 = false;
        if filter_size >= 16 {
            let (q4, q5, q6) = (at(p, 4), at(p, 5), at(p, 6));
            let (p4, p5, p6) = (at(p, -5), at(p, -6), at(p, -7));
            let m = (p6 - p0).abs() > one
                || (q6 - q0).abs() > one
                || (p5 - p0).abs() > one
                || (q5 - q0).abs() > one
                || (p4 - p0).abs() > one
                || (q4 - q0).abs() > one;
            flat2 = !m;
        }
        let set = |p: &mut Plane, k: isize, v: i32| {
            let i = base + k * step;
            if i >= 0 && i < n {
                p.data[i as usize] = v as u16;
            }
        };
        if filter_size == 4 || !flat {
            // Filtro estrecho.
            let half = 1i32 << (bd - 1);
            let c = |v: i32| v.clamp(-half, half - 1);
            let off = 0x80 << sh;
            let ps1 = p1 - off;
            let ps0 = p0 - off;
            let qs0 = q0 - off;
            let qs1 = q1 - off;
            let mut filter = if hev { c(ps1 - qs1) } else { 0 };
            filter = c(filter + 3 * (qs0 - ps0));
            let f1 = c(filter + 4) >> 3;
            let f2 = c(filter + 3) >> 3;
            set(p, 0, c(qs0 - f1) + off);
            set(p, -1, c(ps0 + f2) + off);
            if !hev {
                let f = round2(f1, 1);
                set(p, 1, c(qs1 - f) + off);
                set(p, -2, c(ps1 + f) + off);
            }
        } else {
            let log2 = if filter_size == 8 || !flat2 { 3 } else { 4 };
            let n_taps: isize = if log2 == 4 {
                6
            } else if plane == 0 {
                3
            } else {
                2
            };
            let n2: isize = if log2 == 3 && plane == 0 { 0 } else { 1 };
            let mut f = [0i32; 12];
            for i in -n_taps..n_taps {
                let mut t = 0;
                for j in -n_taps..=n_taps {
                    let pp = (i + j).clamp(-(n_taps + 1), n_taps);
                    let tap = if j.abs() <= n2 { 2 } else { 1 };
                    t += at(p, pp) * tap;
                }
                f[(i + n_taps) as usize] = round2(t, log2);
            }
            for i in -n_taps..n_taps {
                set(p, i, f[(i + n_taps) as usize]);
            }
        }
    }

    /// CDEF (7.15) sobre `cur`, por filas de 64x64: cada fila lee de una copia de sus filas sin
    /// filtrar (y dos de margen arriba y abajo), asi que no hace falta otra trama entera.
    pub(crate) fn cdef(&mut self) {
        if !self.seq.enable_cdef || self.h.coded_lossless || self.h.allow_intrabc {
            return;
        }
        let mut prev: Vec<Rows> = Vec::new();
        let mut fbr = 0;
        while fbr < self.mi_rows {
            let mut band = Vec::with_capacity(self.num_planes);
            for plane in 0..self.num_planes {
                let (_, sy) = self.sub(plane);
                let p = &self.cur[plane];
                let y0 = (fbr * MI_SIZE) >> sy;
                let y1 = (((fbr + 16) * MI_SIZE) >> sy).min(p.rows);
                let first = y0.saturating_sub(2);
                let last = (y1 + 2).min(p.rows);
                let mut rows = Rows { first, stride: p.stride, data: Vec::with_capacity((last - first) * p.stride) };
                for y in first..last {
                    // Las dos de arriba ya estan filtradas en `cur`: salen de la copia anterior.
                    let line = if y < y0 { prev[plane].line(y) } else { &p.data[y * p.stride..(y + 1) * p.stride] };
                    rows.data.extend_from_slice(line);
                }
                band.push(rows);
            }
            let mut r = fbr;
            while r < (fbr + 16).min(self.mi_rows) {
                let mut c = 0;
                while c < self.mi_cols {
                    let idx = self.cdef_idx[(r >> 4) * self.cdef_stride + (c >> 4)];
                    if idx >= 0 {
                        self.cdef_block(&band, r, c, idx as usize);
                    }
                    c += 2;
                }
                r += 2;
            }
            prev = band;
            fbr += 16;
        }
    }

    fn cdef_block(&mut self, src: &[Rows], r: usize, c: usize, idx: usize) {
        let h = self.h;
        let coeff_shift = self.bit_depth as i32 - 8;
        let r1 = (r + 1).min(self.mi_rows - 1);
        let c1 = (c + 1).min(self.mi_cols - 1);
        let skip = self.skips[self.mi(r, c)] && self.skips[self.mi(r1, c)] && self.skips[self.mi(r, c1)] && self.skips[self.mi(r1, c1)];
        if skip {
            return;
        }
        let (y_dir, var) = self.cdef_direction(&src[0], r, c);
        let pri = h.cdef_y_pri_strength[idx] << coeff_shift;
        let sec = h.cdef_y_sec_strength[idx] << coeff_shift;
        let dir = if pri == 0 { 0 } else { y_dir };
        let var_str = if (var >> 6) != 0 { floor_log2(var >> 6).min(12) } else { 0 };
        let pri = if var != 0 { (pri * (4 + var_str) + 8) >> 4 } else { 0 };
        let damping = h.cdef_damping + coeff_shift;
        self.cdef_filter(src, 0, r, c, pri, sec, damping, dir);
        if self.num_planes == 1 {
            return;
        }
        let pri = h.cdef_uv_pri_strength[idx] << coeff_shift;
        let sec = h.cdef_uv_sec_strength[idx] << coeff_shift;
        let dir = if pri == 0 { 0 } else { usize::from(CDEF_UV_DIR[self.ssx][self.ssy][y_dir]) };
        let damping = h.cdef_damping + coeff_shift - 1;
        self.cdef_filter(src, 1, r, c, pri, sec, damping, dir);
        self.cdef_filter(src, 2, r, c, pri, sec, damping, dir);
    }

    fn cdef_direction(&self, p: &Rows, r: usize, c: usize) -> (usize, i32) {
        let mut cost = [0i64; 8];
        // Las muestras se llevan a 8 bits: cada suma parcial (como mucho 64 de ellas) cabe en i32.
        let mut part = [[0i32; 15]; 8];
        let x0 = c << MI_SIZE_LOG2;
        let y0 = r << MI_SIZE_LOG2;
        let shift = self.bit_depth - 8;
        for i in 0..8 {
            let line = &p.line(y0 + i)[x0..x0 + 8];
            let mut x = [0i32; 8];
            for (x, &v) in x.iter_mut().zip(line) {
                *x = (i32::from(v) >> shift) - 128;
            }
            for j in 0..8 {
                part[0][i + j] += x[j];
                part[1][i + j / 2] += x[j];
                part[3][3 + i - j / 2] += x[j];
                part[4][7 + i - j] += x[j];
                part[5][3 - i / 2 + j] += x[j];
                part[6][j] += x[j];
                part[7][i / 2 + j] += x[j];
            }
            part[2][i] = x.iter().sum();
        }
        let partial = part.map(|r| r.map(i64::from));
        for i in 0..8 {
            cost[2] += partial[2][i] * partial[2][i];
            cost[6] += partial[6][i] * partial[6][i];
        }
        cost[2] *= i64::from(DIV_TABLE[8]);
        cost[6] *= i64::from(DIV_TABLE[8]);
        for i in 0..7 {
            cost[0] += (partial[0][i] * partial[0][i] + partial[0][14 - i] * partial[0][14 - i]) * i64::from(DIV_TABLE[i + 1]);
            cost[4] += (partial[4][i] * partial[4][i] + partial[4][14 - i] * partial[4][14 - i]) * i64::from(DIV_TABLE[i + 1]);
        }
        cost[0] += partial[0][7] * partial[0][7] * i64::from(DIV_TABLE[8]);
        cost[4] += partial[4][7] * partial[4][7] * i64::from(DIV_TABLE[8]);
        for i in [1, 3, 5, 7] {
            for j in 0..5 {
                cost[i] += partial[i][3 + j] * partial[i][3 + j];
            }
            cost[i] *= i64::from(DIV_TABLE[8]);
            for j in 0..3 {
                cost[i] += (partial[i][j] * partial[i][j] + partial[i][10 - j] * partial[i][10 - j]) * i64::from(DIV_TABLE[2 * j + 2]);
            }
        }
        let mut best = 0;
        let mut dir = 0;
        for (i, &v) in cost.iter().enumerate() {
            if v > best {
                best = v;
                dir = i;
            }
        }
        (dir, ((best - cost[(dir + 4) & 7]) >> 10) as i32)
    }

    #[allow(clippy::too_many_arguments)]
    fn cdef_filter(&mut self, src: &[Rows], plane: usize, r: usize, c: usize, pri: i32, sec: i32, damping: i32, dir: usize) {
        // Sin intensidad, la suma es cero y la muestra no cambia.
        if pri == 0 && sec == 0 {
            return;
        }
        let coeff_shift = self.bit_depth as i32 - 8;
        let (sx, sy) = self.sub(plane);
        let x0 = (c * MI_SIZE) >> sx;
        let y0 = (r * MI_SIZE) >> sy;
        let w = 8 >> sx;
        let h = 8 >> sy;
        let src = &src[plane];
        // Las muestras del bloque y dos de margen; las que no existen (fuera de la trama) valen `LARGE`.
        let mut buf = [LARGE; S * S];
        // Primeras columna y fila fuera de la trama: `(x << sx) >> 2 >= mi_cols`.
        let x_end = ((self.mi_cols << MI_SIZE_LOG2) + (1 << sx) - 1) >> sx;
        let y_end = ((self.mi_rows << MI_SIZE_LOG2) + (1 << sy) - 1) >> sy;
        // Columnas de `buf` (j, con x = x0 + j - 2) que existen.
        let ja = 2usize.saturating_sub(x0);
        let jb = (w + 4).min((x_end + 2).saturating_sub(x0));
        for i in 0..h + 4 {
            let Some(y) = (y0 + i).checked_sub(2) else { continue };
            if y >= y_end || ja >= jb {
                continue;
            }
            let at = (y - src.first) * src.stride + x0 + ja - 2;
            let from = &src.data[at..at + jb - ja];
            for (d, &v) in buf[i * S + ja..i * S + jb].iter_mut().zip(from) {
                *d = i32::from(v);
            }
        }
        let p = &mut self.cur[plane];
        let stride = p.stride;
        cdef_block(&buf, w, h, dir, pri, sec, damping, coeff_shift, |i, row| {
            let at = (y0 + i) * stride + x0;
            for (d, &v) in p.data[at..at + row.len()].iter_mut().zip(row) {
                *d = v as u16;
            }
        });
    }

    /// Filas de la trama desbloqueada que la restauracion lee junto a los bordes de sus franjas
    /// (dos a cada lado): se guardan antes de CDEF. `None` sin restauracion.
    pub(crate) fn lr_saved_rows(&self) -> Option<Vec<Saved>> {
        if !self.h.uses_lr {
            return None;
        }
        let mut out = Vec::with_capacity(self.num_planes);
        for plane in 0..self.num_planes {
            let (_, sy) = self.sub(plane);
            let p = &self.cur[plane];
            let unit = 64 >> sy;
            let off = 8 >> sy;
            let plane_h = crate::decode::round2(self.h.frame_height as usize, sy);
            let mut data = Vec::new();
            let mut k = 1;
            while k * unit - off - 2 < plane_h {
                for y in k * unit - off - 2..k * unit - off + 2 {
                    if y < p.rows {
                        data.extend_from_slice(&p.data[y * p.stride..(y + 1) * p.stride]);
                    } else {
                        data.resize(data.len() + p.stride, 0);
                    }
                }
                k += 1;
            }
            out.push(Saved { unit, off, stride: p.stride, data });
        }
        Some(out)
    }

    /// Restauracion (7.17) sobre `cur`, franja a franja: cada una lee de una copia de sus filas
    /// (solo lee las suyas) y de las filas desbloqueadas guardadas en `saved`.
    pub(crate) fn loop_restoration(&mut self, saved: &[Saved]) {
        let mut cur = std::mem::take(&mut self.cur);
        let mut scratch = LrScratch::default();
        let fh = self.h.frame_height as usize;
        let fw = self.h.frame_width as usize;
        for plane in 0..self.num_planes {
            if self.h.frame_restoration_type[plane] == RESTORE_NONE {
                continue;
            }
            let (sx, sy) = self.sub(plane);
            let unit = 64 >> sy;
            let off = 8 >> sy;
            let plane_h = crate::decode::round2(fh, sy);
            let plane_w = crate::decode::round2(fw, sx);
            let mut start = 0;
            let mut s = 0;
            while start < plane_h {
                let end = ((s + 1) * unit - off).min(plane_h);
                let p = &cur[plane];
                let stripe = Rows { first: start, stride: p.stride, data: p.data[start * p.stride..end * p.stride].to_vec() };
                // Trozos de 32 columnas: las unidades de restauracion miden 32 o mas y empiezan en
                // multiplos de 32, asi que cada trozo cae en una sola.
                for x in (0..plane_w).step_by(32) {
                    let w = 32.min(plane_w - x);
                    self.lr_region(&stripe, &saved[plane], &mut cur[plane], plane, x, w, s, &mut scratch);
                }
                start = end;
                s += 1;
            }
        }
        self.cur = cur;
    }

    /// Restaura las filas de la franja `stripe` (todas las de `rows`) en las columnas `x..x + w`,
    /// dentro de una unidad: copia la fuente con tres de margen (`get_source_sample`) y filtra.
    #[allow(clippy::too_many_arguments)]
    fn lr_region(&self, rows: &Rows, saved: &Saved, out: &mut Plane, plane: usize, x: usize, w: usize, stripe: usize, t: &mut LrScratch) {
        let (sx, sy) = self.sub(plane);
        let y = rows.first;
        let h = rows.data.len() / rows.stride;
        let stripe_start = ((stripe * 64) as isize - 8) >> sy;
        let stripe_end = stripe_start + (64 >> sy) - 1;
        let unit = self.h.loop_restoration_size[plane];
        let unit_rows = self.lr_rows[plane];
        let unit_cols = self.lr_cols[plane];
        let unit_row = (unit_rows - 1).min(((stripe * 64) >> sy) / unit);
        let unit_col = (unit_cols - 1).min(x / unit);
        let u = &self.lr[plane][unit_row * unit_cols + unit_col];
        let kind = usize::from(u.kind);
        if kind != RESTORE_WIENER && kind != RESTORE_SGRPROJ {
            return;
        }
        let plane_end_x = crate::decode::round2(self.h.frame_width as usize, sx) as isize - 1;
        let plane_end_y = crate::decode::round2(self.h.frame_height as usize, sy) as isize - 1;
        let src = Source { cur: saved, cdef: rows, end_x: plane_end_x, end_y: plane_end_y, stripe_start, stripe_end };
        // Fuente con 3 de margen: lo que leen Wiener (7 tomas) y la autoguiada (radio 2 y 1 mas).
        let bw = w + 6;
        t.buf.clear();
        for i in 0..h + 6 {
            for j in 0..bw {
                t.buf.push(src.sample((x + j) as isize - 3, (y + i) as isize - 3));
            }
        }
        let buf = &t.buf;
        let max = (1i32 << self.bit_depth) - 1;
        if kind == RESTORE_WIENER {
            let round0: u32 = if self.bit_depth == 12 { 5 } else { 3 };
            let round1: u32 = if self.bit_depth == 12 { 9 } else { 11 };
            let coef = |c: &[i32; 3]| {
                let mut f = [0i32; 7];
                f[3] = 128;
                for i in 0..3 {
                    f[i] = c[i];
                    f[6 - i] = c[i];
                    f[3] -= 2 * c[i];
                }
                f
            };
            let vfilter = coef(&u.wiener[0]);
            let hfilter = coef(&u.wiener[1]);
            let bd = self.bit_depth;
            let offset = 1i32 << (bd + FILTER_BITS as u32 - round0 - 1);
            let limit = (1i32 << (bd + 1 + FILTER_BITS as u32 - round0)) - 1;
            t.inter.clear();
            for r in 0..h + 6 {
                let line = &buf[r * bw..(r + 1) * bw];
                for c in 0..w {
                    let s: i32 = (0..7).map(|k| hfilter[k] * line[c + k]).sum();
                    t.inter.push(round2(s, round0).clamp(-offset, limit - offset));
                }
            }
            for r in 0..h {
                for c in 0..w {
                    let s: i32 = (0..7).map(|k| vfilter[k] * t.inter[(r + k) * w + c]).sum();
                    out.set(x + c, y + r, round2(s, round1).clamp(0, max));
                }
            }
            return;
        }
        let set = usize::from(u.sgr_set);
        let w0 = i64::from(u.sgr_xqd[0]);
        let w1 = i64::from(u.sgr_xqd[1]);
        let w2 = (1i64 << SGRPROJ_PRJ_BITS) - w0 - w1;
        let r0 = SGR_PARAMS[set][0];
        let r1 = SGR_PARAMS[set][2];
        let mut flt0 = std::mem::take(&mut t.flt0);
        let mut flt1 = std::mem::take(&mut t.flt1);
        self.box_filter(t, w, h, set, 0, &mut flt0);
        self.box_filter(t, w, h, set, 1, &mut flt1);
        let buf = &t.buf;
        for i in 0..h {
            for j in 0..w {
                let uu = i64::from(buf[(i + 3) * bw + j + 3]) << SGRPROJ_RST_BITS;
                let mut v = w1 * uu;
                v += if r0 != 0 { w0 * flt0[i * w + j] } else { w0 * uu };
                v += if r1 != 0 { w2 * flt1[i * w + j] } else { w2 * uu };
                let s = round2_64(v, (SGRPROJ_RST_BITS + SGRPROJ_PRJ_BITS) as u32);
                out.set(x + j, y + i, s.clamp(0, i64::from(max)) as i32);
            }
        }
        (t.flt0, t.flt1) = (flt0, flt1);
    }

    /// Filtro de caja de la autoguiada (7.17.3) sobre la fuente con margen de `t.buf` (ancho
    /// `w + 6`): deja en `f` las `w * h` salidas, o nada si el radio del paso es 0.
    fn box_filter(&self, t: &mut LrScratch, w: usize, h: usize, set: usize, pass: usize, f: &mut Vec<i64>) {
        f.clear();
        let r = SGR_PARAMS[set][pass * 2] as usize;
        if r == 0 {
            return;
        }
        let bw = w + 6;
        let eps = i64::from(SGR_PARAMS[set][pass * 2 + 1]);
        let bd = self.bit_depth;
        let n = ((2 * r + 1) * (2 * r + 1)) as i64;
        let n2e = n * n * eps;
        let s = ((1i64 << SGRPROJ_MTABLE_BITS) + n2e / 2) / n2e;
        let one_over_n = ((1i64 << SGRPROJ_RECIP_BITS) + n / 2) / n;
        // A y B en (h + 2) x (w + 2) posiciones, de la fila y columna -1 a h y w.
        let aw = w + 2;
        t.a.clear();
        t.b.clear();
        for i in 0..h + 2 {
            for j in 0..aw {
                // Centro en la fuente: (i - 1 + 3, j - 1 + 3).
                let (ci, cj) = (i + 2, j + 2);
                let mut a = 0i64;
                let mut b = 0i64;
                for yy in ci - r..=ci + r {
                    for &c in &t.buf[yy * bw + cj - r..=yy * bw + cj + r] {
                        let c = i64::from(c);
                        a += c * c;
                        b += c;
                    }
                }
                let a = round2_64(a, 2 * (bd - 8));
                let d = round2_64(b, bd - 8);
                let p = (a * n - d * d).max(0);
                let z = round2_64(p * s, SGRPROJ_MTABLE_BITS as u32);
                let a2 = if z >= 255 {
                    256
                } else if z == 0 {
                    1
                } else {
                    ((z << SGRPROJ_SGR_BITS) + (z / 2)) / (z + 1)
                };
                let b2 = ((1i64 << SGRPROJ_SGR_BITS) - a2) * b * one_over_n;
                t.a.push(a2);
                t.b.push(round2_64(b2, SGRPROJ_RECIP_BITS as u32));
            }
        }
        for i in 0..h {
            let shift = if pass == 0 && (i & 1) == 1 { 4 } else { 5 };
            for j in 0..w {
                let mut a = 0i64;
                let mut b = 0i64;
                for dy in 0..3 {
                    for dx in 0..3 {
                        let weight = if pass == 0 {
                            if (i + dy + 1) & 1 != 0 { if dx == 1 { 6 } else { 5 } } else { 0 }
                        } else if dx == 1 || dy == 1 {
                            4
                        } else {
                            3
                        };
                        let k = (i + dy) * aw + j + dx;
                        a += weight * t.a[k];
                        b += weight * t.b[k];
                    }
                }
                let v = a * i64::from(t.buf[(i + 3) * bw + j + 3]) + b;
                f.push(round2_64(v, (SGRPROJ_SGR_BITS + shift - SGRPROJ_RST_BITS) as u32));
            }
        }
    }
}

/// Memoria de trabajo de la restauracion, reutilizada entre regiones.
#[derive(Default)]
struct LrScratch {
    buf: Vec<i32>,
    inter: Vec<i32>,
    a: Vec<i64>,
    b: Vec<i64>,
    flt0: Vec<i64>,
    flt1: Vec<i64>,
}

/// Lado del bloque de CDEF con su margen (8 muestras y 2 a cada lado).
const S: usize = 12;
/// Valor de las muestras que no existen (fuera de la trama): `constrain` lo deja en cero (la
/// diferencia supera `threshold << adj`, menor que 2^11 con muestras de 12 bits), nunca es el minimo
/// y para el maximo se descarta aparte.
const LARGE: i32 = 1 << 14;

/// Filtro de CDEF de un bloque de `w`x`h` muestras que empieza en (2, 2) de `buf`; entrega cada
/// fila filtrada a `put(fila, muestras)`.
#[allow(clippy::too_many_arguments)]
fn cdef_block(buf: &[i32; S * S], w: usize, h: usize, dir: usize, pri: i32, sec: i32, damping: i32, coeff_shift: i32, put: impl FnMut(usize, &[i32])) {
    let adj = |t: i32| if t == 0 { 0 } else { (damping - floor_log2(t)).max(0) };
    let taps = ((pri >> coeff_shift) & 1) as usize;
    let off = |d: usize, k: usize| isize::from(CDEF_DIRECTIONS[d][k][0]) * S as isize + isize::from(CDEF_DIRECTIONS[d][k][1]);
    let (pt, st) = (CDEF_PRI_TAPS[taps], CDEF_SEC_TAPS[taps]);
    // Las doce tomas (desplazamiento, peso, umbral, ajuste): dos primarias y cuatro secundarias por
    // distancia, cada una a los dos lados.
    let mut t = [(0isize, 0, 0, 0); 12];
    let (pa, sa) = (adj(pri), adj(sec));
    for k in 0..2 {
        let (po, s0, s1) = (off(dir, k), off((dir + 2) & 7, k), off((dir + 6) & 7, k));
        t[k * 6] = (po, pt[k], pri, pa);
        t[k * 6 + 1] = (-po, pt[k], pri, pa);
        t[k * 6 + 2] = (s0, st[k], sec, sa);
        t[k * 6 + 3] = (-s0, st[k], sec, sa);
        t[k * 6 + 4] = (s1, st[k], sec, sa);
        t[k * 6 + 5] = (-s1, st[k], sec, sa);
    }
    match w {
        8 => cdef_rows::<8>(buf, h, &t, put),
        _ => cdef_rows::<4>(buf, h, &t, put),
    }
}

/// Filas de `W` muestras de `cdef_block`: cada toma se aplica a la fila entera, sin saltos, para
/// que el compilador la haga vectorial.
fn cdef_rows<const W: usize>(buf: &[i32; S * S], h: usize, taps: &[(isize, i32, i32, i32); 12], mut put: impl FnMut(usize, &[i32])) {
    for i in 0..h {
        let base = (i + 2) * S + 2;
        let x: [i32; W] = buf[base..base + W].try_into().unwrap_or([0; W]);
        let (mut sum, mut max, mut min) = ([0i32; W], x, x);
        for &(o, t, threshold, a) in taps {
            let at = base.wrapping_add_signed(o);
            let v: [i32; W] = buf[at..at + W].try_into().unwrap_or([0; W]);
            for j in 0..W {
                // `constrain()` sin saltos: con umbral cero el resultado ya es cero.
                let diff = v[j] - x[j];
                let mag = (threshold - (diff.abs() >> a)).max(0).min(diff.abs());
                sum[j] += t * if diff < 0 { -mag } else { mag };
                max[j] = max[j].max(if v[j] == LARGE { i32::MIN } else { v[j] });
                min[j] = min[j].min(v[j]);
            }
        }
        let mut out = [0i32; W];
        for j in 0..W {
            let s = sum[j];
            out[j] = (x[j] + ((8 + s - i32::from(s < 0)) >> 4)).max(min[j]).min(max[j]);
        }
        put(i, &out);
    }
}

/// Copia de unas filas seguidas de un plano, desde la fila `first`.
pub(crate) struct Rows {
    first: usize,
    stride: usize,
    data: Vec<u16>,
}

impl Rows {
    #[inline(always)]
    fn get(&self, x: usize, y: usize) -> i32 {
        i32::from(self.data[(y - self.first) * self.stride + x])
    }

    fn line(&self, y: usize) -> &[u16] {
        &self.data[(y - self.first) * self.stride..(y - self.first + 1) * self.stride]
    }
}

/// Filas desbloqueadas junto a los bordes de las franjas de restauracion: las cuatro de cada
/// borde `k * unit - off` (k desde 1), en orden.
pub(crate) struct Saved {
    unit: usize,
    off: usize,
    stride: usize,
    data: Vec<u16>,
}

impl Saved {
    #[inline(always)]
    fn get(&self, x: usize, y: usize) -> i32 {
        let k = (y + self.off + 2) / self.unit;
        let row = (k - 1) * 4 + (y + self.off + 2 - k * self.unit);
        i32::from(self.data[row * self.stride + x])
    }
}

struct Source<'p> {
    cur: &'p Saved,
    cdef: &'p Rows,
    end_x: isize,
    end_y: isize,
    stripe_start: isize,
    stripe_end: isize,
}
impl Source<'_> {
    /// `get_source_sample()`.
    fn sample(&self, x: isize, y: isize) -> i32 {
        let x = x.min(self.end_x).max(0) as usize;
        let y = y.min(self.end_y).max(0);
        if y < self.stripe_start {
            let y = (self.stripe_start - 2).max(y);
            self.cur.get(x, y.max(0) as usize)
        } else if y > self.stripe_end {
            let y = (self.stripe_end + 2).min(y);
            self.cur.get(x, y as usize)
        } else {
            self.cdef.get(x, y as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Borde superior de la trama: las dos filas de encima no existen. Todas las muestras valen 102
    /// salvo la del centro (fila 1, columna 3), a 100. Los vecinos tiran hacia arriba con mas peso que
    /// 16, pero el resultado no puede pasar del maximo de los vecinos que existen.
    #[test]
    fn cdef_at_frame_edge_clamps_to_existing_neighbours() {
        let mut buf = [102; S * S];
        buf[..2 * S].fill(LARGE);
        buf[3 * S + 5] = 100;
        let mut reached = 0;
        for dir in 0..8 {
            cdef_block(&buf, 8, 8, dir, 14, 4, 6, 0, |i, row| {
                if i == 1 {
                    let v = row[3];
                    assert!((100..=102).contains(&v), "direccion {dir}: {v}");
                    reached += usize::from(v == 102);
                }
            });
        }
        // El filtro llega al maximo en alguna direccion: si no, el tope no se pondria a prueba.
        assert!(reached > 0);
    }
}
