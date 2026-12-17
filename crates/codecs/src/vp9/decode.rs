//! Decodificacion de teselas de VP9 (6.4, 6.5, 9.3): particiones, informacion de modo,
//! prediccion de vectores, coeficientes y reconstruccion.

use super::bits::BoolDecoder;
use super::frame::Frame;
use super::lf::LoopFilter;
use super::probs::{self, Counts, Probs};
use super::recon;
use super::tables as t;
use super::*;

pub const BLOCK_8X8: u8 = 3;
pub const BLOCK_64X64: u8 = 12;
const BLOCK_INVALID: u8 = 14;
pub const NEARESTMV: u8 = 10;
pub const NEARMV: u8 = 11;
pub const ZEROMV: u8 = 12;
pub const NEWMV: u8 = 13;
const PARTITION_NONE: usize = 0;
const PARTITION_HORZ: usize = 1;
const PARTITION_VERT: usize = 2;
const PARTITION_SPLIT: usize = 3;
const MV_BORDER: i32 = 128;
const BORDERINPIXELS: i32 = 160;
const INTERP_EXTEND: i32 = 4;
const COMPANDED_MVREF_THRESH: i32 = 8;

pub type Mv = [i16; 2];

/// Informacion de un bloque de 8x8 (los arrays por posicion de la seccion 6.4.4).
#[derive(Clone, Copy)]
pub struct MiInfo {
    pub size: u8,
    pub skip: bool,
    pub tx_size: u8,
    pub y_mode: u8,
    pub sub_modes: [u8; 4],
    pub seg_id: u8,
    pub ref_frame: [i8; 2],
    pub interp_filter: u8,
    /// `[lista][subbloque]`; el subbloque 3 es el vector del bloque entero.
    pub mv: [[Mv; 4]; 2],
}

impl Default for MiInfo {
    fn default() -> MiInfo {
        MiInfo {
            size: 0,
            skip: false,
            tx_size: 0,
            y_mode: 0,
            sub_modes: [0; 4],
            seg_id: 0,
            ref_frame: [INTRA_FRAME, NONE_FRAME],
            interp_filter: 0,
            mv: [[[0; 2]; 4]; 2],
        }
    }
}

/// Bloque en curso.
#[derive(Clone, Copy, Default)]
struct Block {
    mi_row: usize,
    mi_col: usize,
    size: u8,
    avail_u: bool,
    avail_l: bool,
    skip: bool,
    tx_size: u8,
    is_inter: bool,
    y_mode: u8,
    sub_modes: [u8; 4],
    uv_mode: u8,
    seg_id: u8,
    ref_frame: [i8; 2],
    interp_filter: u8,
    block_mvs: [[Mv; 4]; 2],
    left_ref: [i8; 2],
    above_ref: [i8; 2],
    left_intra: bool,
    above_intra: bool,
    left_single: bool,
    above_single: bool,
}

/// Todo lo de un fotograma que leen las teselas.
pub(crate) struct FrameCtx<'a> {
    h: &'a Header,
    probs: &'a Probs,
    persist: &'a Persist,
    mi_rows: usize,
    mi_cols: usize,
    refs: [Option<Arc<Frame>>; 3],
    use_prev_mvs: bool,
    prev_mvs: &'a [MiInfo],
    prev_seg: &'a [u8],
    seg_q: [[i32; 4]; 8],
}

struct Tile<'a, 'b> {
    f: &'b FrameCtx<'a>,
    d: BoolDecoder<'b>,
    counts: &'b mut Counts,
    mi: &'b mut [MiInfo],
    frame: &'b mut Frame,
    col_start: usize,
    col_end: usize,
    above_nonzero: &'b mut [Vec<u8>; 3],
    left_nonzero: [[u8; 16]; 3],
    above_partition: &'b mut [u8],
    left_partition: [u8; 8],
    above_seg_pred: &'b mut [u8],
    left_seg_pred: [u8; 8],
    coef: [i32; 1024],
    token_cache: [u8; 1024],
    eob_total: u32,
    scratch: recon::Scratch,
    comp: Vec<u8>,
}

fn tile_offset(i: usize, mis: usize, log2: u32) -> usize {
    let sbs = (mis + 7) >> 3;
    let offset = ((i * sbs) >> log2) << 3;
    offset.min(mis)
}

/// Decodifica todas las teselas y devuelve la informacion de modo del fotograma.
/// `mi` se rellena con la informacion de modo del fotograma (se reutiliza su memoria).
/// Con `lf`, ademas aplica el filtro de bucle a cada fila de superbloques en cuanto puede.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_tiles(
    dec: &Decoder,
    h: &Header,
    data: &[u8],
    frame: &mut Frame,
    counts: &mut Counts,
    mi: &mut Vec<MiInfo>,
    mut lf: Option<&mut LoopFilter>,
) -> Result<(), Error> {
    let mi_cols = (h.width + 7) >> 3;
    let mi_rows = (h.height + 7) >> 3;
    let sb_cols = (mi_cols + 7) >> 3;
    let mut refs: [Option<Arc<Frame>>; 3] = [None, None, None];
    if !h.intra {
        for i in 0..3 {
            refs[i] = dec.refs[h.ref_frame_idx[i]].as_ref().filter(|r| scale_valid(h.width, h.height, r.frame.width, r.frame.height)).map(|r| r.frame.clone());
        }
    }
    let use_prev_mvs = !h.error_resilient && !h.intra && dec.last_show_frame && dec.prev_mi.len() == mi_rows * mi_cols;
    let mut seg_q = [[0i32; 4]; 8];
    for (s, q) in seg_q.iter_mut().enumerate() {
        let mut qi = h.base_q_idx;
        if h.seg_enabled && dec.persist.feature_enabled[s][SEG_LVL_ALT_Q] {
            let data = dec.persist.feature_data[s][SEG_LVL_ALT_Q];
            qi = if dec.persist.seg_abs_delta { data } else { h.base_q_idx + data };
            qi = qi.clamp(0, 255);
        }
        let dc = |b: i32| i32::from(t::DC_QLOOKUP[b.clamp(0, 255) as usize]);
        let ac = |b: i32| i32::from(t::AC_QLOOKUP[b.clamp(0, 255) as usize]);
        *q = [dc(qi + h.delta_q_y_dc), ac(qi), dc(qi + h.delta_q_uv_dc), ac(qi + h.delta_q_uv_ac)];
    }
    let fctx = FrameCtx {
        h,
        probs: &dec.probs,
        persist: &dec.persist,
        mi_rows,
        mi_cols,
        refs,
        use_prev_mvs,
        prev_mvs: &dec.prev_mi,
        prev_seg: &dec.prev_segment_ids,
        seg_q,
    };
    mi.clear();
    mi.resize(mi_rows * mi_cols, MiInfo::default());
    let mut above_nonzero: [Vec<u8>; 3] = [vec![0; sb_cols * 16 + 16], vec![0; sb_cols * 16 + 16], vec![0; sb_cols * 16 + 16]];
    let mut above_partition = vec![0u8; sb_cols * 8 + 8];
    let mut above_seg_pred = vec![0u8; mi_cols + 8];
    let tile_cols = 1usize << h.tile_cols_log2;
    let tile_rows = 1usize << h.tile_rows_log2;
    let mut pos = 0usize;
    // Con el filtro de bucle, cada fila de superbloques se filtra en cuanto la siguiente esta
    // decodificada (la prediccion intra de esa siguiente lee la ultima fila sin filtrar): asi las
    // muestras siguen en la cache. Por eso se decodifican las teselas de una fila de teselas
    // de fila en fila de superbloques, cada una con su decodificador booleano.
    let mut filtered = 0usize;
    for tile_row in 0..tile_rows {
        let row_start = tile_offset(tile_row, mi_rows, h.tile_rows_log2);
        let row_end = tile_offset(tile_row + 1, mi_rows, h.tile_rows_log2);
        let mut decoders = Vec::with_capacity(tile_cols);
        for tile_col in 0..tile_cols {
            let last = tile_row == tile_rows - 1 && tile_col == tile_cols - 1;
            let size = if last {
                data.len() - pos
            } else {
                let b = data.get(pos..pos + 4).ok_or(Error::Invalid("tamano de tesela"))?;
                pos += 4;
                u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
            };
            let end = pos.checked_add(size).filter(|&e| e <= data.len()).ok_or(Error::Invalid("tesela truncada"))?;
            let col_start = tile_offset(tile_col, mi_cols, h.tile_cols_log2);
            let col_end = tile_offset(tile_col + 1, mi_cols, h.tile_cols_log2);
            let d = BoolDecoder::new(&data[pos..end]).ok_or(Error::Invalid("tesela vacia"))?;
            decoders.push(Some((d, col_start, col_end)));
            pos = end;
        }
        let Some(Some((d, _, _))) = decoders.first().cloned() else { continue };
        let mut tile = Tile {
            f: &fctx,
            d,
            counts: &mut *counts,
            mi: mi.as_mut_slice(),
            frame: &mut *frame,
            col_start: 0,
            col_end: 0,
            above_nonzero: &mut above_nonzero,
            left_nonzero: [[0; 16]; 3],
            above_partition: &mut above_partition,
            left_partition: [0; 8],
            above_seg_pred: &mut above_seg_pred,
            left_seg_pred: [0; 8],
            coef: [0; 1024],
            token_cache: [0; 1024],
            eob_total: 0,
            scratch: recon::Scratch::new(),
            comp: vec![0; 64 * 64],
        };
        let mut r = row_start;
        while r < row_end {
            for slot in decoders.iter_mut() {
                let Some((d, col_start, col_end)) = slot.take() else { continue };
                tile.d = d;
                tile.col_start = col_start;
                tile.col_end = col_end;
                tile.left_nonzero = [[0; 16]; 3];
                tile.left_partition = [0; 8];
                tile.left_seg_pred = [0; 8];
                let mut c = col_start;
                while c < col_end {
                    tile.decode_partition(r, c, BLOCK_64X64, 0)?;
                    c += 8;
                }
                *slot = Some((tile.d.clone(), col_start, col_end));
            }
            if let Some(lf) = lf.as_deref_mut()
                && r >= 8
            {
                lf.filter_row(tile.mi, tile.frame, r - 8);
                filtered = r;
            }
            r += 8;
        }
    }
    if let Some(lf) = lf {
        let mut r = filtered;
        while r < mi_rows {
            lf.filter_row(mi, frame, r);
            r += 8;
        }
    }
    Ok(())
}

