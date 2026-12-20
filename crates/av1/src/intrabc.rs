//! Copia intra de bloques (intrabc, contenido de pantalla): el bloque se predice copiando otro ya
//! decodificado de la misma trama, desplazado por un vector de movimiento entero. Secciones 5.11.7
//! (`intra_frame_mode_info`), 5.11.26 (`assign_mv`), 5.11.32 (`read_mv`), 7.10.2 (pila de vectores,
//! solo el caso de una referencia `INTRA_FRAME`) y 7.11.3 (prediccion inter con el filtro bilineal).

use crate::Error;
use crate::consts::*;
use crate::decode::{Decoder, block_height, block_width};
use crate::tables::*;

/// Marca en `mvs` de un bloque aun sin decodificar.
pub(crate) const MV_UNWRITTEN: [i16; 2] = [i16::MIN, 0];
/// Marca en `mvs` de un bloque intra (sin vector).
pub(crate) const MV_INTRA: [i16; 2] = [i16::MIN, 1];

/// Pila de vectores candidatos (`RefStackMv` y `WeightStack`).
struct Stack {
    mvs: [[i32; 2]; MAX_REF_MV_STACK_SIZE],
    weights: [u32; MAX_REF_MV_STACK_SIZE],
    found: usize,
}

/// `lower_mv_precision` en una trama intra: `force_integer_mv` vale 1.
pub(crate) fn lower_precision(mv: [i32; 2]) -> [i32; 2] {
    mv.map(|v| {
        let a = (v.abs() + 3) >> 3;
        if v > 0 { a << 3 } else { -(a << 3) }
    })
}

