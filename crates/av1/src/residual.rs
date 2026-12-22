//! Residuo: recorrido de las transformadas de un bloque, coeficientes, tipo de transformada y
//! reconstruccion (secciones 5.11.34 a 5.11.49, 7.12 y 8.3.2).

use crate::Error;
use crate::consts::*;
use crate::decode::{Decoder, block_height, block_width, find_tx_size};
use crate::tables::*;
use crate::tables_inter::*;
use crate::tables_qm0::QUANTIZER_MATRIX_0;
use crate::tables_qm1::QUANTIZER_MATRIX_1;
use crate::tables_qm2::QUANTIZER_MATRIX_2;
use crate::tables_scan::*;
use crate::transform;

const TX_CLASS_2D: usize = 0;
const TX_CLASS_HORIZ: usize = 1;
const TX_CLASS_VERT: usize = 2;

fn tx_class(t: usize) -> usize {
    match t {
        V_DCT | V_ADST | V_FLIPADST => TX_CLASS_VERT,
        H_DCT | H_ADST | H_FLIPADST => TX_CLASS_HORIZ,
        _ => TX_CLASS_2D,
    }
}

fn scan_for(tx: usize, tx_type: usize) -> &'static [u16] {
    if tx == TX_16X64 {
        return &DEFAULT_SCAN_16X32;
    }
    if tx == TX_64X16 {
        return &DEFAULT_SCAN_32X16;
    }
    if usize::from(TX_SIZE_SQR_UP[tx]) == TX_64X64 {
        return &DEFAULT_SCAN_32X32;
    }
    let row = tx_type == V_DCT || tx_type == V_ADST || tx_type == V_FLIPADST;
    let col = tx_type == H_DCT || tx_type == H_ADST || tx_type == H_FLIPADST;
    if tx_type != IDTX && row {
        return match tx {
            TX_4X4 => &MROW_SCAN_4X4,
            TX_4X8 => &MROW_SCAN_4X8,
            TX_8X4 => &MROW_SCAN_8X4,
            TX_8X8 => &MROW_SCAN_8X8,
            TX_8X16 => &MROW_SCAN_8X16,
            TX_16X8 => &MROW_SCAN_16X8,
            TX_16X16 => &MROW_SCAN_16X16,
            TX_4X16 => &MROW_SCAN_4X16,
            _ => &MROW_SCAN_16X4,
        };
    }
    if tx_type != IDTX && col {
        return match tx {
            TX_4X4 => &MCOL_SCAN_4X4,
            TX_4X8 => &MCOL_SCAN_4X8,
            TX_8X4 => &MCOL_SCAN_8X4,
            TX_8X8 => &MCOL_SCAN_8X8,
            TX_8X16 => &MCOL_SCAN_8X16,
            TX_16X8 => &MCOL_SCAN_16X8,
            TX_16X16 => &MCOL_SCAN_16X16,
            TX_4X16 => &MCOL_SCAN_4X16,
            _ => &MCOL_SCAN_16X4,
        };
    }
    match tx {
        TX_4X4 => &DEFAULT_SCAN_4X4,
        TX_4X8 => &DEFAULT_SCAN_4X8,
        TX_8X4 => &DEFAULT_SCAN_8X4,
        TX_8X8 => &DEFAULT_SCAN_8X8,
        TX_8X16 => &DEFAULT_SCAN_8X16,
        TX_16X8 => &DEFAULT_SCAN_16X8,
        TX_16X16 => &DEFAULT_SCAN_16X16,
        TX_16X32 => &DEFAULT_SCAN_16X32,
        TX_32X16 => &DEFAULT_SCAN_32X16,
        TX_4X16 => &DEFAULT_SCAN_4X16,
        TX_16X4 => &DEFAULT_SCAN_16X4,
        TX_8X32 => &DEFAULT_SCAN_8X32,
        TX_32X8 => &DEFAULT_SCAN_32X8,
        _ => &DEFAULT_SCAN_32X32,
    }
}