impl Tile<'_, '_> {
    fn decode_partition(&mut self, r: usize, c: usize, bsize: u8, depth: u32) -> Result<(), Error> {
        let f = self.f;
        if r >= f.mi_rows || c >= f.mi_cols || depth > 4 {
            return Ok(());
        }
        let bs = usize::from(bsize);
        let num8x8 = usize::from(t::NUM_8X8_WIDE[bs]);
        let half = num8x8 >> 1;
        let has_rows = (r + half) < f.mi_rows;
        let has_cols = (c + half) < f.mi_cols;
        // Contexto de particion (9.3.2).
        let bsl = usize::from(t::MI_WIDTH_LOG2[bs]);
        let boffset = usize::from(t::MI_WIDTH_LOG2[BLOCK_64X64 as usize]) - bsl;
        let (mut above, mut left) = (0u8, 0u8);
        for i in 0..num8x8 {
            above |= self.above_partition[c + i];
            left |= self.left_partition[(r + i) & 7];
        }
        let above = u8::from(above & (1 << boffset) != 0);
        let left = u8::from(left & (1 << boffset) != 0);
        let ctx = bsl * 4 + usize::from(left) * 2 + usize::from(above);
        let probs: &[u8; 3] = if f.h.intra { t::KF_PARTITION_PROBS[ctx * 3..ctx * 3 + 3].try_into().unwrap_or(&[128; 3]) } else { &f.probs.partition[ctx] };
        let partition = if has_rows && has_cols {
            self.d.tree(&probs::PARTITION_TREE, |n| probs[n])
        } else if has_cols {
            if self.d.read(probs[1]) { PARTITION_SPLIT } else { PARTITION_HORZ }
        } else if has_rows {
            if self.d.read(probs[2]) { PARTITION_SPLIT } else { PARTITION_VERT }
        } else {
            PARTITION_SPLIT
        };
        self.counts.partition[ctx][partition] += 1;
        let subsize = t::SUBSIZE_LOOKUP[partition * 13 + bs];
        if subsize == BLOCK_INVALID {
            return Err(Error::Invalid("particion"));
        }
        if subsize < BLOCK_8X8 || partition == PARTITION_NONE {
            self.decode_block(r, c, subsize)?;
        } else if partition == PARTITION_HORZ {
            self.decode_block(r, c, subsize)?;
            if has_rows {
                self.decode_block(r + half, c, subsize)?;
            }
        } else if partition == PARTITION_VERT {
            self.decode_block(r, c, subsize)?;
            if has_cols {
                self.decode_block(r, c + half, subsize)?;
            }
        } else {
            self.decode_partition(r, c, subsize, depth + 1)?;
            self.decode_partition(r, c + half, subsize, depth + 1)?;
            self.decode_partition(r + half, c, subsize, depth + 1)?;
            self.decode_partition(r + half, c + half, subsize, depth + 1)?;
        }
        if bsize == BLOCK_8X8 || partition != PARTITION_SPLIT {
            let ss = usize::from(subsize);
            for i in 0..num8x8 {
                self.above_partition[c + i] = 15 >> t::B_WIDTH_LOG2[ss];
                self.left_partition[(r + i) & 7] = 15 >> t::B_HEIGHT_LOG2[ss];
            }
        }
        Ok(())
    }

    fn mi_at(&self, r: usize, c: usize) -> &MiInfo {
        &self.mi[r * self.f.mi_cols + c]
    }

    fn seg_feature_active(&self, seg: u8, feature: usize) -> bool {
        self.f.h.seg_enabled && self.f.persist.feature_enabled[usize::from(seg)][feature]
    }

