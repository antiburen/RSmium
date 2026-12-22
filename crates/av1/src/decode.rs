//! Decodificacion de las teselas de una trama intra: particiones, informacion de modo de cada
//! bloque, paletas y parametros de restauracion (secciones 5.11 y 6.10 de la especificacion).

use crate::Error;
use crate::cdf::Cdfs;
use crate::consts::*;
use crate::intrabc::{MV_INTRA, MV_UNWRITTEN};
use crate::obu::{FrameHeader, SequenceHeader};
use crate::symbol::SymbolDecoder;
use crate::tables::*;

/// Un plano de muestras, con margen hasta el superbloque. El de una tesela decodificada aparte
/// cubre solo su rectangulo, que empieza en `(x0, y0)`; el de la trama empieza en (0, 0).
pub(crate) struct Plane {
    pub(crate) stride: usize,
    pub(crate) rows: usize,
    pub(crate) data: Vec<u16>,
    pub(crate) x0: usize,
    pub(crate) y0: usize,
    /// `y0 * stride + x0`.
    off: usize,
}

impl Plane {
    fn new(stride: usize, rows: usize, fill: u16) -> Plane {
        Plane { stride, rows, data: vec![fill; stride * rows], x0: 0, y0: 0, off: 0 }
    }

    /// Posicion en `data` de la muestra (x, y) de la trama.
    #[inline]
    pub(crate) fn at(&self, x: usize, y: usize) -> usize {
        // Sin restar por separado: (y - y0) * stride + (x - x0), con una resta.
        (y * self.stride + x).wrapping_sub(self.off)
    }

    #[inline]
    pub(crate) fn get(&self, x: usize, y: usize) -> i32 {
        i32::from(self.data[self.at(x, y)])
    }

    #[inline]
    pub(crate) fn set(&mut self, x: usize, y: usize, v: i32) {
        let at = self.at(x, y);
        self.data[at] = v as u16;
    }
}

/// Rectangulo de bloques de 4x4 que cubren los datos por bloque de un decodificador: la trama
/// entera, o una tesela decodificada aparte.
#[derive(Clone, Copy)]
pub(crate) struct Area {
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    /// `row * cols + col`.
    pub(crate) off: usize,
    /// Lo mismo en las coordenadas de cada plano, para `lf_tx_sizes`.
    pub(crate) lf_off: [usize; 3],
}

/// Parametros de restauracion de una unidad.
#[derive(Clone, Copy, Default)]
pub(crate) struct LrUnit {
    pub(crate) kind: u8,
    pub(crate) wiener: [[i32; 3]; 2],
    pub(crate) sgr_set: u8,
    pub(crate) sgr_xqd: [i32; 2],
}

/// Estado del bloque que se decodifica.
#[derive(Clone, Default)]
pub(crate) struct Block {
    pub(crate) mi_row: usize,
    pub(crate) mi_col: usize,
    pub(crate) mi_size: usize,
    pub(crate) bw4: usize,
    pub(crate) bh4: usize,
    pub(crate) has_chroma: bool,
    pub(crate) avail_u: bool,
    pub(crate) avail_l: bool,
    pub(crate) avail_u_chroma: bool,
    pub(crate) avail_l_chroma: bool,
    pub(crate) skip: bool,
    pub(crate) segment_id: usize,
    pub(crate) lossless: bool,
    pub(crate) y_mode: usize,
    pub(crate) uv_mode: usize,
    pub(crate) angle_delta_y: i32,
    pub(crate) angle_delta_uv: i32,
    pub(crate) use_filter_intra: bool,
    pub(crate) filter_intra_mode: usize,
    pub(crate) cfl_alpha_u: i32,
    pub(crate) cfl_alpha_v: i32,
    pub(crate) palette_size_y: usize,
    pub(crate) palette_size_uv: usize,
    pub(crate) palette_y: [u16; 8],
    pub(crate) palette_u: [u16; 8],
    pub(crate) palette_v: [u16; 8],
    pub(crate) tx_size: usize,
    pub(crate) max_luma_w: usize,
    pub(crate) max_luma_h: usize,
    /// Bloque intrabc (`use_intrabc`, y por tanto `is_inter`) y su vector (fila, columna) en
    /// octavos de muestra.
    pub(crate) is_inter: bool,
    pub(crate) mv: [i32; 2],
}

pub(crate) struct Decoder<'a> {
    pub(crate) seq: &'a SequenceHeader,
    pub(crate) h: &'a FrameHeader,
    pub(crate) bit_depth: u32,
    pub(crate) ssx: usize,
    pub(crate) ssy: usize,
    pub(crate) num_planes: usize,
    pub(crate) mi_rows: usize,
    pub(crate) mi_cols: usize,
    /// Lo que cubren los datos por bloque (y `cur`). En croma, `lf_tx_sizes` va en coordenadas
    /// de croma: empieza en `(area.row >> ssy, area.col >> ssx)`, con el mismo ancho.
    pub(crate) area: Area,
    pub(crate) cur: Vec<Plane>,
    /// Unidades de restauracion leidas, `(plano, indice)`: lo que una tesela aparte devuelve.
    pub(crate) lr_read: Vec<(u8, u32)>,
    // Informacion por bloque de 4x4 luma (MiRows x MiCols).
    pub(crate) y_modes: Vec<u8>,
    pub(crate) uv_modes: Vec<u8>,
    pub(crate) skips: Vec<bool>,
    pub(crate) mi_sizes: Vec<u8>,
    pub(crate) segment_ids: Vec<u8>,
    pub(crate) palette_sizes: [Vec<u8>; 2],
    pub(crate) inter_tx_sizes: Vec<u8>,
    pub(crate) tx_types: Vec<u8>,
    pub(crate) lf_tx_sizes: [Vec<u8>; 3],
    /// Solo con `delta_lf_present`.
    pub(crate) delta_lfs: Vec<[i8; 4]>,
    /// Solo con `allow_intrabc`: vector de cada bloque intrabc, o `MV_INTRA` / `MV_UNWRITTEN`.
    pub(crate) mvs: Vec<[i16; 2]>,
    /// Indice CDEF por bloque de 64x64.
    pub(crate) cdef_idx: Vec<i8>,
    pub(crate) cdef_stride: usize,
    pub(crate) lr: [Vec<LrUnit>; 3],
    pub(crate) lr_cols: [usize; 3],
    pub(crate) lr_rows: [usize; 3],
    // Contexto de la tesela.
    pub(crate) mi_row_start: usize,
    pub(crate) mi_row_end: usize,
    pub(crate) mi_col_start: usize,
    pub(crate) mi_col_end: usize,
    pub(crate) above_level: [Vec<u8>; 3],
    pub(crate) above_dc: [Vec<u8>; 3],
    pub(crate) left_level: [Vec<u8>; 3],
    pub(crate) left_dc: [Vec<u8>; 3],
    above_palette: [Vec<[u16; 8]>; 2],
    left_palette: [Vec<[u16; 8]>; 2],
    pub(crate) current_q_index: i32,
    delta_lf: [i32; 4],
    read_deltas: bool,
    ref_sgr_xqd: [[i32; 2]; 3],
    ref_lr_wiener: [[[i32; 3]; 2]; 3],
    /// `BlockDecoded` por plano, con un borde de 1 alrededor del superbloque.
    block_decoded: [Vec<bool>; 3],
    pub(crate) cdf: Box<Cdfs>,
    pub(crate) sd: SymbolDecoder<'a>,
    pub(crate) b: Block,
    pub(crate) color_map_y: Vec<u8>,
    pub(crate) color_map_uv: Vec<u8>,
    pub(crate) quant: Vec<i32>,
    /// Coeficientes descuantificados del bloque en curso (64x64).
    pub(crate) coefs: Vec<i32>,
    /// Prediccion intrabc de un plano del bloque en curso.
    pub(crate) pred: Vec<u16>,
    /// Prediccion intra del bloque de transformada en curso (64x64): cada modo escribe todo su
    /// `w` x `h` antes de leerlo, asi que no se vacia entre bloques.
    pub(crate) intra: Vec<i32>,
    /// Pruebas: lo mas que un grupo de CDEF tuvo copiado a la vez, en bytes.
    #[cfg(test)]
    pub(crate) cdef_peak: std::sync::atomic::AtomicU64,
}