impl Decoder<'_> {
    /// Si el bloque `(row, col)` usa intrabc, su vector.
    pub(crate) fn intrabc_mv(&self, row: usize, col: usize) -> Option<[i32; 2]> {
        let m = *self.mvs.get(self.mi(row, col))?;
        (m[0] != i16::MIN).then(|| [i32::from(m[0]), i32::from(m[1])])
    }

    fn written(&self, row: usize, col: usize) -> bool {
        self.mvs.get(self.mi(row, col)).is_some_and(|&m| m != MV_UNWRITTEN)
    }

    /// `add_ref_mv_candidate` con `RefFrame[ 0 ] == INTRA_FRAME`: solo cuentan los bloques intrabc.
    fn add_candidate(&self, s: &mut Stack, row: usize, col: usize, weight: u32) {
        let Some(mv) = self.intrabc_mv(row, col) else { return };
        let mv = lower_precision(mv);
        if let Some(i) = (0..s.found).find(|&i| s.mvs[i] == mv) {
            s.weights[i] += weight;
        } else if s.found < MAX_REF_MV_STACK_SIZE {
            s.mvs[s.found] = mv;
            s.weights[s.found] = weight;
            s.found += 1;
        }
    }

    fn scan_row(&self, s: &mut Stack, delta_row: isize) {
        let (r, c, bw4) = (self.b.mi_row, self.b.mi_col, self.b.bw4);
        let end4 = bw4.min(self.mi_cols - c).min(16);
        let mut delta_col = 0;
        let mut delta_row = delta_row;
        if delta_row.abs() > 1 {
            delta_row += (r & 1) as isize;
            delta_col = 1 - (c & 1) as isize;
        }
        let mut i = 0;
        while i < end4 {
            let mv_row = r as isize + delta_row;
            let mv_col = c as isize + delta_col + i as isize;
            if !self.is_inside(mv_row, mv_col) {
                break;
            }
            let (mr, mc) = (mv_row as usize, mv_col as usize);
            let mut len = bw4.min(usize::from(NUM_4X4_BLOCKS_WIDE[usize::from(self.mi_sizes[self.mi(mr, mc)])]));
            if delta_row.abs() > 1 {
                len = len.max(2);
            }
            if bw4 >= 16 {
                len = len.max(4);
            }
            self.add_candidate(s, mr, mc, 2 * len as u32);
            i += len;
        }
    }

    fn scan_col(&self, s: &mut Stack, delta_col: isize) {
        let (r, c, bh4) = (self.b.mi_row, self.b.mi_col, self.b.bh4);
        let end4 = bh4.min(self.mi_rows - r).min(16);
        let mut delta_row = 0;
        let mut delta_col = delta_col;
        if delta_col.abs() > 1 {
            delta_row = 1 - (r & 1) as isize;
            delta_col += (c & 1) as isize;
        }
        let mut i = 0;
        while i < end4 {
            let mv_row = r as isize + delta_row + i as isize;
            let mv_col = c as isize + delta_col;
            if !self.is_inside(mv_row, mv_col) {
                break;
            }
            let (mr, mc) = (mv_row as usize, mv_col as usize);
            let mut len = bh4.min(usize::from(NUM_4X4_BLOCKS_HIGH[usize::from(self.mi_sizes[self.mi(mr, mc)])]));
            if delta_col.abs() > 1 {
                len = len.max(2);
            }
            if bh4 >= 16 {
                len = len.max(4);
            }
            self.add_candidate(s, mr, mc, 2 * len as u32);
            i += len;
        }
    }

    fn scan_point(&self, s: &mut Stack, delta_row: isize, delta_col: isize) {
        let mv_row = self.b.mi_row as isize + delta_row;
        let mv_col = self.b.mi_col as isize + delta_col;
        if self.is_inside(mv_row, mv_col) && self.written(mv_row as usize, mv_col as usize) {
            self.add_candidate(s, mv_row as usize, mv_col as usize, 4);
        }
    }

    /// `find_mv_stack( 0 )` para intrabc: devuelve `RefStackMv[ 0 ][ 0 ]` y `RefStackMv[ 1 ][ 0 ]`.
    fn find_mv_stack(&self) -> [[i32; 2]; 2] {
        let mut s = Stack { mvs: [[0; 2]; MAX_REF_MV_STACK_SIZE], weights: [0; MAX_REF_MV_STACK_SIZE], found: 0 };
        let (bw4, bh4) = (self.b.bw4, self.b.bh4);
        self.scan_row(&mut s, -1);
        self.scan_col(&mut s, -1);
        if bw4.max(bh4) <= 16 {
            self.scan_point(&mut s, -1, bw4 as isize);
        }
        let nearest = s.found;
        for w in &mut s.weights[..nearest] {
            *w += REF_CAT_LEVEL as u32;
        }
        // Sin vectores temporales (`use_ref_frame_mvs` es 0 en tramas intra).
        self.scan_point(&mut s, -1, -1);
        self.scan_row(&mut s, -3);
        self.scan_col(&mut s, -3);
        if bh4 > 1 {
            self.scan_row(&mut s, -5);
        }
        if bw4 > 1 {
            self.scan_col(&mut s, -5);
        }
        sort(&mut s, 0, nearest);
        let found = s.found;
        sort(&mut s, nearest, found);
        // Busqueda extra: los candidatos parciales necesitan una referencia inter, que aqui no hay;
        // quedan los globales, que son cero.
        for i in s.found..2 {
            s.mvs[i] = [0, 0];
        }
        // Recorte de los candidatos encontrados.
        let (r, c) = (self.b.mi_row as i32, self.b.mi_col as i32);
        let (bw, bh) = (block_width(self.b.mi_size) as i32, block_height(self.b.mi_size) as i32);
        let mi = MI_SIZE as i32;
        for mv in &mut s.mvs[..s.found] {
            let top = -(r * mi * 8);
            let bottom = (self.mi_rows as i32 - self.b.bh4 as i32 - r) * mi * 8;
            let left = -(c * mi * 8);
            let right = (self.mi_cols as i32 - self.b.bw4 as i32 - c) * mi * 8;
            let border_r = MV_BORDER as i32 + bh * 8;
            let border_c = MV_BORDER as i32 + bw * 8;
            mv[0] = mv[0].clamp(top - border_r, bottom + border_r);
            mv[1] = mv[1].clamp(left - border_c, right + border_c);
        }
        [s.mvs[0], s.mvs[1]]
    }

    /// `assign_mv( 0 )` con `use_intrabc`: vector predicho mas la diferencia leida; comprueba que
    /// es valido (`is_mv_valid`).
    pub(crate) fn assign_intrabc_mv(&mut self) -> Result<(), Error> {
        let stack = self.find_mv_stack();
        let mut pred = stack[0];
        if pred == [0, 0] {
            pred = stack[1];
        }
        if pred == [0, 0] {
            let sb_size4 = if self.seq.use_128x128_superblock { 32 } else { 16 };
            let mi = MI_SIZE as i32;
            if (self.b.mi_row as isize - sb_size4) < self.mi_row_start as isize {
                pred = [0, -(sb_size4 as i32 * mi + INTRABC_DELAY_PIXELS as i32) * 8];
            } else {
                pred = [-(sb_size4 as i32 * mi * 8), 0];
            }
        }
        let diff = self.read_mv();
        let mv = [pred[0] + diff[0], pred[1] + diff[1]];
        if !self.is_mv_valid(mv) {
            return Err(Error::Corrupt("vector de intrabc no valido"));
        }
        self.b.mv = mv;
        Ok(())
    }

    /// `read_mv( 0 )` con `MvCtx = MV_INTRABC_CONTEXT`.
    fn read_mv(&mut self) -> [i32; 2] {
        let joint = self.sd.symbol(&mut self.cdf.mv_joint);
        let mut diff = [0, 0];
        if joint == MV_JOINT_HZVNZ || joint == MV_JOINT_HNZVNZ {
            diff[0] = self.read_mv_component(0);
        }
        if joint == MV_JOINT_HNZVZ || joint == MV_JOINT_HNZVNZ {
            diff[1] = self.read_mv_component(1);
        }
        diff
    }

    /// `read_mv_component`: con `force_integer_mv` las fracciones valen 3 y `hp` 1 sin leerse.
    fn read_mv_component(&mut self, comp: usize) -> i32 {
        let sign = self.sd.symbol(&mut self.cdf.mv_sign[comp]) == 1;
        let class = self.sd.symbol(&mut self.cdf.mv_class[comp]);
        let mag = if class == MV_CLASS_0 {
            let bit = self.sd.symbol(&mut self.cdf.mv_class0_bit[comp]) as i32;
            ((bit << 3) | (3 << 1) | 1) + 1
        } else {
            let mut d = 0;
            for i in 0..class {
                d |= (self.sd.symbol(&mut self.cdf.mv_bit[comp][i]) as i32) << i;
            }
            ((CLASS0_SIZE as i32) << (class + 2)) + ((d << 3) | (3 << 1) | 1) + 1
        };
        if sign { -mag } else { mag }
    }

    /// `is_mv_valid( 0 )`: el bloque de origen esta en la tesela, ya decodificado y lo bastante
    /// lejos del actual.
    pub(crate) fn is_mv_valid(&self, mv: [i32; 2]) -> bool {
        if mv.iter().any(|v| v.abs() >= 1 << 14) || mv[0] & 7 != 0 || mv[1] & 7 != 0 {
            return false;
        }
        let mi = MI_SIZE as i32;
        let (bw, bh) = (block_width(self.b.mi_size) as i32, block_height(self.b.mi_size) as i32);
        let mut top = self.b.mi_row as i32 * mi + (mv[0] >> 3);
        let mut left = self.b.mi_col as i32 * mi + (mv[1] >> 3);
        let bottom = top + bh;
        let right = left + bw;
        if self.b.has_chroma {
            if bw < 8 && self.ssx == 1 {
                left -= 4;
            }
            if bh < 8 && self.ssy == 1 {
                top -= 4;
            }
        }
        if top < self.mi_row_start as i32 * mi
            || left < self.mi_col_start as i32 * mi
            || bottom > self.mi_row_end as i32 * mi
            || right > self.mi_col_end as i32 * mi
        {
            return false;
        }
        let sb128 = self.seq.use_128x128_superblock;
        let sb_h = if sb128 { 128 } else { 64 };
        let active_sb_row = self.b.mi_row as i32 * mi / sb_h;
        let active_sb64_col = (self.b.mi_col as i32 * mi) >> 6;
        let src_sb_row = (bottom - 1) / sb_h;
        let src_sb64_col = (right - 1) >> 6;
        let total_sb64_per_row = ((self.mi_col_end as i32 - self.mi_col_start as i32 - 1) >> 4) + 1;
        let active_sb64 = active_sb_row * total_sb64_per_row + active_sb64_col;
        let src_sb64 = src_sb_row * total_sb64_per_row + src_sb64_col;
        let delay = INTRABC_DELAY_SB64 as i32;
        if src_sb64 >= active_sb64 - delay {
            return false;
        }
        let gradient = 1 + delay + i32::from(sb128);
        let wf_offset = gradient * (active_sb_row - src_sb_row);
        !(src_sb_row > active_sb_row || src_sb64_col >= active_sb64_col - delay + wf_offset)
    }

    /// Prediccion del bloque intrabc en todos sus planos (`compute_prediction`): como todos los
    /// bloques de la trama tienen `RefFrame[ 0 ] == INTRA_FRAME`, `someUseIntra` vale 1 y cada plano
    /// se predice entero con el vector del propio bloque.
    pub(crate) fn predict_intrabc(&mut self) {
        let planes = if self.b.has_chroma { 3 } else { 1 };
        for plane in 0..planes {
            let (sx, sy) = self.sub(plane);
            let psz = usize::from(SUBSAMPLED_SIZE[self.b.mi_size][sx][sy]);
            let w = usize::from(NUM_4X4_BLOCKS_WIDE[psz]) * 4;
            let h = usize::from(NUM_4X4_BLOCKS_HIGH[psz]) * 4;
            let x = (self.b.mi_col >> sx) * MI_SIZE;
            let y = (self.b.mi_row >> sy) * MI_SIZE;
            self.predict_block(plane, x, y, w, h);
        }
    }

    /// Proceso de prediccion de bloque (7.11.3.4) sin escala, con el filtro bilineal y la trama en
    /// curso como referencia (`refIdx = -1`).
    fn predict_block(&mut self, plane: usize, x: usize, y: usize, w: usize, h: usize) {
        let (sx, sy) = self.sub(plane);
        let mv = self.b.mv;
        // Posicion en dieciseisavos de muestra (`startX >> 6`, sin el redondeo que no cambia nada).
        let px = ((x as i32) << SUBPEL_BITS) + ((2 * mv[1]) >> sx);
        let py = ((y as i32) << SUBPEL_BITS) + ((2 * mv[0]) >> sy);
        let (fx, fy) = (px & SUBPEL_MASK as i32, py & SUBPEL_MASK as i32);
        let (x0, y0) = (px >> SUBPEL_BITS, py >> SUBPEL_BITS);
        let last_x = (((self.mi_cols * MI_SIZE) + sx) >> sx) as i32 - 1;
        let last_y = (((self.mi_rows * MI_SIZE) + sy) >> sy) as i32 - 1;
        let (r0, r1) = if self.bit_depth == 12 { (5, 9) } else { (3, 11) };
        let max = (1i32 << self.bit_depth) - 1;
        // Filtro bilineal: solo los dos coeficientes centrales.
        let (h0, h1) = (128 - 8 * fx, 8 * fx);
        let (v0, v1) = (128 - 8 * fy, 8 * fy);
        let p = &self.cur[plane];
        let mut out = std::mem::take(&mut self.pred);
        out.clear();
        let horiz = |row: i32, c: i32| -> i32 {
            let row = row.clamp(0, last_y) as usize;
            let a = p.get((x0 + c).clamp(0, last_x) as usize, row);
            let b = p.get((x0 + c + 1).clamp(0, last_x) as usize, row);
            (h0 * a + h1 * b + (1 << (r0 - 1))) >> r0
        };
        for r in 0..h as i32 {
            for c in 0..w as i32 {
                let s = v0 * horiz(y0 + r, c) + v1 * horiz(y0 + r + 1, c);
                out.push(((s + (1 << (r1 - 1))) >> r1).clamp(0, max) as u16);
            }
        }
        let p = &mut self.cur[plane];
        for r in 0..h {
            let row = (y + r) * p.stride + x;
            p.data[row..row + w].copy_from_slice(&out[r * w..(r + 1) * w]);
        }
        self.pred = out;
    }
}

/// Ordenacion estable por peso, de mayor a menor (7.10.2.11).
fn sort(s: &mut Stack, start: usize, end: usize) {
    let mut end = end;
    while end > start {
        let mut new_end = start;
        for i in start + 1..end {
            if s.weights[i - 1] < s.weights[i] {
                s.weights.swap(i - 1, i);
                s.mvs.swap(i - 1, i);
                new_end = i;
            }
        }
        end = new_end;
    }
}