    fn decode_block(&mut self, r: usize, c: usize, size: u8) -> Result<(), Error> {
        let mut b = Block { mi_row: r, mi_col: c, size, avail_u: r > 0, avail_l: c > self.col_start, ..Block::default() };
        if self.f.h.intra {
            self.intra_frame_mode_info(&mut b);
        } else {
            self.inter_frame_mode_info(&mut b)?;
        }
        self.eob_total = 0;
        self.residual(&mut b)?;
        if b.is_inter && size >= BLOCK_8X8 && self.eob_total == 0 {
            b.skip = true;
        }
        let f = self.f;
        let bh = usize::from(t::NUM_8X8_HIGH[usize::from(size)]);
        let bw = usize::from(t::NUM_8X8_WIDE[usize::from(size)]);
        let info = MiInfo {
            size,
            skip: b.skip,
            tx_size: b.tx_size,
            y_mode: b.y_mode,
            sub_modes: b.sub_modes,
            seg_id: b.seg_id,
            ref_frame: b.ref_frame,
            interp_filter: b.interp_filter,
            mv: if b.is_inter { b.block_mvs } else { [[[0; 2]; 4]; 2] },
        };
        for y in 0..bh.min(f.mi_rows - r) {
            for x in 0..bw.min(f.mi_cols - c) {
                self.mi[(r + y) * f.mi_cols + c + x] = info;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Informacion de modo

    fn read_skip(&mut self, b: &mut Block) {
        if self.seg_feature_active(b.seg_id, SEG_LVL_SKIP) {
            b.skip = true;
        } else {
            let mut ctx = 0;
            if b.avail_u {
                ctx += usize::from(self.mi_at(b.mi_row - 1, b.mi_col).skip);
            }
            if b.avail_l {
                ctx += usize::from(self.mi_at(b.mi_row, b.mi_col - 1).skip);
            }
            b.skip = self.d.read(self.f.probs.skip[ctx]);
            self.counts.skip[ctx][usize::from(b.skip)] += 1;
        }
    }

    fn read_tx_size(&mut self, b: &mut Block, allow_select: bool) {
        let max_tx = t::MAX_TXSIZE_LOOKUP[usize::from(b.size)];
        let tx_mode = self.f.h.tx_mode;
        if allow_select && tx_mode == TX_MODE_SELECT && b.size >= BLOCK_8X8 {
            let mut above = max_tx;
            let mut left = max_tx;
            if b.avail_u {
                let m = self.mi_at(b.mi_row - 1, b.mi_col);
                if !m.skip {
                    above = m.tx_size;
                }
            }
            if b.avail_l {
                let m = self.mi_at(b.mi_row, b.mi_col - 1);
                if !m.skip {
                    left = m.tx_size;
                }
            }
            if !b.avail_l {
                left = above;
            }
            if !b.avail_u {
                above = left;
            }
            let ctx = usize::from(above + left > max_tx);
            let p = self.f.probs;
            b.tx_size = match max_tx {
                3 => {
                    let v = self.d.tree(&probs::TX_SIZE_32_TREE, |n| p.tx32[ctx][n]);
                    self.counts.tx32[ctx][v] += 1;
                    v as u8
                }
                2 => {
                    let v = self.d.tree(&probs::TX_SIZE_16_TREE, |n| p.tx16[ctx][n]);
                    self.counts.tx16[ctx][v] += 1;
                    v as u8
                }
                _ => {
                    let v = self.d.tree(&probs::TX_SIZE_8_TREE, |n| p.tx8[ctx][n]);
                    self.counts.tx8[ctx][v] += 1;
                    v as u8
                }
            };
        } else {
            b.tx_size = max_tx.min(t::TX_MODE_TO_BIGGEST_TX_SIZE[tx_mode]);
        }
    }

    fn intra_frame_mode_info(&mut self, b: &mut Block) {
        b.seg_id = if self.f.h.seg_enabled && self.f.h.seg_update_map {
            let p = self.f.h.seg_tree_probs;
            self.d.tree(&probs::SEGMENT_TREE, |n| p[n]) as u8
        } else {
            0
        };
        self.read_skip(b);
        self.read_tx_size(b, true);
        b.ref_frame = [INTRA_FRAME, NONE_FRAME];
        b.is_inter = false;
        let kf =
            |above: u8, left: u8| -> [u8; 9] { t::KF_Y_MODE_PROBS[(usize::from(above) * 10 + usize::from(left)) * 9..][..9].try_into().unwrap_or([128; 9]) };
        if b.size >= BLOCK_8X8 {
            let above = if b.avail_u { self.mi_at(b.mi_row - 1, b.mi_col).sub_modes[2] } else { recon::DC_PRED };
            let left = if b.avail_l { self.mi_at(b.mi_row, b.mi_col - 1).sub_modes[1] } else { recon::DC_PRED };
            let p = kf(above, left);
            let m = self.d.tree(&probs::INTRA_MODE_TREE, |n| p[n]) as u8;
            b.y_mode = m;
            b.sub_modes = [m; 4];
        } else {
            let w = usize::from(t::NUM_4X4_WIDE[usize::from(b.size)]);
            let hh = usize::from(t::NUM_4X4_HIGH[usize::from(b.size)]);
            let mut m = 0;
            for idy in (0..2).step_by(hh) {
                for idx in (0..2).step_by(w) {
                    let above = if idy > 0 {
                        b.sub_modes[idx]
                    } else if b.avail_u {
                        self.mi_at(b.mi_row - 1, b.mi_col).sub_modes[2 + idx]
                    } else {
                        recon::DC_PRED
                    };
                    let left = if idx > 0 {
                        b.sub_modes[idy * 2]
                    } else if b.avail_l {
                        self.mi_at(b.mi_row, b.mi_col - 1).sub_modes[1 + idy * 2]
                    } else {
                        recon::DC_PRED
                    };
                    let p = kf(above, left);
                    m = self.d.tree(&probs::INTRA_MODE_TREE, |n| p[n]) as u8;
                    for y2 in 0..hh {
                        for x2 in 0..w {
                            b.sub_modes[(idy + y2) * 2 + idx + x2] = m;
                        }
                    }
                }
            }
            b.y_mode = m;
        }
        let p: [u8; 9] = t::KF_UV_MODE_PROBS[usize::from(b.y_mode) * 9..][..9].try_into().unwrap_or([128; 9]);
        b.uv_mode = self.d.tree(&probs::INTRA_MODE_TREE, |n| p[n]) as u8;
    }

    fn inter_frame_mode_info(&mut self, b: &mut Block) -> Result<(), Error> {
        let (r, c) = (b.mi_row, b.mi_col);
        if b.avail_l {
            let m = *self.mi_at(r, c - 1);
            b.left_ref = m.ref_frame;
        } else {
            b.left_ref = [INTRA_FRAME, NONE_FRAME];
        }
        if b.avail_u {
            let m = *self.mi_at(r - 1, c);
            b.above_ref = m.ref_frame;
        } else {
            b.above_ref = [INTRA_FRAME, NONE_FRAME];
        }
        b.left_intra = b.left_ref[0] <= INTRA_FRAME;
        b.above_intra = b.above_ref[0] <= INTRA_FRAME;
        b.left_single = b.left_ref[1] <= NONE_FRAME;
        b.above_single = b.above_ref[1] <= NONE_FRAME;
        self.inter_segment_id(b);
        self.read_skip(b);
        // is_inter
        if self.seg_feature_active(b.seg_id, SEG_LVL_REF_FRAME) {
            b.is_inter = self.f.persist.feature_data[usize::from(b.seg_id)][SEG_LVL_REF_FRAME] != i32::from(INTRA_FRAME);
        } else {
            let ctx = if b.avail_u && b.avail_l {
                if b.left_intra && b.above_intra { 3 } else { usize::from(b.left_intra || b.above_intra) }
            } else if b.avail_u || b.avail_l {
                2 * usize::from(if b.avail_u { b.above_intra } else { b.left_intra })
            } else {
                0
            };
            b.is_inter = self.d.read(self.f.probs.is_inter[ctx]);
            self.counts.is_inter[ctx][usize::from(b.is_inter)] += 1;
        }
        self.read_tx_size(b, !b.skip || !b.is_inter);
        if b.is_inter {
            self.inter_block_mode_info(b)
        } else {
            self.intra_block_mode_info(b);
            Ok(())
        }
    }

    fn inter_segment_id(&mut self, b: &mut Block) {
        let f = self.f;
        if !f.h.seg_enabled {
            b.seg_id = 0;
            return;
        }
        let bw = usize::from(t::NUM_8X8_WIDE[usize::from(b.size)]);
        let bh = usize::from(t::NUM_8X8_HIGH[usize::from(b.size)]);
        let xmis = (f.mi_cols - b.mi_col).min(bw);
        let ymis = (f.mi_rows - b.mi_row).min(bh);
        let mut predicted = 7u8;
        for y in 0..ymis {
            for x in 0..xmis {
                let v = f.prev_seg.get((b.mi_row + y) * f.mi_cols + b.mi_col + x).copied().unwrap_or(0);
                predicted = predicted.min(v);
            }
        }
        if !f.h.seg_update_map {
            b.seg_id = predicted;
            return;
        }
        let tree_probs = f.h.seg_tree_probs;
        if f.h.seg_temporal_update {
            let ctx = usize::from(self.left_seg_pred[b.mi_row & 7]) + usize::from(self.above_seg_pred[b.mi_col]);
            let pred_flag = self.d.read(f.h.seg_pred_probs[ctx.min(2)]);
            b.seg_id = if pred_flag { predicted } else { self.d.tree(&probs::SEGMENT_TREE, |n| tree_probs[n]) as u8 };
            for i in 0..bw {
                if b.mi_col + i < self.above_seg_pred.len() {
                    self.above_seg_pred[b.mi_col + i] = u8::from(pred_flag);
                }
            }
            for i in 0..bh {
                self.left_seg_pred[(b.mi_row + i) & 7] = u8::from(pred_flag);
            }
        } else {
            b.seg_id = self.d.tree(&probs::SEGMENT_TREE, |n| tree_probs[n]) as u8;
        }
    }

    fn intra_block_mode_info(&mut self, b: &mut Block) {
        b.ref_frame = [INTRA_FRAME, NONE_FRAME];
        let p = self.f.probs;
        if b.size >= BLOCK_8X8 {
            let ctx = usize::from(t::SIZE_GROUP[usize::from(b.size)]);
            let m = self.d.tree(&probs::INTRA_MODE_TREE, |n| p.y_mode[ctx][n]) as u8;
            self.counts.intra_mode[ctx][usize::from(m)] += 1;
            b.y_mode = m;
            b.sub_modes = [m; 4];
        } else {
            let w = usize::from(t::NUM_4X4_WIDE[usize::from(b.size)]);
            let hh = usize::from(t::NUM_4X4_HIGH[usize::from(b.size)]);
            let mut m = 0;
            for idy in (0..2).step_by(hh) {
                for idx in (0..2).step_by(w) {
                    m = self.d.tree(&probs::INTRA_MODE_TREE, |n| p.y_mode[0][n]) as u8;
                    self.counts.intra_mode[0][usize::from(m)] += 1;
                    for y2 in 0..hh {
                        for x2 in 0..w {
                            b.sub_modes[(idy + y2) * 2 + idx + x2] = m;
                        }
                    }
                }
            }
            b.y_mode = m;
        }
        let ym = usize::from(b.y_mode);
        b.uv_mode = self.d.tree(&probs::INTRA_MODE_TREE, |n| p.uv_mode[ym][n]) as u8;
        self.counts.uv_mode[ym][usize::from(b.uv_mode)] += 1;
    }

    fn inter_block_mode_info(&mut self, b: &mut Block) -> Result<(), Error> {
        self.read_ref_frames(b);
        for i in 0..2 {
            if b.ref_frame[i] > INTRA_FRAME && self.f.refs[(b.ref_frame[i] - 1) as usize].is_none() {
                return Err(Error::Invalid("referencia inexistente"));
            }
        }
        let mut nearest = [[0i16; 2]; 2];
        let mut near = [[0i16; 2]; 2];
        let mut best = [[0i16; 2]; 2];
        let mut mode_context = [0usize; 4];
        for j in 0..2 {
            if b.ref_frame[j] > INTRA_FRAME {
                let (list, ctx) = self.find_mv_refs(b, b.ref_frame[j], -1);
                mode_context[b.ref_frame[j] as usize] = ctx;
                let l = self.find_best_ref_mvs(b, list);
                nearest[j] = l[0];
                near[j] = l[1];
                best[j] = l[0];
            }
        }
        let is_compound = b.ref_frame[1] > INTRA_FRAME;
        let p = self.f.probs;
        let ctx = mode_context[b.ref_frame[0].max(0) as usize];
        if self.seg_feature_active(b.seg_id, SEG_LVL_SKIP) {
            b.y_mode = ZEROMV;
        } else if b.size >= BLOCK_8X8 {
            let m = self.d.tree(&probs::INTER_MODE_TREE, |n| p.inter_mode[ctx][n]);
            self.counts.inter_mode[ctx][m] += 1;
            b.y_mode = NEARESTMV + m as u8;
        }
        b.interp_filter = if self.f.h.interp_filter == SWITCHABLE {
            let left = if b.avail_l && b.left_ref[0] > INTRA_FRAME { self.mi_at(b.mi_row, b.mi_col - 1).interp_filter } else { 3 };
            let above = if b.avail_u && b.above_ref[0] > INTRA_FRAME { self.mi_at(b.mi_row - 1, b.mi_col).interp_filter } else { 3 };
            let fctx = if left == above {
                left
            } else if left == 3 && above != 3 {
                above
            } else if left != 3 && above == 3 {
                left
            } else {
                3
            } as usize;
            let v = self.d.tree(&probs::INTERP_FILTER_TREE, |n| p.interp_filter[fctx][n]);
            self.counts.interp_filter[fctx][v] += 1;
            v as u8
        } else {
            self.f.h.interp_filter
        };
        let nlists = 1 + usize::from(is_compound);
        if b.size < BLOCK_8X8 {
            let w = usize::from(t::NUM_4X4_WIDE[usize::from(b.size)]);
            let hh = usize::from(t::NUM_4X4_HIGH[usize::from(b.size)]);
            for idy in (0..2).step_by(hh) {
                for idx in (0..2).step_by(w) {
                    let m = self.d.tree(&probs::INTER_MODE_TREE, |n| p.inter_mode[ctx][n]);
                    self.counts.inter_mode[ctx][m] += 1;
                    b.y_mode = NEARESTMV + m as u8;
                    let block = idy * 2 + idx;
                    if b.y_mode == NEARESTMV || b.y_mode == NEARMV {
                        for j in 0..nlists {
                            let (ne, na) = self.append_sub8x8_mvs(b, block, j);
                            nearest[j] = ne;
                            near[j] = na;
                        }
                    }
                    let mv = self.assign_mv(b, nlists, &nearest, &near, &best);
                    for y2 in 0..hh {
                        for x2 in 0..w {
                            let blk = (idy + y2) * 2 + idx + x2;
                            for (l, v) in mv.iter().enumerate().take(nlists) {
                                b.block_mvs[l][blk] = *v;
                            }
                        }
                    }
                }
            }
        } else {
            let mv = self.assign_mv(b, nlists, &nearest, &near, &best);
            for (l, v) in mv.iter().enumerate().take(nlists) {
                b.block_mvs[l] = [*v; 4];
            }
        }
        Ok(())
    }

    fn read_ref_frames(&mut self, b: &mut Block) {
        let f = self.f;
        if self.seg_feature_active(b.seg_id, SEG_LVL_REF_FRAME) {
            b.ref_frame = [f.persist.feature_data[usize::from(b.seg_id)][SEG_LVL_REF_FRAME].clamp(0, 3) as i8, NONE_FRAME];
            return;
        }
        let p = f.probs;
        let comp_mode = if f.h.reference_mode == REFERENCE_MODE_SELECT {
            let ctx = self.comp_mode_ctx(b);
            let v = self.d.read(p.comp_mode[ctx]);
            self.counts.comp_mode[ctx][usize::from(v)] += 1;
            if v { COMPOUND_REFERENCE } else { SINGLE_REFERENCE }
        } else {
            f.h.reference_mode
        };
        if comp_mode == COMPOUND_REFERENCE {
            let idx = usize::from(f.persist.ref_frame_sign_bias[f.h.comp_fixed_ref as usize]);
            let ctx = self.comp_ref_ctx(b);
            let v = self.d.read(p.comp_ref[ctx]);
            self.counts.comp_ref[ctx][usize::from(v)] += 1;
            b.ref_frame[idx] = f.h.comp_fixed_ref;
            b.ref_frame[1 - idx] = f.h.comp_var_ref[usize::from(v)];
        } else {
            let ctx1 = self.single_ref_p1_ctx(b);
            let p1 = self.d.read(p.single_ref[ctx1][0]);
            self.counts.single_ref[ctx1][0][usize::from(p1)] += 1;
            b.ref_frame[0] = if p1 {
                let ctx2 = self.single_ref_p2_ctx(b);
                let p2 = self.d.read(p.single_ref[ctx2][1]);
                self.counts.single_ref[ctx2][1][usize::from(p2)] += 1;
                if p2 { ALTREF_FRAME } else { GOLDEN_FRAME }
            } else {
                LAST_FRAME
            };
            b.ref_frame[1] = NONE_FRAME;
        }
    }

    fn comp_mode_ctx(&self, b: &Block) -> usize {
        let fixed = self.f.h.comp_fixed_ref;
        let (au, al) = (b.avail_u, b.avail_l);
        if au && al {
            if b.above_single && b.left_single {
                usize::from((b.above_ref[0] == fixed) ^ (b.left_ref[0] == fixed))
            } else if b.above_single {
                2 + usize::from(b.above_ref[0] == fixed || b.above_intra)
            } else if b.left_single {
                2 + usize::from(b.left_ref[0] == fixed || b.left_intra)
            } else {
                4
            }
        } else if au {
            if b.above_single { usize::from(b.above_ref[0] == fixed) } else { 3 }
        } else if al {
            if b.left_single { usize::from(b.left_ref[0] == fixed) } else { 3 }
        } else {
            1
        }
    }

    fn comp_ref_ctx(&self, b: &Block) -> usize {
        let h = self.f.h;
        let fix_ref_idx = usize::from(self.f.persist.ref_frame_sign_bias[h.comp_fixed_ref as usize]);
        let var_ref_idx = 1 - fix_ref_idx;
        let var1 = h.comp_var_ref[1];
        let var0 = h.comp_var_ref[0];
        let fixed = h.comp_fixed_ref;
        let (au, al) = (b.avail_u, b.avail_l);
        if au && al {
            if b.above_intra && b.left_intra {
                2
            } else if b.left_intra {
                if b.above_single { 1 + 2 * usize::from(b.above_ref[0] != var1) } else { 1 + 2 * usize::from(b.above_ref[var_ref_idx] != var1) }
            } else if b.above_intra {
                if b.left_single { 1 + 2 * usize::from(b.left_ref[0] != var1) } else { 1 + 2 * usize::from(b.left_ref[var_ref_idx] != var1) }
            } else {
                let vrfa = if b.above_single { b.above_ref[0] } else { b.above_ref[var_ref_idx] };
                let vrfl = if b.left_single { b.left_ref[0] } else { b.left_ref[var_ref_idx] };
                if vrfa == vrfl && var1 == vrfa {
                    0
                } else if b.left_single && b.above_single {
                    if (vrfa == fixed && vrfl == var0) || (vrfl == fixed && vrfa == var0) {
                        4
                    } else if vrfa == vrfl {
                        3
                    } else {
                        1
                    }
                } else if b.left_single || b.above_single {
                    let vrfc = if b.left_single { vrfa } else { vrfl };
                    let rfs = if b.above_single { vrfa } else { vrfl };
                    if vrfc == var1 && rfs != var1 {
                        1
                    } else if rfs == var1 && vrfc != var1 {
                        2
                    } else {
                        4
                    }
                } else if vrfa == vrfl {
                    4
                } else {
                    2
                }
            }
        } else if au {
            if b.above_intra {
                2
            } else if b.above_single {
                3 * usize::from(b.above_ref[0] != var1)
            } else {
                4 * usize::from(b.above_ref[var_ref_idx] != var1)
            }
        } else if al {
            if b.left_intra {
                2
            } else if b.left_single {
                3 * usize::from(b.left_ref[0] != var1)
            } else {
                4 * usize::from(b.left_ref[var_ref_idx] != var1)
            }
        } else {
            2
        }
    }

    fn single_ref_p1_ctx(&self, b: &Block) -> usize {
        let (au, al) = (b.avail_u, b.avail_l);
        let (a, l) = (b.above_ref, b.left_ref);
        let last = LAST_FRAME;
        if au && al {
            if b.above_intra && b.left_intra {
                2
            } else if b.left_intra {
                if b.above_single { 4 * usize::from(a[0] == last) } else { 1 + usize::from(a[0] == last || a[1] == last) }
            } else if b.above_intra {
                if b.left_single { 4 * usize::from(l[0] == last) } else { 1 + usize::from(l[0] == last || l[1] == last) }
            } else if b.above_single && b.left_single {
                2 * usize::from(a[0] == last) + 2 * usize::from(l[0] == last)
            } else if !b.above_single && !b.left_single {
                1 + usize::from(a[0] == last || a[1] == last || l[0] == last || l[1] == last)
            } else {
                let rfs = if b.above_single { a[0] } else { l[0] };
                let crf1 = if b.above_single { l[0] } else { a[0] };
                let crf2 = if b.above_single { l[1] } else { a[1] };
                if rfs == last { 3 + usize::from(crf1 == last || crf2 == last) } else { usize::from(crf1 == last || crf2 == last) }
            }
        } else if au {
            if b.above_intra {
                2
            } else if b.above_single {
                4 * usize::from(a[0] == last)
            } else {
                1 + usize::from(a[0] == last || a[1] == last)
            }
        } else if al {
            if b.left_intra {
                2
            } else if b.left_single {
                4 * usize::from(l[0] == last)
            } else {
                1 + usize::from(l[0] == last || l[1] == last)
            }
        } else {
            2
        }
    }

    fn single_ref_p2_ctx(&self, b: &Block) -> usize {
        let (au, al) = (b.avail_u, b.avail_l);
        let (a, l) = (b.above_ref, b.left_ref);
        let (last, golden, altref) = (LAST_FRAME, GOLDEN_FRAME, ALTREF_FRAME);
        if au && al {
            if b.above_intra && b.left_intra {
                2
            } else if b.left_intra {
                if b.above_single {
                    if a[0] == last { 3 } else { 4 * usize::from(a[0] == golden) }
                } else {
                    1 + 2 * usize::from(a[0] == golden || a[1] == golden)
                }
            } else if b.above_intra {
                if b.left_single {
                    if l[0] == last { 3 } else { 4 * usize::from(l[0] == golden) }
                } else {
                    1 + 2 * usize::from(l[0] == golden || l[1] == golden)
                }
            } else if b.above_single && b.left_single {
                if a[0] == last && l[0] == last {
                    3
                } else if a[0] == last {
                    4 * usize::from(l[0] == golden)
                } else if l[0] == last {
                    4 * usize::from(a[0] == golden)
                } else {
                    2 * usize::from(a[0] == golden) + 2 * usize::from(l[0] == golden)
                }
            } else if !b.above_single && !b.left_single {
                if a[0] == l[0] && a[1] == l[1] { 3 * usize::from(a[0] == golden || a[1] == golden) } else { 2 }
            } else {
                let rfs = if b.above_single { a[0] } else { l[0] };
                let crf1 = if b.above_single { l[0] } else { a[0] };
                let crf2 = if b.above_single { l[1] } else { a[1] };
                if rfs == golden {
                    3 + usize::from(crf1 == golden || crf2 == golden)
                } else if rfs == altref {
                    usize::from(crf1 == golden || crf2 == golden)
                } else {
                    1 + 2 * usize::from(crf1 == golden || crf2 == golden)
                }
            }
        } else if au {
            if b.above_intra || (a[0] == last && b.above_single) {
                2
            } else if b.above_single {
                4 * usize::from(a[0] == golden)
            } else {
                3 * usize::from(a[0] == golden || a[1] == golden)
            }
        } else if al {
            if b.left_intra || (l[0] == last && b.left_single) {
                2
            } else if b.left_single {
                4 * usize::from(l[0] == golden)
            } else {
                3 * usize::from(l[0] == golden || l[1] == golden)
            }
        } else {
            2
        }
    }

    fn assign_mv(&mut self, b: &Block, nlists: usize, nearest: &[Mv; 2], near: &[Mv; 2], best: &[Mv; 2]) -> [Mv; 2] {
        let mut mv = [[0i16; 2]; 2];
        for i in 0..nlists {
            mv[i] = match b.y_mode {
                NEWMV => self.read_mv(best[i]),
                NEARESTMV => nearest[i],
                NEARMV => near[i],
                _ => [0, 0],
            };
        }
        mv
    }

    fn read_mv(&mut self, best: Mv) -> Mv {
        let use_hp = self.f.h.allow_hp && use_mv_hp(best);
        let p = self.f.probs;
        let joint = self.d.tree(&probs::MV_JOINT_TREE, |n| p.mv_joint[n]);
        self.counts.mv_joint[joint] += 1;
        let mut diff = [0i32; 2];
        if joint == 2 || joint == 3 {
            diff[0] = self.read_mv_component(0, use_hp);
        }
        if joint == 1 || joint == 3 {
            diff[1] = self.read_mv_component(1, use_hp);
        }
        [(i32::from(best[0]) + diff[0]).clamp(-(1 << 14) + 1, (1 << 14) - 2) as i16, (i32::from(best[1]) + diff[1]).clamp(-(1 << 14) + 1, (1 << 14) - 2) as i16]
    }

    fn read_mv_component(&mut self, comp: usize, use_hp: bool) -> i32 {
        let p = self.f.probs;
        let sign = self.d.read(p.mv_sign[comp]);
        self.counts.mv_sign[comp][usize::from(sign)] += 1;
        let class = self.d.tree(&probs::MV_CLASS_TREE, |n| p.mv_class[comp][n]);
        self.counts.mv_class[comp][class] += 1;
        let mag = if class == 0 {
            let c0 = usize::from(self.d.read(p.mv_class0_bit[comp]));
            self.counts.mv_class0_bit[comp][c0] += 1;
            let fr = self.d.tree(&probs::MV_FR_TREE, |n| p.mv_class0_fr[comp][c0][n]);
            self.counts.mv_class0_fr[comp][c0][fr] += 1;
            // Sin alta precision el elemento vale 1 sin leerse, pero se cuenta igual (9.3.4).
            let hp = if use_hp { usize::from(self.d.read(p.mv_class0_hp[comp])) } else { 1 };
            self.counts.mv_class0_hp[comp][hp] += 1;
            (((c0 << 3) | (fr << 1) | hp) + 1) as i32
        } else {
            let mut d = 0usize;
            for i in 0..class {
                let bit = usize::from(self.d.read(p.mv_bits[comp][i]));
                self.counts.mv_bits[comp][i][bit] += 1;
                d |= bit << i;
            }
            let mut mag = 2usize << (class + 2);
            let fr = self.d.tree(&probs::MV_FR_TREE, |n| p.mv_fr[comp][n]);
            self.counts.mv_fr[comp][fr] += 1;
            // Sin alta precision el elemento vale 1 sin leerse, pero se cuenta igual (9.3.4).
            let hp = if use_hp { usize::from(self.d.read(p.mv_hp[comp])) } else { 1 };
            self.counts.mv_hp[comp][hp] += 1;
            mag += ((d << 3) | (fr << 1) | hp) + 1;
            mag as i32
        };
        if sign { -mag } else { mag }
    }

    // -----------------------------------------------------------------------------------
    // Prediccion de vectores (6.5)

    fn is_inside(&self, r: isize, c: isize) -> bool {
        r >= 0 && (r as usize) < self.f.mi_rows && c >= self.col_start as isize && (c as usize) < self.col_end
    }

    fn clamp_mv_row(&self, b: &Block, v: i32, border: i32) -> i32 {
        let bh = i32::from(t::NUM_8X8_HIGH[usize::from(b.size)]);
        let to_top = -((b.mi_row as i32 * 8) * 8);
        let to_bottom = ((self.f.mi_rows as i32 - bh - b.mi_row as i32) * 8) * 8;
        v.clamp(to_top - border, (to_bottom + border).max(to_top - border))
    }

    fn clamp_mv_col(&self, b: &Block, v: i32, border: i32) -> i32 {
        let bw = i32::from(t::NUM_8X8_WIDE[usize::from(b.size)]);
        let to_left = -((b.mi_col as i32 * 8) * 8);
        let to_right = ((self.f.mi_cols as i32 - bw - b.mi_col as i32) * 8) * 8;
        v.clamp(to_left - border, (to_right + border).max(to_left - border))
    }

    /// Devuelve la lista de candidatos y el contexto de modo.
    fn find_mv_refs(&self, b: &Block, ref_frame: i8, block: isize) -> ([Mv; 2], usize) {
        let mut list = [[0i16; 2]; 2];
        let mut count = 0usize;
        let mut different_ref_found = false;
        let mut context_counter = 0usize;
        let search = &t::MV_REF_BLOCKS[usize::from(b.size) * 16..usize::from(b.size) * 16 + 16];
        let sign_bias = &self.f.persist.ref_frame_sign_bias;
        #[inline(always)]
        fn add(list: &mut [Mv; 2], count: &mut usize, mv: Mv) {
            if *count >= 2 || (*count > 0 && mv == list[0]) {
                return;
            }
            list[*count] = mv;
            *count += 1;
        }
        for i in 0..2 {
            let cr = b.mi_row as isize + isize::from(search[2 * i]);
            let cc = b.mi_col as isize + isize::from(search[2 * i + 1]);
            if self.is_inside(cr, cc) {
                let m = self.mi_at(cr as usize, cc as usize);
                different_ref_found = true;
                context_counter += usize::from(t::MODE_2_COUNTER[usize::from(m.y_mode)]);
                for j in 0..2 {
                    if m.ref_frame[j] == ref_frame {
                        let idx =
                            if block >= 0 { usize::from(t::IDX_N_COLUMN_TO_SUBBLOCK[block as usize * 2 + usize::from(search[2 * i + 1] == 0)]) } else { 3 };
                        add(&mut list, &mut count, m.mv[j][idx]);
                        break;
                    }
                }
            }
        }
        for i in 2..8 {
            let cr = b.mi_row as isize + isize::from(search[2 * i]);
            let cc = b.mi_col as isize + isize::from(search[2 * i + 1]);
            if self.is_inside(cr, cc) {
                let m = self.mi_at(cr as usize, cc as usize);
                different_ref_found = true;
                for j in 0..2 {
                    if m.ref_frame[j] == ref_frame {
                        add(&mut list, &mut count, m.mv[j][3]);
                        break;
                    }
                }
            }
        }
        let prev = if self.f.use_prev_mvs { self.f.prev_mvs.get(b.mi_row * self.f.mi_cols + b.mi_col).copied() } else { None };
        if let Some(pm) = prev {
            for j in 0..2 {
                if pm.ref_frame[j] == ref_frame {
                    add(&mut list, &mut count, pm.mv[j][3]);
                    break;
                }
            }
        }
        #[inline(always)]
        fn diff_add(list: &mut [Mv; 2], count: &mut usize, frames: [i8; 2], mvs: [Mv; 2], sign_bias: &[bool; 4], ref_frame: i8) {
            let mvs_same = mvs[0] == mvs[1];
            let bias = |f: i8| sign_bias[(f as usize) & 3];
            let scale = |f: i8, mv: Mv| -> Mv { if bias(f) != bias(ref_frame) { [mv[0].wrapping_neg(), mv[1].wrapping_neg()] } else { mv } };
            if frames[0] > INTRA_FRAME && frames[0] != ref_frame {
                add(list, count, scale(frames[0], mvs[0]));
            }
            if frames[1] > INTRA_FRAME && frames[1] != ref_frame && !mvs_same {
                add(list, count, scale(frames[1], mvs[1]));
            }
        }
        if different_ref_found {
            for i in 0..8 {
                let cr = b.mi_row as isize + isize::from(search[2 * i]);
                let cc = b.mi_col as isize + isize::from(search[2 * i + 1]);
                if self.is_inside(cr, cc) {
                    let m = self.mi_at(cr as usize, cc as usize);
                    diff_add(&mut list, &mut count, m.ref_frame, [m.mv[0][3], m.mv[1][3]], sign_bias, ref_frame);
                }
            }
        }
        if let Some(pm) = prev {
            diff_add(&mut list, &mut count, pm.ref_frame, [pm.mv[0][3], pm.mv[1][3]], sign_bias, ref_frame);
        }
        let ctx = usize::from(t::COUNTER_TO_CONTEXT[context_counter.min(18)]);
        for mv in list.iter_mut() {
            mv[0] = self.clamp_mv_row(b, i32::from(mv[0]), MV_BORDER) as i16;
            mv[1] = self.clamp_mv_col(b, i32::from(mv[1]), MV_BORDER) as i16;
        }
        (list, ctx)
    }

    fn find_best_ref_mvs(&self, b: &Block, mut list: [Mv; 2]) -> [Mv; 2] {
        let border = (BORDERINPIXELS - INTERP_EXTEND) << 3;
        for mv in list.iter_mut() {
            let mut dr = i32::from(mv[0]);
            let mut dc = i32::from(mv[1]);
            if !self.f.h.allow_hp || !use_mv_hp(*mv) {
                if dr & 1 != 0 {
                    dr += if dr > 0 { -1 } else { 1 };
                }
                if dc & 1 != 0 {
                    dc += if dc > 0 { -1 } else { 1 };
                }
            }
            mv[0] = self.clamp_mv_row(b, dr, border) as i16;
            mv[1] = self.clamp_mv_col(b, dc, border) as i16;
        }
        list
    }

    fn append_sub8x8_mvs(&self, b: &Block, block: usize, list_idx: usize) -> (Mv, Mv) {
        let (ref_list, _) = self.find_mv_refs(b, b.ref_frame[list_idx], block as isize);
        let mut sub = [[0i16; 2]; 2];
        let mut dst;
        let bm = &b.block_mvs[list_idx];
        if block == 0 {
            sub = ref_list;
            dst = 2;
        } else if block <= 2 {
            sub[0] = bm[0];
            dst = 1;
        } else {
            sub[0] = bm[2];
            dst = 1;
            for idx in (0..2).rev() {
                if dst >= 2 {
                    break;
                }
                if bm[idx] != sub[0] {
                    sub[dst] = bm[idx];
                    dst += 1;
                }
            }
        }
        for n in 0..2 {
            if dst >= 2 {
                break;
            }
            if ref_list[n] != sub[0] {
                sub[dst] = ref_list[n];
                dst += 1;
            }
        }
        if dst < 2 {
            sub[dst] = [0, 0];
        }
        (sub[0], sub[1])
    }

    // -----------------------------------------------------------------------------------
    // Residuo y reconstruccion (6.4.21)

    fn residual(&mut self, b: &mut Block) -> Result<(), Error> {
        let f = self.f;
        let bsize = if b.size < BLOCK_8X8 { BLOCK_8X8 } else { b.size };
        let ss = (self.frame.ss_x, self.frame.ss_y);
        for plane in 0..3 {
            let (sx, sy) = if plane > 0 { ss } else { (0, 0) };
            let tx_sz = if plane > 0 { uv_tx_size(b.size, b.tx_size, sx, sy) } else { usize::from(b.tx_size) };
            let step = 1usize << tx_sz;
            let plane_sz = usize::from(t::SS_SIZE_LOOKUP[usize::from(bsize) * 4 + sx * 2 + sy]);
            if plane_sz >= 13 {
                return Err(Error::Invalid("tamano de bloque de croma"));
            }
            let n4w = usize::from(t::NUM_4X4_WIDE[plane_sz]);
            let n4h = usize::from(t::NUM_4X4_HIGH[plane_sz]);
            let base_x = (b.mi_col * 8) >> sx;
            let base_y = (b.mi_row * 8) >> sy;
            if b.is_inter {
                if b.size < BLOCK_8X8 {
                    for y in 0..n4h {
                        for x in 0..n4w {
                            self.predict_inter(b, plane, base_x + 4 * x, base_y + 4 * y, 4, 4, y * n4w + x);
                        }
                    }
                } else {
                    self.predict_inter(b, plane, base_x, base_y, n4w * 4, n4h * 4, 0);
                }
            }
            let max_x = (f.mi_cols * 8) >> sx;
            let max_y = (f.mi_rows * 8) >> sy;
            let mut block_idx = 0;
            let mut y = 0;
            while y < n4h {
                let mut x = 0;
                while x < n4w {
                    let start_x = base_x + 4 * x;
                    let start_y = base_y + 4 * y;
                    let mut nonzero = false;
                    if start_x < max_x && start_y < max_y {
                        let mode = if plane > 0 {
                            b.uv_mode
                        } else if b.size >= BLOCK_8X8 {
                            b.y_mode
                        } else {
                            b.sub_modes[block_idx]
                        };
                        if !b.is_inter {
                            let p = &mut self.frame.planes[plane];
                            recon::predict_intra(
                                p,
                                start_x,
                                start_y,
                                b.avail_l || x > 0,
                                b.avail_u || y > 0,
                                x + step < n4w,
                                tx_sz,
                                mode,
                                max_x - 1,
                                max_y - 1,
                            );
                        }
                        if !b.skip {
                            let tx_type = self.tx_type(b, plane, tx_sz, block_idx);
                            let eob = self.tokens(b, plane, start_x, start_y, tx_sz, tx_type);
                            nonzero = eob > 0;
                            if eob > 0 {
                                let n = (tx_sz + 2) as u32;
                                recon::reconstruct(
                                    &mut self.frame.planes[plane],
                                    start_x,
                                    start_y,
                                    &mut self.coef,
                                    n,
                                    tx_type,
                                    f.h.lossless,
                                    eob,
                                    self.scratch.avx2(),
                                );
                            }
                        }
                    }
                    let an = &mut self.above_nonzero[plane];
                    for i in 0..step {
                        if (start_x >> 2) + i < an.len() {
                            an[(start_x >> 2) + i] = u8::from(nonzero);
                        }
                        self.left_nonzero[plane][((start_y >> 2) + i) & 15] = u8::from(nonzero);
                    }
                    block_idx += 1;
                    x += step;
                }
                y += step;
            }
        }
        Ok(())
    }

    fn tx_type(&self, b: &Block, plane: usize, tx_sz: usize, block_idx: usize) -> u8 {
        if plane > 0 || tx_sz == 3 {
            recon::DCT_DCT
        } else if tx_sz == 0 {
            if self.f.h.lossless || b.is_inter {
                recon::DCT_DCT
            } else {
                t::MODE2TXFM_MAP[usize::from(if b.size < BLOCK_8X8 { b.sub_modes[block_idx] } else { b.y_mode })]
            }
        } else {
            t::MODE2TXFM_MAP[usize::from(b.y_mode)]
        }
    }

    /// Lee los coeficientes de un bloque de transformada ya descuantizados en `self.coef` (que
    /// esta a cero y deja a cero [`recon::reconstruct`]); devuelve cuantos se leyeron.
    fn tokens(&mut self, b: &Block, plane: usize, start_x: usize, start_y: usize, tx_sz: usize, tx_type: u8) -> usize {
        let seg_eob = 16usize << (tx_sz << 1);
        let (scan, nb) = scan_tables(tx_sz, tx_type);
        // Contexto inicial.
        let (sx, sy) = if plane > 0 { (self.frame.ss_x, self.frame.ss_y) } else { (0, 0) };
        let max_x4 = (2 * self.f.mi_cols) >> sx;
        let max_y4 = (2 * self.f.mi_rows) >> sy;
        let x4 = start_x >> 2;
        let y4 = start_y >> 2;
        let (mut above, mut left) = (0u8, 0u8);
        for i in 0..(1usize << tx_sz) {
            if x4 + i < max_x4 {
                above |= self.above_nonzero[plane].get(x4 + i).copied().unwrap_or(0);
            }
            if y4 + i < max_y4 {
                left |= self.left_nonzero[plane][(y4 + i) & 15];
            }
        }
        let mut ctx = usize::from(above) + usize::from(left);
        let ptype = usize::from(plane > 0);
        let is_inter = usize::from(b.is_inter);
        let probs = &self.f.probs.coef[tx_sz][ptype][is_inter];
        let q = &self.f.seg_q[usize::from(b.seg_id)];
        let (dcq, acq) = if plane == 0 { (q[0], q[1]) } else { (q[2], q[3]) };
        let dq_shift = u32::from(tx_sz == 3);
        let bands: &[u8] = if tx_sz == 0 { &t::COEFBAND_4X4 } else { &t::COEFBAND_8X8PLUS };
        let more_counts = &mut self.counts.more_coefs[tx_sz][ptype][is_inter];
        let token_counts = &mut self.counts.token[tx_sz][ptype][is_inter];
        let d = &mut self.d;
        let cache = &mut self.token_cache;
        let mut check_eob = true;
        let mut c = 0usize;
        let n = scan.len().min(nb.len()).min(seg_eob).min(bands.len());
        while c < n {
            let pos = usize::from(scan[c]) & 1023;
            let band = usize::from(bands[c]).min(5);
            if c > 0 {
                // Vecinos ya decodificados.
                let [a, bb] = nb[c];
                ctx = (1 + usize::from(cache[usize::from(a) & 1023]) + usize::from(cache[usize::from(bb) & 1023])) >> 1;
            }
            let ctx = ctx.min(5);
            let p = &probs[band][ctx];
            if check_eob {
                let more = d.read(p[0]);
                more_counts[band][ctx][usize::from(more)] += 1;
                if !more {
                    break;
                }
            }
            let token = if !d.read(p[1]) {
                0
            } else if !d.read(p[2]) {
                1
            } else {
                // Resto del arbol con las probabilidades de Pareto.
                let pareto = &PARETO_FULL[usize::from(p[2])];
                let mut n = 4usize;
                loop {
                    let bit = usize::from(d.read(pareto[(n >> 1) - 2]));
                    let next = probs::TOKEN_TREE[n + bit];
                    if next <= 0 {
                        break (-next) as usize;
                    }
                    n = next as usize;
                }
            };
            token_counts[band][ctx][token.min(2)] += 1;
            cache[pos] = t::ENERGY_CLASS[token.min(10)];
            if token == 0 {
                check_eob = false;
            } else {
                let coef = read_coef(d, token);
                let v = if d.read_bit() { -coef } else { coef };
                let qv = if c == 0 { dcq } else { acq };
                // `|v|` no llega a 2^15 (14 bits extra como mucho) ni `qv` a 2^11: cabe en `i32`.
                let deq = v.wrapping_mul(qv);
                self.coef[pos] = if dq_shift == 1 { deq / 2 } else { deq };
                check_eob = true;
            }
            c += 1;
        }
        let nonzero = c > 0;
        self.eob_total += u32::from(nonzero);
        c
    }

    // -----------------------------------------------------------------------------------
    // Prediccion inter (8.5.2)

    #[allow(clippy::too_many_arguments)]
    fn predict_inter(&mut self, b: &Block, plane: usize, x: usize, y: usize, w: usize, h: usize, block_idx: usize) {
        let f = self.f;
        let is_compound = b.ref_frame[1] > INTRA_FRAME;
        let (sx, sy) = if plane > 0 { (self.frame.ss_x, self.frame.ss_y) } else { (0, 0) };
        let nlist = 1 + usize::from(is_compound);
        for rl in 0..nlist {
            let bm = &b.block_mvs[rl];
            let mv: [i32; 2] = if plane == 0 || b.size >= BLOCK_8X8 || (sx == 0 && sy == 0) {
                [i32::from(bm[block_idx][0]), i32::from(bm[block_idx][1])]
            } else if sx == 0 && sy == 1 {
                std::array::from_fn(|c| round_q2(i32::from(bm[block_idx][c]) + i32::from(bm[block_idx + 2][c])))
            } else if sx == 1 && sy == 0 {
                std::array::from_fn(|c| round_q2(i32::from(bm[block_idx][c]) + i32::from(bm[block_idx + 1][c])))
            } else {
                std::array::from_fn(|c| round_q4(bm.iter().map(|m| i32::from(m[c])).sum()))
            };
            // Recorte (8.5.2.2).
            let bh = i32::from(t::NUM_8X8_HIGH[usize::from(b.size)]);
            let bw = i32::from(t::NUM_8X8_WIDE[usize::from(b.size)]);
            let to_top = -((b.mi_row as i32 * 8) * 16) >> sy;
            let to_bottom = (((f.mi_rows as i32 - bh - b.mi_row as i32) * 8) * 16) >> sy;
            let to_left = -((b.mi_col as i32 * 8) * 16) >> sx;
            let to_right = (((f.mi_cols as i32 - bw - b.mi_col as i32) * 8) * 16) >> sx;
            let spel_left = (INTERP_EXTEND + ((bw * 8) >> sx)) << 4;
            let spel_right = spel_left - 16;
            let spel_top = (INTERP_EXTEND + ((bh * 8) >> sy)) << 4;
            let spel_bottom = spel_top - 16;
            let cmv_r = ((2 * mv[0]) >> sy).clamp(to_top - spel_top, (to_bottom + spel_bottom).max(to_top - spel_top));
            let cmv_c = ((2 * mv[1]) >> sx).clamp(to_left - spel_left, (to_right + spel_right).max(to_left - spel_left));
            // Escalado (8.5.2.3).
            let Some(rf) = f.refs[(b.ref_frame[rl] - 1).clamp(0, 2) as usize].as_ref() else { continue };
            let (rw, rh) = (rf.width as i64, rf.height as i64);
            let (start_x, start_y, step_x, step_y) = if rf.width == f.h.width && rf.height == f.h.height {
                // Sin escalado la formula general se queda en la posicion mas el vector.
                (((x as i32) << 4) + cmv_c, ((y as i32) << 4) + cmv_r, 16, 16)
            } else {
                let (fw, fh) = (f.h.width as i64, f.h.height as i64);
                let x_scale = (rw << 14) / fw;
                let y_scale = (rh << 14) / fh;
                let base_x = ((x as i64 * x_scale) >> 14) as i32;
                let base_y = ((y as i64 * y_scale) >> 14) as i32;
                let luma_x = if plane > 0 { (x << sx) as i64 } else { x as i64 };
                let luma_y = if plane > 0 { (y << sy) as i64 } else { y as i64 };
                let frac_x = (((16 * luma_x * x_scale) >> 14) & 15) as i32;
                let frac_y = (((16 * luma_y * y_scale) >> 14) & 15) as i32;
                let dx = ((i64::from(cmv_c) * x_scale) >> 14) as i32 + frac_x;
                let dy = ((i64::from(cmv_r) * y_scale) >> 14) as i32 + frac_y;
                let step_x = ((16 * x_scale) >> 14) as i32;
                let step_y = ((16 * y_scale) >> 14) as i32;
                let start_x = (base_x << 4) + dx;
                let start_y = (base_y << 4) + dy;
                (start_x, start_y, step_x, step_y)
            };
            let rp = &rf.planes[plane];
            let last_x = ((rw as i32 + sx as i32) >> sx) - 1;
            let last_y = ((rh as i32 + sy as i32) >> sy) - 1;
            let filter = usize::from(b.interp_filter).min(3);
            if rl == 0 {
                // La primera prediccion va directa al fotograma; la segunda (compuesta) se promedia.
                let p = &mut self.frame.planes[plane];
                let stride = p.stride;
                let Some(dst) = p.data.get_mut(y * stride + x..) else { return };
                if (h - 1) * stride + w > dst.len() {
                    return;
                }
                recon::predict_inter_block(rp, last_x, last_y, start_x, start_y, step_x, step_y, w, h, filter, dst, stride, &mut self.scratch);
            } else {
                recon::predict_inter_block(rp, last_x, last_y, start_x, start_y, step_x, step_y, w, h, filter, &mut self.comp, w, &mut self.scratch);
                let p = &mut self.frame.planes[plane];
                let stride = p.stride;
                if (y + h - 1) * stride + x + w > p.data.len() {
                    return;
                }
                if let Some(a) = self.scratch.avx2()
                    && crate::dsp::mc::avg(a, &mut p.data[y * stride + x..], stride, &self.comp, w, h)
                {
                    continue;
                }
                for r in 0..h {
                    let d = &mut p.data[(y + r) * stride + x..(y + r) * stride + x + w];
                    for (px, &q) in d.iter_mut().zip(&self.comp[r * w..r * w + w]) {
                        *px = ((u16::from(*px) + u16::from(q) + 1) >> 1) as u8;
                    }
                }
            }
        }
    }
}

fn round_q2(v: i32) -> i32 {
    (if v < 0 { v - 1 } else { v + 1 }) / 2
}

fn round_q4(v: i32) -> i32 {
    (if v < 0 { v - 2 } else { v + 2 }) / 4
}

fn use_mv_hp(mv: Mv) -> bool {
    (i32::from(mv[0]).abs() >> 3) < COMPANDED_MVREF_THRESH && (i32::from(mv[1]).abs() >> 3) < COMPANDED_MVREF_THRESH
}

pub(crate) fn uv_tx_size(size: u8, tx_size: u8, sx: usize, sy: usize) -> usize {
    if size < BLOCK_8X8 {
        return 0;
    }
    let uv_block = t::SS_SIZE_LOOKUP[usize::from(size) * 4 + sx * 2 + sy];
    let max = if uv_block < 13 { t::MAX_TXSIZE_LOOKUP[usize::from(uv_block)] } else { 0 };
    usize::from(tx_size.min(max))
}

const CAT_PROBS: [&[u8]; 7] = [
    &[],
    &[159],
    &[165, 145],
    &[173, 148, 140],
    &[176, 155, 140, 135],
    &[180, 157, 141, 134, 130],
    &[254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130, 129],
];

/// Probabilidades de los nodos 2 a 9 del arbol de tokens para cada probabilidad del nodo 2
/// (9.3.1, `pareto`): las impares salen de `PARETO_TABLE` y las pares son la media de sus dos
/// filas vecinas. La entrada 0 no la usa ninguna probabilidad valida.
static PARETO_FULL: [[u8; 8]; 256] = {
    let mut out = [[128u8; 8]; 256];
    let mut pr = 1;
    while pr < 256 {
        let x = (pr - 1) / 2;
        let x1 = if x + 1 < 127 { x + 1 } else { 127 };
        let mut k = 0;
        while k < 8 {
            out[pr][k] =
                if pr & 1 != 0 { t::PARETO_TABLE[x * 8 + k] } else { ((t::PARETO_TABLE[x * 8 + k] as u16 + t::PARETO_TABLE[x1 * 8 + k] as u16) >> 1) as u8 };
            k += 1;
        }
        pr += 1;
    }
    out
};

fn read_coef(d: &mut BoolDecoder, token: usize) -> i32 {
    let cat = usize::from(t::EXTRA_BITS[token * 3]);
    let num_extra = usize::from(t::EXTRA_BITS[token * 3 + 1]);
    let mut coef = i32::from(t::EXTRA_BITS[token * 3 + 2]);
    let probs = CAT_PROBS[cat.min(6)];
    for e in 0..num_extra.min(probs.len()) {
        let bit = i32::from(d.read(probs[e]));
        coef += bit << (num_extra - 1 - e);
    }
    coef
}

/// Barrido de un tamano y tipo de transformada y, para cada posicion del barrido, las dos
/// posiciones vecinas ya decodificadas que dan el contexto del coeficiente (9.3.2, `more_coefs`
/// y `token`): arriba y a la izquierda, o dos veces la misma segun el tipo. Se calculan una vez.
fn scan_tables(tx_sz: usize, tx_type: u8) -> (&'static [u16], &'static [[u16; 2]]) {
    static TABLES: std::sync::OnceLock<Vec<Vec<[u16; 2]>>> = std::sync::OnceLock::new();
    let kind = match tx_type {
        recon::ADST_DCT if tx_sz < 3 => 1,
        recon::DCT_ADST if tx_sz < 3 => 2,
        _ => 0,
    };
    let scan_of = |tx_sz: usize, kind: usize| -> &'static [u16] {
        match (tx_sz, kind) {
            (0, 1) => &t::ROW_SCAN_4X4,
            (0, 2) => &t::COL_SCAN_4X4,
            (0, _) => &t::DEFAULT_SCAN_4X4,
            (1, 1) => &t::ROW_SCAN_8X8,
            (1, 2) => &t::COL_SCAN_8X8,
            (1, _) => &t::DEFAULT_SCAN_8X8,
            (2, 1) => &t::ROW_SCAN_16X16,
            (2, 2) => &t::COL_SCAN_16X16,
            (2, _) => &t::DEFAULT_SCAN_16X16,
            _ => &t::DEFAULT_SCAN_32X32,
        }
    };
    let tables = TABLES.get_or_init(|| {
        let mut out = Vec::new();
        for tx_sz in 0..4 {
            for kind in 0..3 {
                let n = 4usize << tx_sz;
                let nb = scan_of(tx_sz, kind)
                    .iter()
                    .map(|&pos| {
                        let (i, j) = (usize::from(pos) / n, usize::from(pos) % n);
                        let up = (i.max(1) - 1) * n + j;
                        let left = i * n + j.max(1) - 1;
                        let (a, b) = if i > 0 && j > 0 {
                            match kind {
                                2 => (up, up),
                                1 => (left, left),
                                _ => (up, left),
                            }
                        } else if i > 0 {
                            (up, up)
                        } else {
                            (left, left)
                        };
                        [a as u16, b as u16]
                    })
                    .collect();
                out.push(nb);
            }
        }
        out
    });
    (scan_of(tx_sz, kind), &tables[tx_sz * 3 + kind])
}