/// Lado del mapa de `BlockDecoded`: 32 bloques de 4x4 y el borde.
const BD_STRIDE: usize = 35;
/// Lado de los mapas de colores de paleta (bloques de hasta 64x64).
pub(crate) const MAP_STRIDE: usize = 64;

pub(crate) fn block_width(bs: usize) -> usize {
    usize::from(NUM_4X4_BLOCKS_WIDE[bs]) * 4
}

pub(crate) fn block_height(bs: usize) -> usize {
    usize::from(NUM_4X4_BLOCKS_HIGH[bs]) * 4
}

fn is_directional(mode: usize) -> bool {
    (V_PRED..=D67_PRED).contains(&mode)
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(seq: &'a SequenceHeader, h: &'a FrameHeader) -> Decoder<'a> {
        Decoder::with_area(seq, h, None)
    }

    /// Decodificador para la tesela `(tile_row, tile_col)` sola: planos y datos por bloque solo de
    /// su rectangulo (se copian a la trama con [`Decoder::merge_tile`]). Sin intrabc: sus
    /// vectores pueden apuntar fuera.
    pub(crate) fn for_tile(seq: &'a SequenceHeader, h: &'a FrameHeader, tile_row: usize, tile_col: usize) -> Decoder<'a> {
        Decoder::with_area(seq, h, Some((tile_row, tile_col)))
    }

    fn with_area(seq: &'a SequenceHeader, h: &'a FrameHeader, tile: Option<(usize, usize)>) -> Decoder<'a> {
        let mi_rows = h.mi_rows;
        let mi_cols = h.mi_cols;
        let num_planes = seq.num_planes();
        let ssx = usize::from(seq.subsampling_x);
        let ssy = usize::from(seq.subsampling_y);
        // Los planos cubren superbloques enteros: las teselas de transformada pueden salir de
        // MiCols * 4.
        let align = 128;
        let luma_w = (mi_cols * 4).div_ceil(align) * align;
        let luma_h = (mi_rows * 4).div_ceil(align) * align;
        let mid = 1u16 << (seq.bit_depth - 1);
        // Una tesela suelta: su rectangulo; la ultima de su fila o columna llega al margen.
        let (area, px) = match tile {
            None => (Area { row: 0, col: 0, rows: mi_rows, cols: mi_cols, off: 0, lf_off: [0; 3] }, (0, 0, luma_w, luma_h)),
            Some((tr, tc)) => {
                let (r0, r1) = (h.mi_row_starts[tr], h.mi_row_starts[tr + 1]);
                let (c0, c1) = (h.mi_col_starts[tc], h.mi_col_starts[tc + 1]);
                let x1 = if tc + 1 == h.tile_cols { luma_w } else { c1 * MI_SIZE };
                let y1 = if tr + 1 == h.tile_rows { luma_h } else { r1 * MI_SIZE };
                let cols = c1 - c0;
                let lf = (r0 >> ssy) * cols + (c0 >> ssx);
                (Area { row: r0, col: c0, rows: r1 - r0, cols, off: r0 * cols + c0, lf_off: [r0 * cols + c0, lf, lf] }, (c0 * MI_SIZE, r0 * MI_SIZE, x1, y1))
            }
        };
        let (x0, y0, x1, y1) = px;
        let mut cur = Vec::with_capacity(num_planes);
        for plane in 0..num_planes {
            let (sx, sy) = if plane == 0 { (0, 0) } else { (ssx, ssy) };
            let mut p = Plane::new((x1 - x0) >> sx, (y1 - y0) >> sy, mid);
            (p.x0, p.y0) = (x0 >> sx, y0 >> sy);
            p.off = p.y0 * p.stride + p.x0;
            cur.push(p);
        }
        let n = area.rows * area.cols;
        let cdef_stride = mi_cols.div_ceil(16);
        let mut d = Decoder {
            seq,
            h,
            bit_depth: seq.bit_depth,
            ssx,
            ssy,
            num_planes,
            mi_rows,
            mi_cols,
            area,
            cur,
            lr_read: Vec::new(),
            y_modes: vec![0; n],
            uv_modes: vec![0; n],
            skips: vec![false; n],
            mi_sizes: vec![0; n],
            segment_ids: vec![0; n],
            palette_sizes: [vec![0; n], vec![0; n]],
            inter_tx_sizes: vec![0; n],
            tx_types: vec![0; n],
            lf_tx_sizes: [vec![0; n], vec![0; n], vec![0; n]],
            delta_lfs: if h.delta_lf_present { vec![[0; 4]; n] } else { Vec::new() },
            mvs: if h.allow_intrabc { vec![MV_UNWRITTEN; n] } else { Vec::new() },
            cdef_idx: vec![-1; cdef_stride * mi_rows.div_ceil(16)],
            cdef_stride,
            lr: [Vec::new(), Vec::new(), Vec::new()],
            lr_cols: [0; 3],
            lr_rows: [0; 3],
            mi_row_start: 0,
            mi_row_end: 0,
            mi_col_start: 0,
            mi_col_end: 0,
            // Con margen: una transformada de 64 puede salir del borde de la trama.
            above_level: [vec![0; mi_cols + 32], vec![0; mi_cols + 32], vec![0; mi_cols + 32]],
            above_dc: [vec![0; mi_cols + 32], vec![0; mi_cols + 32], vec![0; mi_cols + 32]],
            left_level: [vec![0; mi_rows + 32], vec![0; mi_rows + 32], vec![0; mi_rows + 32]],
            left_dc: [vec![0; mi_rows + 32], vec![0; mi_rows + 32], vec![0; mi_rows + 32]],
            above_palette: [vec![[0; 8]; mi_cols], vec![[0; 8]; mi_cols]],
            left_palette: [vec![[0; 8]; mi_rows], vec![[0; 8]; mi_rows]],
            current_q_index: h.base_q_idx,
            delta_lf: [0; 4],
            read_deltas: false,
            ref_sgr_xqd: [[0; 2]; 3],
            ref_lr_wiener: [[[0; 3]; 2]; 3],
            block_decoded: [vec![false; BD_STRIDE * BD_STRIDE], vec![false; BD_STRIDE * BD_STRIDE], vec![false; BD_STRIDE * BD_STRIDE]],
            cdf: Cdfs::new(h.base_q_idx),
            sd: SymbolDecoder::empty(),
            b: Block::default(),
            color_map_y: vec![0; MAP_STRIDE * MAP_STRIDE],
            color_map_uv: vec![0; MAP_STRIDE * MAP_STRIDE],
            quant: vec![0; 1024],
            coefs: vec![0; 64 * 64],
            pred: Vec::new(),
            intra: vec![0; 64 * 64],
            #[cfg(test)]
            cdef_peak: std::sync::atomic::AtomicU64::new(0),
        };
        for plane in 0..num_planes {
            if h.frame_restoration_type[plane] != RESTORE_NONE {
                let (sx, sy) = if plane == 0 { (0, 0) } else { (ssx, ssy) };
                let size = h.loop_restoration_size[plane];
                let rows = count_units(size, round2(h.frame_height as usize, sy));
                let cols = count_units(size, round2(h.frame_width as usize, sx));
                d.lr_rows[plane] = rows;
                d.lr_cols[plane] = cols;
                d.lr[plane] = vec![LrUnit::default(); rows * cols];
            }
        }
        d
    }

    #[inline]
    pub(crate) fn mi(&self, row: usize, col: usize) -> usize {
        (row * self.area.cols + col).wrapping_sub(self.area.off)
    }

    /// Bytes que reservan sus buferes (para comprobar `tile_bytes`). `lr_read` crece al leer: una
    /// entrada de 8 bytes por unidad, que `tile_bytes` cuenta con las unidades.
    #[cfg(test)]
    pub(crate) fn heap_bytes(&self) -> u64 {
        fn b<T>(v: &[Vec<T>]) -> usize {
            v.iter().map(|v| v.capacity() * size_of::<T>()).sum()
        }
        let planes: usize = self.cur.iter().map(|p| p.data.capacity() * 2).sum();
        let mi = b(std::slice::from_ref(&self.y_modes))
            + b(std::slice::from_ref(&self.uv_modes))
            + b(std::slice::from_ref(&self.skips))
            + b(std::slice::from_ref(&self.mi_sizes))
            + b(std::slice::from_ref(&self.segment_ids))
            + b(&self.palette_sizes)
            + b(std::slice::from_ref(&self.inter_tx_sizes))
            + b(std::slice::from_ref(&self.tx_types))
            + b(&self.lf_tx_sizes)
            + b(std::slice::from_ref(&self.delta_lfs))
            + b(std::slice::from_ref(&self.mvs));
        let ctx = b(std::slice::from_ref(&self.cdef_idx))
            + b(&self.lr)
            + b(&self.above_level)
            + b(&self.above_dc)
            + b(&self.left_level)
            + b(&self.left_dc)
            + b(&self.above_palette)
            + b(&self.left_palette)
            + b(&self.block_decoded)
            + b(std::slice::from_ref(&self.color_map_y))
            + b(std::slice::from_ref(&self.color_map_uv))
            + b(std::slice::from_ref(&self.quant))
            + b(std::slice::from_ref(&self.coefs))
            + b(std::slice::from_ref(&self.pred))
            + b(std::slice::from_ref(&self.intra))
            + size_of::<Cdfs>();
        (planes + mi + ctx) as u64
    }

    /// Indice de `lf_tx_sizes[plane]` del bloque (row, col) en coordenadas de ese plano.
    #[inline]
    pub(crate) fn lf_index(&self, plane: usize, row: usize, col: usize) -> usize {
        (row * self.area.cols + col).wrapping_sub(self.area.lf_off[plane])
    }

    /// Copia a esta trama lo que los filtros necesitan de una tesela decodificada aparte con
    /// [`Decoder::for_tile`]: sus muestras y sus datos por bloque.
    pub(crate) fn merge_tile(&mut self, t: &Decoder) {
        for (dst, src) in self.cur.iter_mut().zip(&t.cur) {
            let w = src.stride;
            for y in 0..src.rows {
                let at = dst.at(src.x0, src.y0 + y);
                dst.data[at..at + w].copy_from_slice(&src.data[y * w..(y + 1) * w]);
            }
        }
        let a = t.area;
        let rows = a.rows.min(self.mi_rows - a.row);
        let cols = a.cols.min(self.mi_cols - a.col);
        for y in 0..rows {
            let (s, d) = (y * a.cols, self.mi(a.row + y, a.col));
            self.skips[d..d + cols].copy_from_slice(&t.skips[s..s + cols]);
            self.mi_sizes[d..d + cols].copy_from_slice(&t.mi_sizes[s..s + cols]);
            self.segment_ids[d..d + cols].copy_from_slice(&t.segment_ids[s..s + cols]);
            self.lf_tx_sizes[0][d..d + cols].copy_from_slice(&t.lf_tx_sizes[0][s..s + cols]);
            if !self.delta_lfs.is_empty() {
                self.delta_lfs[d..d + cols].copy_from_slice(&t.delta_lfs[s..s + cols]);
            }
        }
        // Croma: lo que la tesela escribio de `lf_tx_sizes` en coordenadas de croma.
        for plane in 1..self.num_planes {
            let (r0, c0) = (a.row >> self.ssy, a.col >> self.ssx);
            let rows = a.rows.div_ceil(1 << self.ssy).min(((self.mi_rows + self.ssy) >> self.ssy) - r0);
            let cols = a.cols.div_ceil(1 << self.ssx).min(((self.mi_cols + self.ssx) >> self.ssx) - c0);
            for y in 0..rows {
                let (s, d) = (y * a.cols, self.lf_index(plane, r0 + y, c0));
                self.lf_tx_sizes[plane][d..d + cols].copy_from_slice(&t.lf_tx_sizes[plane][s..s + cols]);
            }
        }
        for r in (a.row >> 4)..(a.row + a.rows).div_ceil(16) {
            let k = r * self.cdef_stride;
            let (c0, c1) = (a.col >> 4, (a.col + a.cols).div_ceil(16));
            self.cdef_idx[k + c0..k + c1].copy_from_slice(&t.cdef_idx[k + c0..k + c1]);
        }
        for &(plane, k) in &t.lr_read {
            self.lr[usize::from(plane)][k as usize] = t.lr[usize::from(plane)][k as usize];
        }
    }

    pub(crate) fn is_inside(&self, r: isize, c: isize) -> bool {
        c >= self.mi_col_start as isize && c < self.mi_col_end as isize && r >= self.mi_row_start as isize && r < self.mi_row_end as isize
    }

    /// Decodifica una tesela (`decode_tile()`).
    pub(crate) fn decode_tile(&mut self, data: &'a [u8], tile_row: usize, tile_col: usize) -> Result<(), Error> {
        let h = self.h;
        self.mi_row_start = h.mi_row_starts[tile_row];
        self.mi_row_end = h.mi_row_starts[tile_row + 1];
        self.mi_col_start = h.mi_col_starts[tile_col];
        self.mi_col_end = h.mi_col_starts[tile_col + 1];
        self.current_q_index = h.base_q_idx;
        self.cdf = Cdfs::new(h.base_q_idx);
        self.sd = SymbolDecoder::new(data, h.disable_cdf_update)?;
        // clear_above_context()
        for p in 0..3 {
            self.above_level[p].fill(0);
            self.above_dc[p].fill(0);
        }
        self.delta_lf = [0; 4];
        for plane in 0..self.num_planes {
            for pass in 0..2 {
                self.ref_sgr_xqd[plane][pass] = SGRPROJ_XQD_MID[pass];
                self.ref_lr_wiener[plane][pass] = WIENER_TAPS_MID;
            }
        }
        let sb_size = if self.seq.use_128x128_superblock { BLOCK_128X128 } else { BLOCK_64X64 };
        let sb_size4 = usize::from(NUM_4X4_BLOCKS_WIDE[sb_size]);
        let mut r = self.mi_row_start;
        while r < self.mi_row_end {
            // clear_left_context()
            for p in 0..3 {
                self.left_level[p].fill(0);
                self.left_dc[p].fill(0);
            }
            let mut c = self.mi_col_start;
            while c < self.mi_col_end {
                self.read_deltas = h.delta_q_present;
                self.clear_cdef(r, c);
                self.clear_block_decoded(r, c, sb_size4);
                self.read_lr(r, c, sb_size);
                self.decode_partition(r, c, sb_size)?;
                c += sb_size4;
            }
            r += sb_size4;
        }
        if self.sd.overread() {
            return Err(Error::Truncated);
        }
        Ok(())
    }

    fn clear_cdef(&mut self, r: usize, c: usize) {
        let mut set = |rr: usize, cc: usize| {
            if rr < self.mi_rows && cc < self.mi_cols {
                self.cdef_idx[(rr >> 4) * self.cdef_stride + (cc >> 4)] = -1;
            }
        };
        set(r, c);
        if self.seq.use_128x128_superblock {
            set(r, c + 16);
            set(r + 16, c);
            set(r + 16, c + 16);
        }
    }

    fn clear_block_decoded(&mut self, r: usize, c: usize, sb_size4: usize) {
        for plane in 0..self.num_planes {
            let (sx, sy) = self.sub(plane);
            let sb_w4 = ((self.mi_col_end - c) >> sx) as isize;
            let sb_h4 = ((self.mi_row_end - r) >> sy) as isize;
            let bd = &mut self.block_decoded[plane];
            for y in -1..=((sb_size4 >> sy) as isize) {
                for x in -1..=((sb_size4 >> sx) as isize) {
                    let v = (y < 0 && x < sb_w4) || (x < 0 && y < sb_h4);
                    bd[bd_index(y, x)] = v;
                }
            }
            bd[bd_index((sb_size4 >> sy) as isize, -1)] = false;
        }
    }

    pub(crate) fn block_decoded(&self, plane: usize, y: isize, x: isize) -> bool {
        if !(-1..BD_STRIDE as isize - 1).contains(&y) || !(-1..BD_STRIDE as isize - 1).contains(&x) {
            return false;
        }
        self.block_decoded[plane][bd_index(y, x)]
    }

    pub(crate) fn set_block_decoded(&mut self, plane: usize, y: isize, x: isize) {
        if (-1..BD_STRIDE as isize - 1).contains(&y) && (-1..BD_STRIDE as isize - 1).contains(&x) {
            self.block_decoded[plane][bd_index(y, x)] = true;
        }
    }

    pub(crate) fn sub(&self, plane: usize) -> (usize, usize) {
        if plane == 0 { (0, 0) } else { (self.ssx, self.ssy) }
    }

    fn decode_partition(&mut self, r: usize, c: usize, bsize: usize) -> Result<(), Error> {
        if r >= self.mi_rows || c >= self.mi_cols {
            return Ok(());
        }
        let avail_u = self.is_inside(r as isize - 1, c as isize);
        let avail_l = self.is_inside(r as isize, c as isize - 1);
        let num4x4 = usize::from(NUM_4X4_BLOCKS_WIDE[bsize]);
        let half = num4x4 >> 1;
        let quarter = half >> 1;
        let has_rows = (r + half) < self.mi_rows;
        let has_cols = (c + half) < self.mi_cols;
        let partition = if bsize < BLOCK_8X8 {
            PARTITION_NONE
        } else {
            let bsl = usize::from(MI_WIDTH_LOG2[bsize]);
            let above = avail_u && usize::from(MI_WIDTH_LOG2[usize::from(self.mi_sizes[self.mi(r - 1, c)])]) < bsl;
            let left = avail_l && usize::from(MI_HEIGHT_LOG2[usize::from(self.mi_sizes[self.mi(r, c - 1)])]) < bsl;
            let ctx = usize::from(left) * 2 + usize::from(above);
            if has_rows && has_cols {
                let cdf = &mut self.cdf;
                match bsl {
                    1 => self.sd.symbol(&mut cdf.partition_w8[ctx]),
                    2 => self.sd.symbol(&mut cdf.partition_w16[ctx]),
                    3 => self.sd.symbol(&mut cdf.partition_w32[ctx]),
                    4 => self.sd.symbol(&mut cdf.partition_w64[ctx]),
                    _ => self.sd.symbol(&mut cdf.partition_w128[ctx]),
                }
            } else if has_cols || has_rows {
                let pcdf: &[u16] = match bsl {
                    2 => &self.cdf.partition_w16[ctx],
                    3 => &self.cdf.partition_w32[ctx],
                    4 => &self.cdf.partition_w64[ctx],
                    _ => &self.cdf.partition_w128[ctx],
                };
                let p = |k: usize| -> i32 {
                    let lo = if k == 0 { 0 } else { i32::from(pcdf[k - 1]) };
                    i32::from(pcdf[k]) - lo
                };
                let psum = if has_cols {
                    // split_or_horz
                    let mut s = p(PARTITION_VERT) + p(PARTITION_SPLIT) + p(PARTITION_HORZ_A) + p(PARTITION_VERT_A) + p(PARTITION_VERT_B);
                    if bsize != BLOCK_128X128 {
                        s += p(PARTITION_VERT_4);
                    }
                    s
                } else {
                    let mut s = p(PARTITION_HORZ) + p(PARTITION_SPLIT) + p(PARTITION_HORZ_A) + p(PARTITION_HORZ_B) + p(PARTITION_VERT_A);
                    if bsize != BLOCK_128X128 {
                        s += p(PARTITION_HORZ_4);
                    }
                    s
                };
                // Las CDF de la especificacion son crecientes: P(k) = cdf[k] - cdf[k-1].
                let mut tmp = [((1 << 15) - psum).clamp(0, 1 << 15) as u16, 1 << 15, 0];
                let split = self.sd.symbol(&mut tmp) == 1;
                if split {
                    PARTITION_SPLIT
                } else if has_cols {
                    PARTITION_HORZ
                } else {
                    PARTITION_VERT
                }
            } else {
                PARTITION_SPLIT
            }
        };
        let sub = usize::from(PARTITION_SUBSIZE[partition][bsize]);
        let split = usize::from(PARTITION_SUBSIZE[PARTITION_SPLIT][bsize]);
        if sub == BLOCK_INVALID {
            return Err(Error::Corrupt("particion invalida"));
        }
        // En 4:2:2 algunos tamanos no tienen croma: el flujo no puede usarlos.
        if self.num_planes > 1 && usize::from(SUBSAMPLED_SIZE[sub][self.ssx][self.ssy]) == BLOCK_INVALID {
            return Err(Error::Corrupt("bloque sin tamano de croma"));
        }
        match partition {
            PARTITION_NONE => self.decode_block(r, c, sub)?,
            PARTITION_HORZ => {
                self.decode_block(r, c, sub)?;
                if has_rows {
                    self.decode_block(r + half, c, sub)?;
                }
            }
            PARTITION_VERT => {
                self.decode_block(r, c, sub)?;
                if has_cols {
                    self.decode_block(r, c + half, sub)?;
                }
            }
            PARTITION_SPLIT => {
                self.decode_partition(r, c, sub)?;
                self.decode_partition(r, c + half, sub)?;
                self.decode_partition(r + half, c, sub)?;
                self.decode_partition(r + half, c + half, sub)?;
            }
            PARTITION_HORZ_A => {
                self.decode_block(r, c, split)?;
                self.decode_block(r, c + half, split)?;
                self.decode_block(r + half, c, sub)?;
            }
            PARTITION_HORZ_B => {
                self.decode_block(r, c, sub)?;
                self.decode_block(r + half, c, split)?;
                self.decode_block(r + half, c + half, split)?;
            }
            PARTITION_VERT_A => {
                self.decode_block(r, c, split)?;
                self.decode_block(r + half, c, split)?;
                self.decode_block(r, c + half, sub)?;
            }
            PARTITION_VERT_B => {
                self.decode_block(r, c, sub)?;
                self.decode_block(r, c + half, split)?;
                self.decode_block(r + half, c + half, split)?;
            }
            PARTITION_HORZ_4 => {
                for i in 0..4 {
                    let rr = r + quarter * i;
                    if i < 3 || rr < self.mi_rows {
                        self.decode_block(rr, c, sub)?;
                    }
                }
            }
            _ => {
                for i in 0..4 {
                    let cc = c + quarter * i;
                    if i < 3 || cc < self.mi_cols {
                        self.decode_block(r, cc, sub)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn decode_block(&mut self, r: usize, c: usize, sub: usize) -> Result<(), Error> {
        let bw4 = usize::from(NUM_4X4_BLOCKS_WIDE[sub]);
        let bh4 = usize::from(NUM_4X4_BLOCKS_HIGH[sub]);
        let (ssx, ssy) = (self.ssx == 1, self.ssy == 1);
        let has_chroma = if (bh4 == 1 && ssy && (r & 1) == 0) || (bw4 == 1 && ssx && (c & 1) == 0) { false } else { self.num_planes > 1 };
        let avail_u = self.is_inside(r as isize - 1, c as isize);
        let avail_l = self.is_inside(r as isize, c as isize - 1);
        let mut avail_u_chroma = avail_u;
        let mut avail_l_chroma = avail_l;
        if has_chroma {
            if ssy && bh4 == 1 {
                avail_u_chroma = self.is_inside(r as isize - 2, c as isize);
            }
            if ssx && bw4 == 1 {
                avail_l_chroma = self.is_inside(r as isize, c as isize - 2);
            }
        } else {
            avail_u_chroma = false;
            avail_l_chroma = false;
        }
        self.b = Block { mi_row: r, mi_col: c, mi_size: sub, bw4, bh4, has_chroma, avail_u, avail_l, avail_u_chroma, avail_l_chroma, ..Block::default() };
        self.intra_frame_mode_info()?;
        self.palette_tokens();
        self.read_block_tx_size();
        if self.b.skip {
            self.reset_block_context();
        }
        // Lo que guardan los bloques para sus vecinos.
        let rows = bh4.min(self.mi_rows - r);
        let cols = bw4.min(self.mi_cols - c);
        let b = &self.b;
        for y in 0..rows {
            for x in 0..cols {
                let i = self.mi(r + y, c + x);
                self.y_modes[i] = b.y_mode as u8;
                if has_chroma {
                    self.uv_modes[i] = b.uv_mode as u8;
                }
                self.skips[i] = b.skip;
                self.mi_sizes[i] = sub as u8;
                self.segment_ids[i] = b.segment_id as u8;
                self.palette_sizes[0][i] = b.palette_size_y as u8;
                self.palette_sizes[1][i] = b.palette_size_uv as u8;
                if let Some(d) = self.delta_lfs.get_mut(i) {
                    *d = self.delta_lf.map(|v| v as i8);
                }
                if let Some(m) = self.mvs.get_mut(i) {
                    // |mv| < 1 << 14, comprobado en `assign_intrabc_mv`.
                    *m = if b.is_inter { b.mv.map(|v| v as i16) } else { MV_INTRA };
                }
            }
        }
        for x in 0..cols {
            self.above_palette[0][c + x] = b.palette_y;
            self.above_palette[1][c + x] = b.palette_u;
        }
        for y in 0..rows {
            self.left_palette[0][r + y] = b.palette_y;
            self.left_palette[1][r + y] = b.palette_u;
        }
        if self.b.is_inter {
            self.predict_intrabc();
        }
        self.residual()?;
        Ok(())
    }

    fn reset_block_context(&mut self) {
        let planes = if self.b.has_chroma { 3 } else { 1 };
        for plane in 0..planes {
            let (sx, sy) = self.sub(plane);
            let c0 = self.b.mi_col >> sx;
            let c1 = ((self.b.mi_col + self.b.bw4) >> sx).min(self.mi_cols);
            for i in c0..c1 {
                self.above_level[plane][i] = 0;
                self.above_dc[plane][i] = 0;
            }
            let r0 = self.b.mi_row >> sy;
            let r1 = ((self.b.mi_row + self.b.bh4) >> sy).min(self.mi_rows);
            for i in r0..r1 {
                self.left_level[plane][i] = 0;
                self.left_dc[plane][i] = 0;
            }
        }
    }

    fn intra_frame_mode_info(&mut self) -> Result<(), Error> {
        let h = self.h;
        if h.seg_id_pre_skip {
            self.intra_segment_id();
        }
        // read_skip()
        if h.seg_id_pre_skip && h.seg_feature_active(self.b.segment_id, SEG_LVL_SKIP) {
            self.b.skip = true;
        } else {
            let (r, c) = (self.b.mi_row, self.b.mi_col);
            let mut ctx = 0;
            if self.b.avail_u && self.skips[self.mi(r - 1, c)] {
                ctx += 1;
            }
            if self.b.avail_l && self.skips[self.mi(r, c - 1)] {
                ctx += 1;
            }
            self.b.skip = self.sd.symbol(&mut self.cdf.skip[ctx]) == 1;
        }
        if !h.seg_id_pre_skip {
            self.intra_segment_id();
        }
        self.b.lossless = h.lossless_array[self.b.segment_id];
        self.read_cdef();
        self.read_delta_qindex();
        self.read_delta_lf();
        self.read_deltas = false;
        if h.allow_intrabc && self.sd.symbol(&mut self.cdf.intrabc) == 1 {
            // Modos DC, sin paleta, filtro bilineal y vector entero.
            self.b.is_inter = true;
            return self.assign_intrabc_mv();
        }
        // intra_frame_y_mode
        let (r, c) = (self.b.mi_row, self.b.mi_col);
        let above = if self.b.avail_u { usize::from(self.y_modes[self.mi(r - 1, c)]) } else { DC_PRED };
        let left = if self.b.avail_l { usize::from(self.y_modes[self.mi(r, c - 1)]) } else { DC_PRED };
        let actx = usize::from(INTRA_MODE_CONTEXT[above]);
        let lctx = usize::from(INTRA_MODE_CONTEXT[left]);
        self.b.y_mode = self.sd.symbol(&mut self.cdf.y_mode[actx][lctx]);
        let mi_size = self.b.mi_size;
        if mi_size >= BLOCK_8X8 && is_directional(self.b.y_mode) {
            let s = self.sd.symbol(&mut self.cdf.angle_delta[self.b.y_mode - V_PRED]);
            self.b.angle_delta_y = s as i32 - MAX_ANGLE_DELTA as i32;
        }
        if self.b.has_chroma {
            let cfl_allowed = if self.b.lossless && usize::from(SUBSAMPLED_SIZE[mi_size][self.ssx][self.ssy]) == BLOCK_4X4 {
                true
            } else {
                !self.b.lossless && block_width(mi_size).max(block_height(mi_size)) <= 32
            };
            self.b.uv_mode = if cfl_allowed {
                self.sd.symbol(&mut self.cdf.uv_mode_cfl_allowed[self.b.y_mode])
            } else {
                self.sd.symbol(&mut self.cdf.uv_mode_cfl_not_allowed[self.b.y_mode])
            };
            if self.b.uv_mode == UV_CFL_PRED {
                self.read_cfl_alphas();
            }
            if mi_size >= BLOCK_8X8 && is_directional(self.b.uv_mode) {
                let s = self.sd.symbol(&mut self.cdf.angle_delta[self.b.uv_mode - V_PRED]);
                self.b.angle_delta_uv = s as i32 - MAX_ANGLE_DELTA as i32;
            }
        }
        if mi_size >= BLOCK_8X8 && block_width(mi_size) <= 64 && block_height(mi_size) <= 64 && h.allow_screen_content_tools {
            self.palette_mode_info();
        }
        // filter_intra_mode_info()
        if self.seq.enable_filter_intra && self.b.y_mode == DC_PRED && self.b.palette_size_y == 0 && block_width(mi_size).max(block_height(mi_size)) <= 32 {
            self.b.use_filter_intra = self.sd.symbol(&mut self.cdf.filter_intra[mi_size]) == 1;
            if self.b.use_filter_intra {
                self.b.filter_intra_mode = self.sd.symbol(&mut self.cdf.filter_intra_mode);
            }
        }
        Ok(())
    }

    fn intra_segment_id(&mut self) {
        if self.h.segmentation_enabled {
            self.read_segment_id();
        } else {
            self.b.segment_id = 0;
        }
    }

    fn read_segment_id(&mut self) {
        let (r, c) = (self.b.mi_row, self.b.mi_col);
        let (au, al) = (self.b.avail_u, self.b.avail_l);
        let prev_ul = if au && al { i32::from(self.segment_ids[self.mi(r - 1, c - 1)]) } else { -1 };
        let prev_u = if au { i32::from(self.segment_ids[self.mi(r - 1, c)]) } else { -1 };
        let prev_l = if al { i32::from(self.segment_ids[self.mi(r, c - 1)]) } else { -1 };
        let pred = if prev_u == -1 {
            if prev_l == -1 { 0 } else { prev_l }
        } else if prev_l == -1 || prev_ul == prev_u {
            prev_u
        } else {
            prev_l
        };
        if self.b.skip {
            self.b.segment_id = pred as usize;
            return;
        }
        let ctx = if prev_ul < 0 {
            0
        } else if prev_ul == prev_u && prev_ul == prev_l {
            2
        } else if prev_ul == prev_u || prev_ul == prev_l || prev_u == prev_l {
            1
        } else {
            0
        };
        let s = self.sd.symbol(&mut self.cdf.segment_id[ctx]) as i32;
        let max = self.h.last_active_seg_id as i32 + 1;
        let id = neg_deinterleave(s, pred, max);
        self.b.segment_id = id.clamp(0, MAX_SEGMENTS as i32 - 1) as usize;
    }

    fn read_cdef(&mut self) {
        if self.b.skip || self.h.coded_lossless || !self.seq.enable_cdef || self.h.allow_intrabc {
            return;
        }
        let r = self.b.mi_row & !15;
        let c = self.b.mi_col & !15;
        let idx = (r >> 4) * self.cdef_stride + (c >> 4);
        if self.cdef_idx[idx] == -1 {
            let v = self.sd.literal(self.h.cdef_bits) as i8;
            self.cdef_idx[idx] = v;
            let w4 = self.b.bw4;
            let h4 = self.b.bh4;
            let mut i = r;
            while i < r + h4 {
                let mut j = c;
                while j < c + w4 {
                    if i < self.mi_rows && j < self.mi_cols {
                        self.cdef_idx[(i >> 4) * self.cdef_stride + (j >> 4)] = v;
                    }
                    j += 16;
                }
                i += 16;
            }
        }
    }

    fn sb_size(&self) -> usize {
        if self.seq.use_128x128_superblock { BLOCK_128X128 } else { BLOCK_64X64 }
    }

    fn read_delta_qindex(&mut self) {
        if self.b.mi_size == self.sb_size() && self.b.skip {
            return;
        }
        if self.read_deltas {
            let mut abs = self.sd.symbol(&mut self.cdf.delta_q) as i32;
            if abs == DELTA_Q_SMALL as i32 {
                let rem_bits = self.sd.literal(3) + 1;
                let abs_bits = self.sd.literal(rem_bits) as i32;
                abs = abs_bits + (1 << rem_bits) + 1;
            }
            if abs != 0 {
                let sign = self.sd.literal(1) == 1;
                let reduced = if sign { -abs } else { abs };
                self.current_q_index = (self.current_q_index + (reduced << self.h.delta_q_res)).clamp(1, 255);
            }
        }
    }

    fn read_delta_lf(&mut self) {
        if self.b.mi_size == self.sb_size() && self.b.skip {
            return;
        }
        if self.read_deltas && self.h.delta_lf_present {
            let count = if self.h.delta_lf_multi { if self.num_planes > 1 { FRAME_LF_COUNT } else { FRAME_LF_COUNT - 2 } } else { 1 };
            for i in 0..count {
                let abs = if self.h.delta_lf_multi { self.sd.symbol(&mut self.cdf.delta_lf_multi[i]) } else { self.sd.symbol(&mut self.cdf.delta_lf) } as i32;
                let abs = if abs == DELTA_LF_SMALL as i32 {
                    let n = self.sd.literal(3) + 1;
                    let bits = self.sd.literal(n) as i32;
                    bits + (1 << n) + 1
                } else {
                    abs
                };
                if abs != 0 {
                    let sign = self.sd.literal(1) == 1;
                    let reduced = if sign { -abs } else { abs };
                    let m = MAX_LOOP_FILTER as i32;
                    self.delta_lf[i] = (self.delta_lf[i] + (reduced << self.h.delta_lf_res)).clamp(-m, m);
                }
            }
        }
    }

    fn read_cfl_alphas(&mut self) {
        let signs = self.sd.symbol(&mut self.cdf.cfl_sign);
        let sign_u = (signs + 1) / 3;
        let sign_v = (signs + 1) % 3;
        self.b.cfl_alpha_u = 0;
        self.b.cfl_alpha_v = 0;
        if sign_u != CFL_SIGN_ZERO {
            let ctx = (sign_u - 1) * 3 + sign_v;
            let a = 1 + self.sd.symbol(&mut self.cdf.cfl_alpha[ctx]) as i32;
            self.b.cfl_alpha_u = if sign_u == CFL_SIGN_NEG { -a } else { a };
        }
        if sign_v != CFL_SIGN_ZERO {
            let ctx = (sign_v - 1) * 3 + sign_u;
            let a = 1 + self.sd.symbol(&mut self.cdf.cfl_alpha[ctx]) as i32;
            self.b.cfl_alpha_v = if sign_v == CFL_SIGN_NEG { -a } else { a };
        }
    }

    fn palette_cdf_symbol(&mut self, uv: bool, n: usize, ctx: usize) -> usize {
        let c = &mut self.cdf;
        let sd = &mut self.sd;
        if uv {
            match n {
                2 => sd.symbol(&mut c.palette_uv_color_2[ctx]),
                3 => sd.symbol(&mut c.palette_uv_color_3[ctx]),
                4 => sd.symbol(&mut c.palette_uv_color_4[ctx]),
                5 => sd.symbol(&mut c.palette_uv_color_5[ctx]),
                6 => sd.symbol(&mut c.palette_uv_color_6[ctx]),
                7 => sd.symbol(&mut c.palette_uv_color_7[ctx]),
                _ => sd.symbol(&mut c.palette_uv_color_8[ctx]),
            }
        } else {
            match n {
                2 => sd.symbol(&mut c.palette_y_color_2[ctx]),
                3 => sd.symbol(&mut c.palette_y_color_3[ctx]),
                4 => sd.symbol(&mut c.palette_y_color_4[ctx]),
                5 => sd.symbol(&mut c.palette_y_color_5[ctx]),
                6 => sd.symbol(&mut c.palette_y_color_6[ctx]),
                7 => sd.symbol(&mut c.palette_y_color_7[ctx]),
                _ => sd.symbol(&mut c.palette_y_color_8[ctx]),
            }
        }
    }

    fn palette_cache(&self, plane: usize) -> ([u16; 16], usize) {
        let (r, c) = (self.b.mi_row, self.b.mi_col);
        let above_n = if !(r * MI_SIZE).is_multiple_of(64) { usize::from(self.palette_sizes[plane][self.mi(r - 1, c)]) } else { 0 };
        let left_n = if self.b.avail_l { usize::from(self.palette_sizes[plane][self.mi(r, c - 1)]) } else { 0 };
        let above = &self.above_palette[plane][c];
        let left = &self.left_palette[plane][r];
        let mut cache = [0u16; 16];
        let mut n = 0;
        let (mut ai, mut li) = (0, 0);
        let push = |v: u16, cache: &mut [u16; 16], n: &mut usize| {
            if *n == 0 || v != cache[*n - 1] {
                cache[*n] = v;
                *n += 1;
            }
        };
        while ai < above_n && li < left_n {
            let (a, l) = (above[ai], left[li]);
            if l < a {
                push(l, &mut cache, &mut n);
                li += 1;
            } else {
                push(a, &mut cache, &mut n);
                ai += 1;
                if l == a {
                    li += 1;
                }
            }
        }
        while ai < above_n {
            push(above[ai], &mut cache, &mut n);
            ai += 1;
        }
        while li < left_n {
            push(left[li], &mut cache, &mut n);
            li += 1;
        }
        (cache, n)
    }

    fn palette_mode_info(&mut self) {
        let mi_size = self.b.mi_size;
        let bsize_ctx = usize::from(MI_WIDTH_LOG2[mi_size]) + usize::from(MI_HEIGHT_LOG2[mi_size]) - 2;
        let bd = self.bit_depth;
        let max_val = (1i32 << bd) - 1;
        let (r, c) = (self.b.mi_row, self.b.mi_col);
        if self.b.y_mode == DC_PRED {
            let mut ctx = 0;
            if self.b.avail_u && self.palette_sizes[0][self.mi(r - 1, c)] > 0 {
                ctx += 1;
            }
            if self.b.avail_l && self.palette_sizes[0][self.mi(r, c - 1)] > 0 {
                ctx += 1;
            }
            if self.sd.symbol(&mut self.cdf.palette_y_mode[bsize_ctx][ctx]) == 1 {
                let n = self.sd.symbol(&mut self.cdf.palette_y_size[bsize_ctx]) + 2;
                self.b.palette_size_y = n;
                let (cache, cache_n) = self.palette_cache(0);
                let mut colors = [0u16; 8];
                let mut idx = 0;
                let mut i = 0;
                while i < cache_n && idx < n {
                    if self.sd.literal(1) == 1 {
                        colors[idx] = cache[i];
                        idx += 1;
                    }
                    i += 1;
                }
                if idx < n {
                    colors[idx] = self.sd.literal(bd) as u16;
                    idx += 1;
                }
                let mut palette_bits = 0;
                if idx < n {
                    let min_bits = bd - 3;
                    palette_bits = min_bits + self.sd.literal(2);
                }
                while idx < n {
                    let delta = self.sd.literal(palette_bits) as i32 + 1;
                    let v = (i32::from(colors[idx - 1]) + delta).clamp(0, max_val);
                    colors[idx] = v as u16;
                    let range = (1i32 << bd) - v - 1;
                    palette_bits = palette_bits.min(crate::bits::ceil_log2(range.max(0) as u32));
                    idx += 1;
                }
                colors[..n].sort_unstable();
                self.b.palette_y = colors;
            }
        }
        if self.b.has_chroma && self.b.uv_mode == DC_PRED {
            let ctx = usize::from(self.b.palette_size_y > 0);
            if self.sd.symbol(&mut self.cdf.palette_uv_mode[ctx]) == 1 {
                let n = self.sd.symbol(&mut self.cdf.palette_uv_size[bsize_ctx]) + 2;
                self.b.palette_size_uv = n;
                let (cache, cache_n) = self.palette_cache(1);
                let mut colors = [0u16; 8];
                let mut idx = 0;
                let mut i = 0;
                while i < cache_n && idx < n {
                    if self.sd.literal(1) == 1 {
                        colors[idx] = cache[i];
                        idx += 1;
                    }
                    i += 1;
                }
                if idx < n {
                    colors[idx] = self.sd.literal(bd) as u16;
                    idx += 1;
                }
                let mut palette_bits = 0;
                if idx < n {
                    palette_bits = bd - 3 + self.sd.literal(2);
                }
                while idx < n {
                    let delta = self.sd.literal(palette_bits) as i32;
                    let v = (i32::from(colors[idx - 1]) + delta).clamp(0, max_val);
                    colors[idx] = v as u16;
                    let range = (1i32 << bd) - v;
                    palette_bits = palette_bits.min(crate::bits::ceil_log2(range.max(0) as u32));
                    idx += 1;
                }
                colors[..n].sort_unstable();
                self.b.palette_u = colors;
                // Colores de V.
                let mut v = [0u16; 8];
                if self.sd.literal(1) == 1 {
                    let min_bits = bd - 4;
                    let max = 1i32 << bd;
                    let bits = min_bits + self.sd.literal(2);
                    v[0] = self.sd.literal(bd) as u16;
                    for idx in 1..n {
                        let mut delta = self.sd.literal(bits) as i32;
                        if delta != 0 && self.sd.literal(1) == 1 {
                            delta = -delta;
                        }
                        let mut val = i32::from(v[idx - 1]) + delta;
                        if val < 0 {
                            val += max;
                        }
                        if val >= max {
                            val -= max;
                        }
                        v[idx] = val.clamp(0, max_val) as u16;
                    }
                } else {
                    for item in v.iter_mut().take(n) {
                        *item = self.sd.literal(bd) as u16;
                    }
                }
                self.b.palette_v = v;
            }
        }
    }

    fn palette_tokens(&mut self) {
        let mi_size = self.b.mi_size;
        let mut block_h = block_height(mi_size);
        let mut block_w = block_width(mi_size);
        let mut on_h = block_h.min((self.mi_rows - self.b.mi_row) * MI_SIZE);
        let mut on_w = block_w.min((self.mi_cols - self.b.mi_col) * MI_SIZE);
        if self.b.palette_size_y > 0 {
            let n = self.b.palette_size_y;
            let mut map = std::mem::take(&mut self.color_map_y);
            self.color_map(&mut map, n, false, block_w, block_h, on_w, on_h);
            self.color_map_y = map;
        }
        if self.b.palette_size_uv > 0 {
            let n = self.b.palette_size_uv;
            block_h >>= self.ssy;
            block_w >>= self.ssx;
            on_h >>= self.ssy;
            on_w >>= self.ssx;
            if block_w < 4 {
                block_w += 2;
                on_w += 2;
            }
            if block_h < 4 {
                block_h += 2;
                on_h += 2;
            }
            let mut map = std::mem::take(&mut self.color_map_uv);
            self.color_map(&mut map, n, true, block_w, block_h, on_w, on_h);
            self.color_map_uv = map;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn color_map(&mut self, map: &mut [u8], n: usize, uv: bool, bw: usize, bh: usize, on_w: usize, on_h: usize) {
        map[0] = self.sd.ns(n as u32) as u8;
        for i in 1..(on_h + on_w - 1) {
            let hi = i.min(on_w - 1);
            let lo = (i + 1).saturating_sub(on_h);
            let mut j = hi as isize;
            while j >= lo as isize {
                let (r, c) = (i - j as usize, j as usize);
                let (order, hash) = color_context(map, r, c, n);
                let ctx = PALETTE_COLOR_CONTEXT[hash].max(0) as usize;
                let s = self.palette_cdf_symbol(uv, n, ctx);
                map[r * MAP_STRIDE + c] = order[s.min(7)];
                j -= 1;
            }
        }
        for i in 0..on_h {
            for j in on_w..bw {
                map[i * MAP_STRIDE + j] = map[i * MAP_STRIDE + on_w - 1];
            }
        }
        for i in on_h..bh {
            for j in 0..bw {
                map[i * MAP_STRIDE + j] = map[(on_h - 1) * MAP_STRIDE + j];
            }
        }
    }

    /// `read_block_tx_size()`: los bloques intrabc con residuo leen un arbol de transformadas.
    fn read_block_tx_size(&mut self) {
        let (r, c, bw4, bh4) = (self.b.mi_row, self.b.mi_col, self.b.bw4, self.b.bh4);
        let mi_size = self.b.mi_size;
        if self.h.tx_mode == TX_MODE_SELECT && mi_size > BLOCK_4X4 && self.b.is_inter && !self.b.skip && !self.b.lossless {
            let max = usize::from(MAX_TX_SIZE_RECT[mi_size]);
            let tw4 = usize::from(TX_WIDTH[max]) / MI_SIZE;
            let th4 = usize::from(TX_HEIGHT[max]) / MI_SIZE;
            for row in (r..r + bh4).step_by(th4) {
                for col in (c..c + bw4).step_by(tw4) {
                    self.read_var_tx_size(row, col, max, 0);
                }
            }
        } else {
            self.read_tx_size(!self.b.skip || !self.b.is_inter);
            for row in r..(r + bh4).min(self.mi_rows) {
                for col in c..(c + bw4).min(self.mi_cols) {
                    let k = self.mi(row, col);
                    self.inter_tx_sizes[k] = self.b.tx_size as u8;
                }
            }
        }
    }

    fn read_var_tx_size(&mut self, row: usize, col: usize, tx: usize, depth: usize) {
        if row >= self.mi_rows || col >= self.mi_cols {
            return;
        }
        let split = if tx == TX_4X4 || depth == MAX_VARTX_DEPTH {
            false
        } else {
            let above = self.above_tx_width(row, col) < usize::from(TX_WIDTH[tx]);
            let left = self.left_tx_height(row, col) < usize::from(TX_HEIGHT[tx]);
            let size = block_width(self.b.mi_size).max(block_height(self.b.mi_size)).min(64);
            let max = find_tx_size(size, size);
            let ctx = usize::from(usize::from(TX_SIZE_SQR_UP[tx]) != max) * 3 + (TX_SIZES - 1 - max) * 6 + usize::from(above) + usize::from(left);
            self.sd.symbol(&mut self.cdf.txfm_split[ctx]) == 1
        };
        let w4 = usize::from(TX_WIDTH[tx]) / MI_SIZE;
        let h4 = usize::from(TX_HEIGHT[tx]) / MI_SIZE;
        if split {
            let sub = usize::from(SPLIT_TX_SIZE[tx]);
            let step_w = usize::from(TX_WIDTH[sub]) / MI_SIZE;
            let step_h = usize::from(TX_HEIGHT[sub]) / MI_SIZE;
            for i in (0..h4).step_by(step_h) {
                for j in (0..w4).step_by(step_w) {
                    self.read_var_tx_size(row + i, col + j, sub, depth + 1);
                }
            }
        } else {
            for i in row..(row + h4).min(self.mi_rows) {
                for j in col..(col + w4).min(self.mi_cols) {
                    let k = self.mi(i, j);
                    self.inter_tx_sizes[k] = tx as u8;
                }
            }
            self.b.tx_size = tx;
        }
    }

    /// Bloque intrabc en `(row, col)`, que ya esta decodificado.
    fn is_inter_at(&self, row: usize, col: usize) -> bool {
        self.intrabc_mv(row, col).is_some()
    }

    /// `get_above_tx_width()`.
    fn above_tx_width(&self, row: usize, col: usize) -> usize {
        if row == self.b.mi_row {
            if !self.b.avail_u {
                return 64;
            }
            let k = self.mi(row - 1, col);
            if self.skips[k] && self.is_inter_at(row - 1, col) {
                return block_width(usize::from(self.mi_sizes[k]));
            }
        }
        usize::from(TX_WIDTH[usize::from(self.inter_tx_sizes[self.mi(row - 1, col)])])
    }

    /// `get_left_tx_height()`.
    fn left_tx_height(&self, row: usize, col: usize) -> usize {
        if col == self.b.mi_col {
            if !self.b.avail_l {
                return 64;
            }
            let k = self.mi(row, col - 1);
            if self.skips[k] && self.is_inter_at(row, col - 1) {
                return block_height(usize::from(self.mi_sizes[k]));
            }
        }
        usize::from(TX_HEIGHT[usize::from(self.inter_tx_sizes[self.mi(row, col - 1)])])
    }

    fn read_tx_size(&mut self, allow_select: bool) {
        let mi_size = self.b.mi_size;
        if self.b.lossless {
            self.b.tx_size = TX_4X4;
            return;
        }
        let max_rect = usize::from(MAX_TX_SIZE_RECT[mi_size]);
        let max_depth = usize::from(MAX_TX_DEPTH[mi_size]);
        self.b.tx_size = max_rect;
        if mi_size > BLOCK_4X4 && allow_select && self.h.tx_mode == TX_MODE_SELECT {
            let (r, c) = (self.b.mi_row, self.b.mi_col);
            let max_w = usize::from(TX_WIDTH[max_rect]);
            let max_h = usize::from(TX_HEIGHT[max_rect]);
            let above_w = if !self.b.avail_u {
                0
            } else if self.is_inter_at(r - 1, c) {
                block_width(usize::from(self.mi_sizes[self.mi(r - 1, c)]))
            } else {
                self.above_tx_width(r, c)
            };
            let left_h = if !self.b.avail_l {
                0
            } else if self.is_inter_at(r, c - 1) {
                block_height(usize::from(self.mi_sizes[self.mi(r, c - 1)]))
            } else {
                self.left_tx_height(r, c)
            };
            let ctx = usize::from(above_w >= max_w) + usize::from(left_h >= max_h);
            let depth = match max_depth {
                4 => self.sd.symbol(&mut self.cdf.tx_64x64[ctx]),
                3 => self.sd.symbol(&mut self.cdf.tx_32x32[ctx]),
                2 => self.sd.symbol(&mut self.cdf.tx_16x16[ctx]),
                _ => self.sd.symbol(&mut self.cdf.tx_8x8[ctx]),
            };
            for _ in 0..depth {
                self.b.tx_size = usize::from(SPLIT_TX_SIZE[self.b.tx_size]);
            }
        }
    }

    fn read_lr(&mut self, r: usize, c: usize, bsize: usize) {
        let w = usize::from(NUM_4X4_BLOCKS_WIDE[bsize]);
        let hh = usize::from(NUM_4X4_BLOCKS_HIGH[bsize]);
        for plane in 0..self.num_planes {
            if self.h.frame_restoration_type[plane] == RESTORE_NONE {
                continue;
            }
            let (sx, sy) = self.sub(plane);
            let unit = self.h.loop_restoration_size[plane];
            let unit_rows = self.lr_rows[plane];
            let unit_cols = self.lr_cols[plane];
            let row_start = (r * (MI_SIZE >> sy)).div_ceil(unit);
            let row_end = unit_rows.min(((r + hh) * (MI_SIZE >> sy)).div_ceil(unit));
            let num = MI_SIZE >> sx;
            let col_start = (c * num).div_ceil(unit);
            let col_end = unit_cols.min(((c + w) * num).div_ceil(unit));
            for ur in row_start..row_end {
                for uc in col_start..col_end {
                    self.read_lr_unit(plane, ur, uc);
                }
            }
        }
    }

    fn read_lr_unit(&mut self, plane: usize, row: usize, col: usize) {
        let kind = match self.h.frame_restoration_type[plane] {
            RESTORE_WIENER => {
                if self.sd.symbol(&mut self.cdf.use_wiener) == 1 {
                    RESTORE_WIENER
                } else {
                    RESTORE_NONE
                }
            }
            RESTORE_SGRPROJ => {
                if self.sd.symbol(&mut self.cdf.use_sgrproj) == 1 {
                    RESTORE_SGRPROJ
                } else {
                    RESTORE_NONE
                }
            }
            _ => self.sd.symbol(&mut self.cdf.restoration_type),
        };
        let mut u = LrUnit { kind: kind as u8, ..LrUnit::default() };
        if kind == RESTORE_WIENER {
            for pass in 0..2 {
                let first = if plane > 0 { 1 } else { 0 };
                for j in first..3 {
                    let min = WIENER_TAPS_MIN[j];
                    let max = WIENER_TAPS_MAX[j];
                    let k = WIENER_TAPS_K[j];
                    let v = self.signed_subexp_bool(min, max + 1, k, self.ref_lr_wiener[plane][pass][j]);
                    u.wiener[pass][j] = v;
                    self.ref_lr_wiener[plane][pass][j] = v;
                }
            }
        } else if kind == RESTORE_SGRPROJ {
            let set = self.sd.literal(SGRPROJ_PARAMS_BITS as u32) as usize;
            u.sgr_set = set as u8;
            for i in 0..2 {
                let radius = SGR_PARAMS[set][i * 2];
                let min = SGRPROJ_XQD_MIN[i];
                let max = SGRPROJ_XQD_MAX[i];
                let v = if radius != 0 {
                    self.signed_subexp_bool(min, max + 1, SGRPROJ_PRJ_SUBEXP_K as u32, self.ref_sgr_xqd[plane][i])
                } else if i == 1 {
                    ((1 << SGRPROJ_PRJ_BITS) - self.ref_sgr_xqd[plane][0]).clamp(min, max)
                } else {
                    0
                };
                u.sgr_xqd[i] = v;
                self.ref_sgr_xqd[plane][i] = v;
            }
        }
        let cols = self.lr_cols[plane];
        self.lr[plane][row * cols + col] = u;
        self.lr_read.push((plane as u8, (row * cols + col) as u32));
    }

    fn signed_subexp_bool(&mut self, low: i32, high: i32, k: u32, r: i32) -> i32 {
        let mx = high - low;
        let r = r - low;
        let v = self.subexp_bool(mx, k);
        let x = if (r << 1) <= mx { inverse_recenter(r, v) } else { mx - 1 - inverse_recenter(mx - 1 - r, v) };
        x + low
    }

    fn subexp_bool(&mut self, num_syms: i32, k: u32) -> i32 {
        let mut i = 0;
        let mut mk = 0;
        loop {
            let b2 = if i > 0 { k + i - 1 } else { k };
            let a = 1 << b2;
            if num_syms <= mk + 3 * a {
                return self.sd.ns((num_syms - mk) as u32) as i32 + mk;
            }
            if self.sd.literal(1) == 1 {
                i += 1;
                mk += a;
            } else {
                return self.sd.literal(b2) as i32 + mk;
            }
        }
    }
}

/// `find_tx_size()`.
pub(crate) fn find_tx_size(w: usize, h: usize) -> usize {
    (0..TX_SIZES_ALL).find(|&t| usize::from(TX_WIDTH[t]) == w && usize::from(TX_HEIGHT[t]) == h).unwrap_or(TX_4X4)
}

fn bd_index(y: isize, x: isize) -> usize {
    ((y + 1) as usize) * BD_STRIDE + (x + 1) as usize
}

pub(crate) fn round2(x: usize, n: usize) -> usize {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

pub(crate) fn count_units(unit: usize, size: usize) -> usize {
    ((size + (unit >> 1)) / unit).max(1)
}

fn inverse_recenter(r: i32, v: i32) -> i32 {
    if v > 2 * r {
        v
    } else if v & 1 == 1 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

pub(crate) fn neg_deinterleave(diff: i32, r: i32, max: i32) -> i32 {
    if r == 0 {
        return diff;
    }
    if r >= max - 1 {
        return max - diff - 1;
    }
    if 2 * r < max {
        if diff <= 2 * r {
            if diff & 1 == 1 {
                return r + ((diff + 1) >> 1);
            }
            return r - (diff >> 1);
        }
        diff
    } else {
        if diff <= 2 * (max - r - 1) {
            if diff & 1 == 1 {
                return r + ((diff + 1) >> 1);
            }
            return r - (diff >> 1);
        }
        max - (diff + 1)
    }
}

/// `get_palette_color_context()`: orden de colores y hash del contexto.
fn color_context(map: &[u8], r: usize, c: usize, n: usize) -> ([u8; 8], usize) {
    let mut scores = [0u32; 8];
    let mut order = [0u8, 1, 2, 3, 4, 5, 6, 7];
    if c > 0 {
        scores[usize::from(map[r * MAP_STRIDE + c - 1]) & 7] += 2;
    }
    if r > 0 && c > 0 {
        scores[usize::from(map[(r - 1) * MAP_STRIDE + c - 1]) & 7] += 1;
    }
    if r > 0 {
        scores[usize::from(map[(r - 1) * MAP_STRIDE + c]) & 7] += 2;
    }
    for i in 0..PALETTE_NUM_NEIGHBORS {
        let mut max_score = scores[i];
        let mut max_idx = i;
        for j in (i + 1)..n {
            if scores[j] > max_score {
                max_score = scores[j];
                max_idx = j;
            }
        }
        if max_idx != i {
            let max_score = scores[max_idx];
            let max_order = order[max_idx];
            for k in ((i + 1)..=max_idx).rev() {
                scores[k] = scores[k - 1];
                order[k] = order[k - 1];
            }
            scores[i] = max_score;
            order[i] = max_order;
        }
    }
    let mut hash = 0usize;
    for i in 0..PALETTE_NUM_NEIGHBORS {
        hash += scores[i] as usize * usize::from(PALETTE_COLOR_HASH_MULTIPLIERS[i]);
    }
    (order, hash.min(8))
}