impl Decoder<'_> {
    fn plane_residual_size(&self, bs: usize, plane: usize) -> usize {
        let (sx, sy) = self.sub(plane);
        usize::from(SUBSAMPLED_SIZE[bs][sx][sy])
    }

    fn uv_tx_size(&self) -> usize {
        let bs = self.plane_residual_size(self.b.mi_size, 1);
        if bs == BLOCK_INVALID {
            return TX_4X4;
        }
        let uv = usize::from(MAX_TX_SIZE_RECT[bs]);
        if TX_WIDTH[uv] == 64 || TX_HEIGHT[uv] == 64 {
            if TX_WIDTH[uv] == 16 {
                return TX_16X32;
            }
            if TX_HEIGHT[uv] == 16 {
                return TX_32X16;
            }
            return TX_32X32;
        }
        uv
    }

    /// `residual()`.
    pub(crate) fn residual(&mut self) -> Result<(), Error> {
        let mi_size = self.b.mi_size;
        let wc = (block_width(mi_size) >> 6).max(1);
        let hc = (block_height(mi_size) >> 6).max(1);
        let chunk_size = if wc > 1 || hc > 1 { BLOCK_64X64 } else { mi_size };
        let planes = if self.b.has_chroma { 3 } else { 1 };
        for cy in 0..hc {
            for cx in 0..wc {
                for plane in 0..planes {
                    let tx = if self.b.lossless {
                        TX_4X4
                    } else if plane == 0 {
                        self.b.tx_size
                    } else {
                        self.uv_tx_size()
                    };
                    let step_x = usize::from(TX_WIDTH[tx]) >> 2;
                    let step_y = usize::from(TX_HEIGHT[tx]) >> 2;
                    let psz = self.plane_residual_size(chunk_size, plane);
                    if psz == BLOCK_INVALID {
                        return Err(Error::Corrupt("tamano de bloque de croma"));
                    }
                    let n4w = usize::from(NUM_4X4_BLOCKS_WIDE[psz]);
                    let n4h = usize::from(NUM_4X4_BLOCKS_HIGH[psz]);
                    let (sx, sy) = self.sub(plane);
                    if self.b.is_inter && !self.b.lossless && plane == 0 {
                        let x = (self.b.mi_col + (cx << 4)) * MI_SIZE;
                        let y = (self.b.mi_row + (cy << 4)) * MI_SIZE;
                        self.transform_tree(x, y, n4w * 4, n4h * 4)?;
                        continue;
                    }
                    let base_x = (self.b.mi_col >> sx) * MI_SIZE;
                    let base_y = (self.b.mi_row >> sy) * MI_SIZE;
                    let mut y = 0;
                    while y < n4h {
                        let mut x = 0;
                        while x < n4w {
                            self.transform_block(plane, base_x, base_y, tx, x + ((cx << 4) >> sx), y + ((cy << 4) >> sy))?;
                            x += step_x;
                        }
                        y += step_y;
                    }
                }
            }
        }
        Ok(())
    }

    /// `transform_tree()`: el arbol de transformadas de luma de un bloque intrabc.
    fn transform_tree(&mut self, x: usize, y: usize, w: usize, h: usize) -> Result<(), Error> {
        if x >= self.mi_cols * MI_SIZE || y >= self.mi_rows * MI_SIZE {
            return Ok(());
        }
        let luma = usize::from(self.inter_tx_sizes[self.mi(y >> MI_SIZE_LOG2, x >> MI_SIZE_LOG2)]);
        if w <= usize::from(TX_WIDTH[luma]) && h <= usize::from(TX_HEIGHT[luma]) {
            return self.transform_block(0, x, y, find_tx_size(w, h), 0, 0);
        }
        if w > h {
            self.transform_tree(x, y, w / 2, h)?;
            self.transform_tree(x + w / 2, y, w / 2, h)
        } else if w < h {
            self.transform_tree(x, y, w, h / 2)?;
            self.transform_tree(x, y + h / 2, w, h / 2)
        } else {
            self.transform_tree(x, y, w / 2, h / 2)?;
            self.transform_tree(x + w / 2, y, w / 2, h / 2)?;
            self.transform_tree(x, y + h / 2, w / 2, h / 2)?;
            self.transform_tree(x + w / 2, y + h / 2, w / 2, h / 2)
        }
    }

    fn transform_block(&mut self, plane: usize, base_x: usize, base_y: usize, tx: usize, x: usize, y: usize) -> Result<(), Error> {
        let start_x = base_x + 4 * x;
        let start_y = base_y + 4 * y;
        let (sx, sy) = self.sub(plane);
        let row = (start_y << sy) >> MI_SIZE_LOG2;
        let col = (start_x << sx) >> MI_SIZE_LOG2;
        let sb_mask = if self.seq.use_128x128_superblock { 31 } else { 15 };
        let sub_row = (row & sb_mask) as isize;
        let sub_col = (col & sb_mask) as isize;
        let step_x = usize::from(TX_WIDTH[tx]) >> MI_SIZE_LOG2;
        let step_y = usize::from(TX_HEIGHT[tx]) >> MI_SIZE_LOG2;
        let max_x = (self.mi_cols * MI_SIZE) >> sx;
        let max_y = (self.mi_rows * MI_SIZE) >> sy;
        if start_x >= max_x || start_y >= max_y {
            return Ok(());
        }
        let palette = if plane == 0 { self.b.palette_size_y } else { self.b.palette_size_uv };
        if self.b.is_inter {
            // Ya predicho entero por `predict_intrabc`.
        } else if palette > 0 {
            self.predict_palette(plane, start_x, start_y, x, y, tx);
        } else {
            let is_cfl = plane > 0 && self.b.uv_mode == UV_CFL_PRED;
            let mode = if plane == 0 {
                self.b.y_mode
            } else if is_cfl {
                DC_PRED
            } else {
                self.b.uv_mode
            };
            let (al, au) = if plane == 0 { (self.b.avail_l, self.b.avail_u) } else { (self.b.avail_l_chroma, self.b.avail_u_chroma) };
            let above_right = self.block_decoded(plane, (sub_row >> sy) - 1, (sub_col >> sx) + step_x as isize);
            let below_left = self.block_decoded(plane, (sub_row >> sy) + step_y as isize, (sub_col >> sx) - 1);
            self.predict_intra(
                plane,
                start_x,
                start_y,
                al || x > 0,
                au || y > 0,
                above_right,
                below_left,
                mode,
                usize::from(TX_WIDTH_LOG2[tx]),
                usize::from(TX_HEIGHT_LOG2[tx]),
            );
            if is_cfl {
                self.predict_cfl(plane, start_x, start_y, tx);
            }
        }
        if plane == 0 && !self.b.is_inter {
            self.b.max_luma_w = start_x + step_x * 4;
            self.b.max_luma_h = start_y + step_y * 4;
        }
        if !self.b.skip {
            let (eob, tx_type) = self.coeffs(plane, start_x, start_y, tx)?;
            if eob > 0 {
                self.reconstruct(plane, start_x, start_y, tx, tx_type);
            }
        }
        for i in 0..step_y {
            for j in 0..step_x {
                let (rr, cc) = ((row >> sy) + i, (col >> sx) + j);
                // Solo lo que lee el desbloqueo: los bloques de la trama, en las coordenadas del
                // plano (asi una tesela aparte no escribe fuera de su rectangulo).
                if rr < (self.mi_rows + sy) >> sy && cc < (self.mi_cols + sx) >> sx {
                    let k = self.lf_index(plane, rr, cc);
                    self.lf_tx_sizes[plane][k] = tx as u8;
                }
                self.set_block_decoded(plane, (sub_row >> sy) + i as isize, (sub_col >> sx) + j as isize);
            }
        }
        Ok(())
    }

    fn tx_set(&self, tx: usize) -> usize {
        let sqr = usize::from(TX_SIZE_SQR[tx]);
        let sqr_up = usize::from(TX_SIZE_SQR_UP[tx]);
        if sqr_up > TX_32X32 {
            TX_SET_DCTONLY
        } else if self.b.is_inter {
            if self.h.reduced_tx_set || sqr_up == TX_32X32 {
                TX_SET_INTER_3
            } else if sqr == TX_16X16 {
                TX_SET_INTER_2
            } else {
                TX_SET_INTER_1
            }
        } else if sqr_up == TX_32X32 {
            TX_SET_DCTONLY
        } else if self.h.reduced_tx_set || sqr == TX_16X16 {
            TX_SET_INTRA_2
        } else {
            TX_SET_INTRA_1
        }
    }

    fn compute_tx_type(&self, plane: usize, tx: usize, x4: usize, y4: usize) -> usize {
        let sqr_up = usize::from(TX_SIZE_SQR_UP[tx]);
        if self.b.lossless || sqr_up > TX_32X32 {
            return DCT_DCT;
        }
        if plane == 0 {
            return usize::from(self.tx_types[self.mi(y4.min(self.mi_rows - 1), x4.min(self.mi_cols - 1))]);
        }
        let set = self.tx_set(tx);
        if self.b.is_inter {
            let (sx, sy) = (self.ssx, self.ssy);
            let x = (x4 << sx).max(self.b.mi_col).min(self.mi_cols - 1);
            let y = (y4 << sy).max(self.b.mi_row).min(self.mi_rows - 1);
            let t = usize::from(self.tx_types[self.mi(y, x)]);
            return if TX_TYPE_IN_SET_INTER[set][t] == 0 { DCT_DCT } else { t };
        }
        let t = usize::from(MODE_TO_TXFM[self.b.uv_mode]);
        if TX_TYPE_IN_SET_INTRA[set][t] == 0 { DCT_DCT } else { t }
    }

    fn read_tx_type(&mut self, x4: usize, y4: usize, tx: usize) {
        let set = self.tx_set(tx);
        let q = if self.h.segmentation_enabled { self.h.qindex_ignoring_delta(self.b.segment_id) } else { self.h.base_q_idx };
        let mut t = DCT_DCT;
        if set > 0 && q > 0 && self.b.is_inter {
            let sqr = usize::from(TX_SIZE_SQR[tx]);
            t = match set {
                TX_SET_INTER_1 => usize::from(TX_TYPE_INTER_INV_SET1[self.sd.symbol(&mut self.cdf.inter_tx_type_set1[sqr.min(1)])]),
                TX_SET_INTER_2 => usize::from(TX_TYPE_INTER_INV_SET2[self.sd.symbol(&mut self.cdf.inter_tx_type_set2)]),
                _ => usize::from(TX_TYPE_INTER_INV_SET3[self.sd.symbol(&mut self.cdf.inter_tx_type_set3[sqr.min(3)])]),
            };
        } else if set > 0 && q > 0 {
            let dir = if self.b.use_filter_intra { usize::from(FILTER_INTRA_MODE_TO_INTRA_DIR[self.b.filter_intra_mode]) } else { self.b.y_mode };
            let sqr = usize::from(TX_SIZE_SQR[tx]);
            if set == TX_SET_INTRA_1 {
                let s = self.sd.symbol(&mut self.cdf.intra_tx_type_set1[sqr.min(1)][dir]);
                t = usize::from(TX_TYPE_INTRA_INV_SET1[s]);
            } else {
                let s = self.sd.symbol(&mut self.cdf.intra_tx_type_set2[sqr.min(2)][dir]);
                t = usize::from(TX_TYPE_INTRA_INV_SET2[s]);
            }
        }
        self.set_tx_types(x4, y4, tx, t);
    }

    fn set_tx_types(&mut self, x4: usize, y4: usize, tx: usize, t: usize) {
        let w4 = usize::from(TX_WIDTH[tx]) >> 2;
        let h4 = usize::from(TX_HEIGHT[tx]) >> 2;
        for j in 0..h4 {
            for i in 0..w4 {
                if y4 + j < self.mi_rows && x4 + i < self.mi_cols {
                    let k = self.mi(y4 + j, x4 + i);
                    self.tx_types[k] = t as u8;
                }
            }
        }
    }

    /// `coeffs()`: devuelve `eob` y el tipo de transformada del plano.
    fn coeffs(&mut self, plane: usize, start_x: usize, start_y: usize, tx: usize) -> Result<(usize, usize), Error> {
        let x4 = start_x >> 2;
        let y4 = start_y >> 2;
        let w4 = usize::from(TX_WIDTH[tx]) >> 2;
        let h4 = usize::from(TX_HEIGHT[tx]) >> 2;
        let tx_sz_ctx = (usize::from(TX_SIZE_SQR[tx]) + usize::from(TX_SIZE_SQR_UP[tx]) + 1) >> 1;
        let ptype = usize::from(plane > 0);
        let seg_eob = if tx == TX_16X64 || tx == TX_64X16 { 512 } else { (usize::from(TX_WIDTH[tx]) * usize::from(TX_HEIGHT[tx])).min(1024) };
        self.quant[..seg_eob].fill(0);
        let mut eob = 0usize;
        let mut cul_level = 0u32;
        let mut dc_category = 0u8;
        let all_zero_ctx = self.all_zero_ctx(plane, tx, x4, y4, w4, h4);
        let all_zero = self.sd.symbol(&mut self.cdf.txb_skip[tx_sz_ctx][all_zero_ctx]) == 1;
        let mut plane_tx_type = DCT_DCT;
        if all_zero {
            if plane == 0 {
                self.set_tx_types(x4, y4, tx, DCT_DCT);
            }
        } else {
            if plane == 0 {
                self.read_tx_type(x4, y4, tx);
            }
            plane_tx_type = self.compute_tx_type(plane, tx, x4, y4);
            let class = tx_class(plane_tx_type);
            let scan = scan_for(tx, plane_tx_type);
            let multisize = (usize::from(TX_WIDTH_LOG2[tx]).min(5) + usize::from(TX_HEIGHT_LOG2[tx]).min(5)) - 4;
            let ctx = usize::from(class != TX_CLASS_2D);
            let c = &mut self.cdf;
            let eob_pt = 1 + match multisize {
                0 => self.sd.symbol(&mut c.eob_pt_16[ptype][ctx]),
                1 => self.sd.symbol(&mut c.eob_pt_32[ptype][ctx]),
                2 => self.sd.symbol(&mut c.eob_pt_64[ptype][ctx]),
                3 => self.sd.symbol(&mut c.eob_pt_128[ptype][ctx]),
                4 => self.sd.symbol(&mut c.eob_pt_256[ptype][ctx]),
                5 => self.sd.symbol(&mut c.eob_pt_512[ptype]),
                _ => self.sd.symbol(&mut c.eob_pt_1024[ptype]),
            };
            eob = if eob_pt < 2 { eob_pt } else { (1 << (eob_pt - 2)) + 1 };
            let eob_shift = eob_pt as isize - 3;
            if eob_shift >= 0 {
                if self.sd.symbol(&mut self.cdf.eob_extra[tx_sz_ctx][ptype][eob_pt - 3]) == 1 {
                    eob += 1 << eob_shift;
                }
                for i in 1..(eob_pt.saturating_sub(2)) {
                    let shift = eob_pt - 2 - 1 - i;
                    if self.sd.literal(1) == 1 {
                        eob += 1 << shift;
                    }
                }
            }
            let eob = eob.min(scan.len()).min(seg_eob);
            let adj = usize::from(ADJUSTED_TX_SIZE[tx]);
            let bwl = usize::from(TX_WIDTH_LOG2[adj]);
            let width = 1usize << bwl;
            let height = usize::from(TX_HEIGHT[adj]);
            for c in (0..eob).rev() {
                let pos = usize::from(scan[c]);
                let mut level;
                if c == eob - 1 {
                    let ctx = if c == 0 {
                        0
                    } else if c <= (height << bwl) / 8 {
                        1
                    } else if c <= (height << bwl) / 4 {
                        2
                    } else {
                        3
                    };
                    level = self.sd.symbol(&mut self.cdf.coeff_base_eob[tx_sz_ctx][ptype][ctx]) as i32 + 1;
                } else {
                    let ctx = self.coeff_base_ctx(tx, class, bwl, width, height, pos);
                    level = self.sd.symbol(&mut self.cdf.coeff_base[tx_sz_ctx][ptype][ctx]) as i32;
                }
                if level > NUM_BASE_LEVELS as i32 {
                    let ctx = self.coeff_br_ctx(class, bwl, height, pos);
                    for _ in 0..(COEFF_BASE_RANGE / (BR_CDF_SIZE - 1)) {
                        let br = self.sd.symbol(&mut self.cdf.coeff_br[tx_sz_ctx.min(TX_32X32)][ptype][ctx]);
                        level += br as i32;
                        if br < BR_CDF_SIZE - 1 {
                            break;
                        }
                    }
                }
                self.quant[pos] = level;
            }
            for c in 0..eob {
                let pos = usize::from(scan[c]);
                let sign = if self.quant[pos] != 0 {
                    if c == 0 {
                        let ctx = self.dc_sign_ctx(plane, x4, y4, w4, h4);
                        self.sd.symbol(&mut self.cdf.dc_sign[ptype][ctx]) == 1
                    } else {
                        self.sd.literal(1) == 1
                    }
                } else {
                    false
                };
                let mut q = self.quant[pos] as u32;
                if q > (NUM_BASE_LEVELS + COEFF_BASE_RANGE) as u32 {
                    let mut length = 0;
                    loop {
                        length += 1;
                        if self.sd.literal(1) == 1 {
                            break;
                        }
                        if length > 32 {
                            return Err(Error::Corrupt("golomb demasiado largo"));
                        }
                    }
                    let mut x: u64 = 1;
                    for _ in 0..(length - 1) {
                        x = (x << 1) | u64::from(self.sd.literal(1));
                    }
                    q = (x + (COEFF_BASE_RANGE + NUM_BASE_LEVELS) as u64).min(u64::from(u32::MAX)) as u32;
                }
                if pos == 0 && q > 0 {
                    dc_category = if sign { 1 } else { 2 };
                }
                q &= 0xFFFFF;
                cul_level += q;
                self.quant[pos] = if sign { -(q as i32) } else { q as i32 };
            }
            cul_level = cul_level.min(63);
            // `eob` acotado: los que pasen del recorrido no existen.
            return Ok((self.finish_coeffs(plane, x4, y4, w4, h4, cul_level, dc_category, eob), plane_tx_type));
        }
        Ok((self.finish_coeffs(plane, x4, y4, w4, h4, cul_level, dc_category, eob), plane_tx_type))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_coeffs(&mut self, plane: usize, x4: usize, y4: usize, w4: usize, h4: usize, cul: u32, dc: u8, eob: usize) -> usize {
        for i in 0..w4 {
            if let Some(v) = self.above_level[plane].get_mut(x4 + i) {
                *v = cul as u8;
            }
            if let Some(v) = self.above_dc[plane].get_mut(x4 + i) {
                *v = dc;
            }
        }
        for i in 0..h4 {
            if let Some(v) = self.left_level[plane].get_mut(y4 + i) {
                *v = cul as u8;
            }
            if let Some(v) = self.left_dc[plane].get_mut(y4 + i) {
                *v = dc;
            }
        }
        eob
    }

    fn all_zero_ctx(&self, plane: usize, tx: usize, x4: usize, y4: usize, w4: usize, h4: usize) -> usize {
        let (sx, sy) = self.sub(plane);
        let max_x4 = self.mi_cols >> sx;
        let max_y4 = self.mi_rows >> sy;
        let w = usize::from(TX_WIDTH[tx]);
        let h = usize::from(TX_HEIGHT[tx]);
        let bsize = self.plane_residual_size(self.b.mi_size, plane);
        let bw = block_width(bsize);
        let bh = block_height(bsize);
        if plane == 0 {
            let mut top = 0u8;
            let mut left = 0u8;
            for k in 0..w4 {
                if x4 + k < max_x4 {
                    top = top.max(self.above_level[plane][x4 + k]);
                }
            }
            for k in 0..h4 {
                if y4 + k < max_y4 {
                    left = left.max(self.left_level[plane][y4 + k]);
                }
            }
            if bw == w && bh == h {
                0
            } else if top == 0 && left == 0 {
                1
            } else if top == 0 || left == 0 {
                2 + usize::from(top.max(left) > 3)
            } else if top.max(left) <= 3 {
                4
            } else if top.min(left) <= 3 {
                5
            } else {
                6
            }
        } else {
            let mut above = 0u8;
            let mut left = 0u8;
            for i in 0..w4 {
                if x4 + i < max_x4 {
                    above |= self.above_level[plane][x4 + i] | self.above_dc[plane][x4 + i];
                }
            }
            for i in 0..h4 {
                if y4 + i < max_y4 {
                    left |= self.left_level[plane][y4 + i] | self.left_dc[plane][y4 + i];
                }
            }
            let mut ctx = usize::from(above != 0) + usize::from(left != 0) + 7;
            if bw * bh > w * h {
                ctx += 3;
            }
            ctx
        }
    }

    fn dc_sign_ctx(&self, plane: usize, x4: usize, y4: usize, w4: usize, h4: usize) -> usize {
        let (sx, sy) = self.sub(plane);
        let max_x4 = self.mi_cols >> sx;
        let max_y4 = self.mi_rows >> sy;
        let mut s = 0i32;
        for k in 0..w4 {
            if x4 + k < max_x4 {
                match self.above_dc[plane][x4 + k] {
                    1 => s -= 1,
                    2 => s += 1,
                    _ => {}
                }
            }
        }
        for k in 0..h4 {
            if y4 + k < max_y4 {
                match self.left_dc[plane][y4 + k] {
                    1 => s -= 1,
                    2 => s += 1,
                    _ => {}
                }
            }
        }
        if s < 0 {
            1
        } else if s > 0 {
            2
        } else {
            0
        }
    }

    fn coeff_base_ctx(&self, tx: usize, class: usize, bwl: usize, width: usize, height: usize, pos: usize) -> usize {
        let row = pos >> bwl;
        let col = pos - (row << bwl);
        let mut mag = 0i32;
        for idx in 0..SIG_REF_DIFF_OFFSET_NUM {
            let rr = row + usize::from(SIG_REF_DIFF_OFFSET[class][idx][0]);
            let cc = col + usize::from(SIG_REF_DIFF_OFFSET[class][idx][1]);
            if rr < height && cc < width {
                mag += self.quant[(rr << bwl) + cc].abs().min(3);
            }
        }
        let ctx = ((mag + 1) >> 1).min(4) as usize;
        if class == TX_CLASS_2D {
            if row == 0 && col == 0 {
                return 0;
            }
            return ctx + usize::from(COEFF_BASE_CTX_OFFSET[tx][row.min(4)][col.min(4)]);
        }
        let idx = if class == TX_CLASS_VERT { row } else { col };
        ctx + usize::from(COEFF_BASE_POS_CTX_OFFSET[idx.min(2)])
    }

    fn coeff_br_ctx(&self, class: usize, bwl: usize, height: usize, pos: usize) -> usize {
        let row = pos >> bwl;
        let col = pos - (row << bwl);
        let txw = 1usize << bwl;
        let mut mag = 0i32;
        for idx in 0..3 {
            let rr = row + usize::from(MAG_REF_OFFSET_WITH_TX_CLASS[class][idx][0]);
            let cc = col + usize::from(MAG_REF_OFFSET_WITH_TX_CLASS[class][idx][1]);
            if rr < height && cc < txw {
                mag += self.quant[rr * txw + cc].min((COEFF_BASE_RANGE + NUM_BASE_LEVELS + 1) as i32);
            }
        }
        let mag = ((mag + 1) >> 1).min(6) as usize;
        if pos == 0 {
            mag
        } else if class == TX_CLASS_2D {
            if row < 2 && col < 2 { mag + 7 } else { mag + 14 }
        } else if class == TX_CLASS_HORIZ {
            if col == 0 { mag + 7 } else { mag + 14 }
        } else if row == 0 {
            mag + 7
        } else {
            mag + 14
        }
    }

    fn dc_q(&self, b: i32) -> i64 {
        i64::from(DC_QLOOKUP[((self.bit_depth - 8) >> 1) as usize][b.clamp(0, 255) as usize])
    }

    fn ac_q(&self, b: i32) -> i64 {
        i64::from(AC_QLOOKUP[((self.bit_depth - 8) >> 1) as usize][b.clamp(0, 255) as usize])
    }

    /// Descuantificacion, transformada inversa y suma a la prediccion.
    fn reconstruct(&mut self, plane: usize, x: usize, y: usize, tx: usize, tx_type: usize) {
        let dq_denom: i64 = match tx {
            TX_32X32 | TX_16X32 | TX_32X16 | TX_16X64 | TX_64X16 => 2,
            TX_64X64 | TX_32X64 | TX_64X32 => 4,
            _ => 1,
        };
        let log2w = usize::from(TX_WIDTH_LOG2[tx]);
        let log2h = usize::from(TX_HEIGHT_LOG2[tx]);
        let w = 1usize << log2w;
        let h = 1usize << log2h;
        let tw = w.min(32);
        let th = h.min(32);
        let flip_ud = matches!(tx_type, FLIPADST_DCT | FLIPADST_ADST | V_FLIPADST | FLIPADST_FLIPADST);
        let flip_lr = matches!(tx_type, DCT_FLIPADST | ADST_FLIPADST | H_FLIPADST | FLIPADST_FLIPADST);
        let qindex = self.h.qindex(self.b.segment_id, self.current_q_index);
        let (dc_delta, ac_delta) = match plane {
            0 => (self.h.delta_q_y_dc, 0),
            1 => (self.h.delta_q_u_dc, self.h.delta_q_u_ac),
            _ => (self.h.delta_q_v_dc, self.h.delta_q_v_ac),
        };
        let dc_quant = self.dc_q(qindex + dc_delta);
        let ac_quant = self.ac_q(qindex + ac_delta);
        let bd = self.bit_depth;
        let lim = 1i64 << (7 + bd);
        // Matriz de cuantizacion (7.12.3): solo para tipos por debajo de IDTX.
        let level = self.h.seg_qm_level[plane][self.b.segment_id] as usize;
        let qm = (self.h.using_qmatrix && tx_type < IDTX && level < 15).then(|| {
            let m = match level {
                0..5 => &QUANTIZER_MATRIX_0[level],
                5..10 => &QUANTIZER_MATRIX_1[level - 5],
                _ => &QUANTIZER_MATRIX_2[level - 10],
            };
            &m[usize::from(plane > 0)][usize::from(QM_OFFSET[tx])..]
        });
        // Solo hay coeficientes en las primeras filas: las demas no se transforman.
        let mut rows = 0;
        let mut coefs = std::mem::take(&mut self.coefs);
        coefs[..w * h].fill(0);
        for i in 0..th {
            for j in 0..tw {
                let v = self.quant[i * tw + j];
                if v == 0 {
                    continue;
                }
                rows = i + 1;
                let mut q = if i == 0 && j == 0 { dc_quant } else { ac_quant };
                if let Some(m) = qm {
                    q = (q * i64::from(m[i * tw + j]) + 16) >> 5;
                }
                let dq = i64::from(v) * q;
                let mag = (dq.abs() & 0xFFFFFF) / dq_denom;
                let dq2 = if dq < 0 { -mag } else { mag };
                coefs[i * w + j] = dq2.clamp(-lim, lim - 1) as i32;
            }
        }
        transform::inverse_2d(&mut coefs[..w * h], tx, tx_type, self.b.lossless, bd, rows);
        let max = (1i32 << bd) - 1;
        let p = &mut self.cur[plane];
        for (i, res) in coefs[..w * h].chunks_exact(w).enumerate() {
            let yy = if flip_ud { h - i - 1 } else { i };
            let at = p.at(x, y + yy);
            let row = &mut p.data[at..at + w];
            let add = |(d, &r): (&mut u16, &i32)| *d = (i32::from(*d) + r).clamp(0, max) as u16;
            if flip_lr {
                row.iter_mut().rev().zip(res).for_each(add);
            } else {
                row.iter_mut().zip(res).for_each(add);
            }
        }
        self.coefs = coefs;
    }
}
