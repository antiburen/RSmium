//! OBU, cabecera de secuencia y cabecera de trama (secciones 5.3 a 5.9 de la especificacion).
//!
//! Solo se decodifican tramas intra que se muestran (`KEY_FRAME` o `INTRA_ONLY_FRAME` sin
//! referencias): es lo que lleva una imagen AVIF. El resto se rechaza como no soportado.

use crate::Error;
use crate::bits::BitReader;
use crate::consts::*;
use crate::tables::*;

pub(crate) const OBU_SEQUENCE_HEADER: u32 = 1;
pub(crate) const OBU_FRAME_HEADER: u32 = 3;
pub(crate) const OBU_TILE_GROUP: u32 = 4;
pub(crate) const OBU_FRAME: u32 = 6;

const KEY_FRAME: u32 = 0;
const INTRA_ONLY_FRAME: u32 = 2;

const SELECT_SCREEN_CONTENT_TOOLS: u32 = 2;
const SELECT_INTEGER_MV: u32 = 2;

/// Una OBU: tipo y cuerpo.
pub(crate) struct Obu<'a> {
    pub(crate) kind: u32,
    pub(crate) temporal_id: u32,
    pub(crate) spatial_id: u32,
    pub(crate) payload: &'a [u8],
}

/// Parte `data` en OBU (formato de bajo coste, seccion 5.2). Sin campo de tamano, la OBU ocupa
/// el resto.
pub(crate) fn split(mut data: &[u8]) -> Result<Vec<Obu<'_>>, Error> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let mut r = BitReader::new(data);
        if r.bit()? != 0 {
            return Err(Error::Corrupt("obu_forbidden_bit"));
        }
        let kind = r.f(4)?;
        let has_extension = r.flag()?;
        let has_size = r.flag()?;
        r.bit()?;
        let (mut temporal_id, mut spatial_id) = (0, 0);
        if has_extension {
            temporal_id = r.f(3)?;
            spatial_id = r.f(2)?;
            r.f(3)?;
        }
        let size = if has_size { r.leb128()? } else { (data.len() - r.byte_position()) as u64 };
        let start = r.byte_position();
        let end = (start as u64).checked_add(size).ok_or(Error::Truncated)?;
        if end > data.len() as u64 {
            return Err(Error::Truncated);
        }
        let end = end as usize;
        out.push(Obu { kind, temporal_id, spatial_id, payload: &data[start..end] });
        data = &data[end..];
    }
    Ok(out)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SequenceHeader {
    pub(crate) profile: u32,
    pub(crate) reduced_still_picture_header: bool,
    pub(crate) operating_point_idc: u32,
    pub(crate) decoder_model_info_present: bool,
    pub(crate) equal_picture_interval: bool,
    pub(crate) buffer_removal_time_length: u32,
    pub(crate) frame_presentation_time_length: u32,
    pub(crate) op_decoder_model: Vec<(u32, bool)>,
    pub(crate) frame_width_bits: u32,
    pub(crate) frame_height_bits: u32,
    pub(crate) max_frame_width: u32,
    pub(crate) max_frame_height: u32,
    pub(crate) frame_id_numbers_present: bool,
    pub(crate) delta_frame_id_length: u32,
    pub(crate) frame_id_length: u32,
    pub(crate) use_128x128_superblock: bool,
    pub(crate) enable_filter_intra: bool,
    pub(crate) enable_intra_edge_filter: bool,
    pub(crate) enable_order_hint: bool,
    pub(crate) order_hint_bits: u32,
    pub(crate) seq_force_screen_content_tools: u32,
    pub(crate) seq_force_integer_mv: u32,
    pub(crate) enable_superres: bool,
    pub(crate) enable_cdef: bool,
    pub(crate) enable_restoration: bool,
    pub(crate) bit_depth: u32,
    pub(crate) mono_chrome: bool,
    pub(crate) color_primaries: u32,
    pub(crate) transfer_characteristics: u32,
    pub(crate) matrix_coefficients: u32,
    pub(crate) color_range: bool,
    pub(crate) subsampling_x: bool,
    pub(crate) subsampling_y: bool,
    pub(crate) separate_uv_delta_q: bool,
    pub(crate) film_grain_params_present: bool,
}

impl SequenceHeader {
    pub(crate) fn num_planes(&self) -> usize {
        if self.mono_chrome { 1 } else { 3 }
    }
}

pub(crate) fn sequence_header(data: &[u8]) -> Result<SequenceHeader, Error> {
    let mut r = BitReader::new(data);
    let mut s = SequenceHeader { profile: r.f(3)?, ..Default::default() };
    if s.profile > 2 {
        return Err(Error::Unsupported("perfil de AV1"));
    }
    let _still_picture = r.flag()?;
    s.reduced_still_picture_header = r.flag()?;
    if s.reduced_still_picture_header {
        r.f(5)?;
    } else {
        let timing_info_present = r.flag()?;
        let mut buffer_delay_length = 0;
        if timing_info_present {
            r.f(32)?;
            r.f(32)?;
            s.equal_picture_interval = r.flag()?;
            if s.equal_picture_interval {
                r.uvlc()?;
            }
            s.decoder_model_info_present = r.flag()?;
            if s.decoder_model_info_present {
                buffer_delay_length = r.f(5)? + 1;
                r.f(32)?;
                s.buffer_removal_time_length = r.f(5)? + 1;
                s.frame_presentation_time_length = r.f(5)? + 1;
            }
        }
        let initial_display_delay_present = r.flag()?;
        let count = r.f(5)? + 1;
        for i in 0..count {
            let idc = r.f(12)?;
            if i == 0 {
                s.operating_point_idc = idc;
            }
            let level = r.f(5)?;
            if level > 7 {
                r.flag()?;
            }
            let mut model = false;
            if s.decoder_model_info_present {
                model = r.flag()?;
                if model {
                    r.f(buffer_delay_length)?;
                    r.f(buffer_delay_length)?;
                    r.flag()?;
                }
            }
            s.op_decoder_model.push((idc, model));
            if initial_display_delay_present && r.flag()? {
                r.f(4)?;
            }
        }
    }
    s.frame_width_bits = r.f(4)? + 1;
    s.frame_height_bits = r.f(4)? + 1;
    s.max_frame_width = r.f(s.frame_width_bits)? + 1;
    s.max_frame_height = r.f(s.frame_height_bits)? + 1;
    if !s.reduced_still_picture_header {
        s.frame_id_numbers_present = r.flag()?;
    }
    if s.frame_id_numbers_present {
        s.delta_frame_id_length = r.f(4)? + 2;
        s.frame_id_length = r.f(3)? + 1 + s.delta_frame_id_length;
    }
    s.use_128x128_superblock = r.flag()?;
    s.enable_filter_intra = r.flag()?;
    s.enable_intra_edge_filter = r.flag()?;
    s.seq_force_screen_content_tools = SELECT_SCREEN_CONTENT_TOOLS;
    s.seq_force_integer_mv = SELECT_INTEGER_MV;
    if !s.reduced_still_picture_header {
        r.flag()?; // enable_interintra_compound
        r.flag()?; // enable_masked_compound
        r.flag()?; // enable_warped_motion
        r.flag()?; // enable_dual_filter
        s.enable_order_hint = r.flag()?;
        if s.enable_order_hint {
            r.flag()?; // enable_jnt_comp
            r.flag()?; // enable_ref_frame_mvs
        }
        if r.flag()? {
            s.seq_force_screen_content_tools = SELECT_SCREEN_CONTENT_TOOLS;
        } else {
            s.seq_force_screen_content_tools = r.bit()?;
        }
        if s.seq_force_screen_content_tools > 0 {
            if r.flag()? {
                s.seq_force_integer_mv = SELECT_INTEGER_MV;
            } else {
                s.seq_force_integer_mv = r.bit()?;
            }
        } else {
            s.seq_force_integer_mv = SELECT_INTEGER_MV;
        }
        if s.enable_order_hint {
            s.order_hint_bits = r.f(3)? + 1;
        }
    }
    s.enable_superres = r.flag()?;
    s.enable_cdef = r.flag()?;
    s.enable_restoration = r.flag()?;
    color_config(&mut r, &mut s)?;
    s.film_grain_params_present = r.flag()?;
    Ok(s)
}

fn color_config(r: &mut BitReader<'_>, s: &mut SequenceHeader) -> Result<(), Error> {
    let high_bitdepth = r.flag()?;
    s.bit_depth = if s.profile == 2 && high_bitdepth {
        if r.flag()? { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    s.mono_chrome = if s.profile == 1 { false } else { r.flag()? };
    let description = r.flag()?;
    if description {
        s.color_primaries = r.f(8)?;
        s.transfer_characteristics = r.f(8)?;
        s.matrix_coefficients = r.f(8)?;
    } else {
        s.color_primaries = 2;
        s.transfer_characteristics = 2;
        s.matrix_coefficients = 2;
    }
    if s.mono_chrome {
        s.color_range = r.flag()?;
        s.subsampling_x = true;
        s.subsampling_y = true;
        s.separate_uv_delta_q = false;
        return Ok(());
    } else if s.color_primaries == 1 && s.transfer_characteristics == 13 && s.matrix_coefficients == 0 {
        s.color_range = true;
        s.subsampling_x = false;
        s.subsampling_y = false;
    } else {
        s.color_range = r.flag()?;
        if s.profile == 0 {
            s.subsampling_x = true;
            s.subsampling_y = true;
        } else if s.profile == 1 {
            s.subsampling_x = false;
            s.subsampling_y = false;
        } else if s.bit_depth == 12 {
            s.subsampling_x = r.flag()?;
            s.subsampling_y = if s.subsampling_x { r.flag()? } else { false };
        } else {
            s.subsampling_x = true;
            s.subsampling_y = false;
        }
        if s.subsampling_x && s.subsampling_y {
            r.f(2)?; // chroma_sample_position
        }
    }
    s.separate_uv_delta_q = r.flag()?;
    Ok(())
}

/// Lo que hace falta de la cabecera de trama para decodificar una trama intra.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameHeader {
    pub(crate) show_existing_frame: bool,
    pub(crate) disable_cdf_update: bool,
    pub(crate) allow_screen_content_tools: bool,
    pub(crate) frame_width: u32,
    pub(crate) frame_height: u32,
    pub(crate) mi_cols: usize,
    pub(crate) mi_rows: usize,
    // Teselas.
    pub(crate) tile_cols: usize,
    pub(crate) tile_rows: usize,
    pub(crate) tile_cols_log2: u32,
    pub(crate) tile_rows_log2: u32,
    pub(crate) mi_col_starts: Vec<usize>,
    pub(crate) mi_row_starts: Vec<usize>,
    pub(crate) tile_size_bytes: u32,
    // Cuantizacion.
    pub(crate) base_q_idx: i32,
    pub(crate) delta_q_y_dc: i32,
    pub(crate) delta_q_u_dc: i32,
    pub(crate) delta_q_u_ac: i32,
    pub(crate) delta_q_v_dc: i32,
    pub(crate) delta_q_v_ac: i32,
    // Segmentacion.
    pub(crate) segmentation_enabled: bool,
    pub(crate) feature_enabled: [[bool; 8]; 8],
    pub(crate) feature_data: [[i32; 8]; 8],
    pub(crate) seg_id_pre_skip: bool,
    pub(crate) last_active_seg_id: usize,
    // Deltas por bloque.
    pub(crate) delta_q_present: bool,
    pub(crate) delta_q_res: u32,
    pub(crate) delta_lf_present: bool,
    pub(crate) delta_lf_res: u32,
    pub(crate) delta_lf_multi: bool,
    pub(crate) coded_lossless: bool,
    pub(crate) lossless_array: [bool; 8],
    /// `using_qmatrix` y `qm_y`, `qm_u`, `qm_v`.
    pub(crate) using_qmatrix: bool,
    pub(crate) qm: [u32; 3],
    /// `SegQMLevel[ plane ][ segment ]` (15: sin matriz).
    pub(crate) seg_qm_level: [[u32; 8]; 3],
    // Filtro de bucle.
    pub(crate) loop_filter_level: [i32; 4],
    pub(crate) loop_filter_sharpness: i32,
    pub(crate) loop_filter_delta_enabled: bool,
    pub(crate) loop_filter_ref_deltas: [i32; 8],
    pub(crate) loop_filter_mode_deltas: [i32; 2],
    // CDEF.
    pub(crate) cdef_damping: i32,
    pub(crate) cdef_bits: u32,
    pub(crate) cdef_y_pri_strength: [i32; 8],
    pub(crate) cdef_y_sec_strength: [i32; 8],
    pub(crate) cdef_uv_pri_strength: [i32; 8],
    pub(crate) cdef_uv_sec_strength: [i32; 8],
    // Restauracion.
    pub(crate) frame_restoration_type: [usize; 3],
    pub(crate) loop_restoration_size: [usize; 3],
    pub(crate) uses_lr: bool,
    pub(crate) tx_mode: usize,
    pub(crate) reduced_tx_set: bool,
    /// Copia intra de bloques (contenido de pantalla): sin filtros de bucle, CDEF ni restauracion.
    pub(crate) allow_intrabc: bool,
}

impl FrameHeader {
    pub(crate) fn seg_feature_active(&self, segment: usize, feature: usize) -> bool {
        self.segmentation_enabled && self.feature_enabled[segment][feature]
    }

    /// `get_qindex( 1, segmentId )`.
    pub(crate) fn qindex_ignoring_delta(&self, segment: usize) -> i32 {
        if self.seg_feature_active(segment, SEG_LVL_ALT_Q) {
            (self.base_q_idx + self.feature_data[segment][SEG_LVL_ALT_Q]).clamp(0, 255)
        } else {
            self.base_q_idx
        }
    }

    /// `get_qindex( 0, segmentId )` con el `CurrentQIndex` del bloque.
    pub(crate) fn qindex(&self, segment: usize, current: i32) -> i32 {
        if self.seg_feature_active(segment, SEG_LVL_ALT_Q) {
            let data = self.feature_data[segment][SEG_LVL_ALT_Q];
            let q = if self.delta_q_present { current + data } else { self.base_q_idx + data };
            q.clamp(0, 255)
        } else if self.delta_q_present {
            current
        } else {
            self.base_q_idx
        }
    }
}

/// Lee `uncompressed_header()`; devuelve la cabecera y su tamano en bytes (tras
/// `byte_alignment()`), que es donde empiezan las teselas en una OBU de trama.
pub(crate) fn frame_header(data: &[u8], seq: &SequenceHeader, temporal_id: u32, spatial_id: u32) -> Result<(FrameHeader, usize), Error> {
    let mut r = BitReader::new(data);
    let mut h = FrameHeader::default();
    let frame_type;
    let show_frame;
    let mut error_resilient = true;
    if seq.reduced_still_picture_header {
        frame_type = KEY_FRAME;
        show_frame = true;
    } else {
        h.show_existing_frame = r.flag()?;
        if h.show_existing_frame {
            return Err(Error::Unsupported("show_existing_frame"));
        }
        frame_type = r.f(2)?;
        show_frame = r.flag()?;
        if show_frame && seq.decoder_model_info_present && !seq.equal_picture_interval {
            r.f(seq.frame_presentation_time_length)?;
        }
        if !show_frame {
            r.flag()?; // showable_frame
        }
        if !(frame_type == KEY_FRAME && show_frame) {
            error_resilient = r.flag()?;
        }
    }
    if frame_type != KEY_FRAME && frame_type != INTRA_ONLY_FRAME {
        return Err(Error::Unsupported("trama inter"));
    }
    if !show_frame {
        return Err(Error::Unsupported("trama oculta"));
    }
    h.disable_cdf_update = r.flag()?;
    h.allow_screen_content_tools =
        if seq.seq_force_screen_content_tools == SELECT_SCREEN_CONTENT_TOOLS { r.flag()? } else { seq.seq_force_screen_content_tools == 1 };
    if h.allow_screen_content_tools && seq.seq_force_integer_mv == SELECT_INTEGER_MV {
        r.flag()?; // force_integer_mv
    }
    if seq.frame_id_numbers_present {
        r.f(seq.frame_id_length)?; // current_frame_id
    }
    let frame_size_override = if seq.reduced_still_picture_header { false } else { r.flag()? };
    r.f(seq.order_hint_bits)?; // order_hint
    if seq.decoder_model_info_present && r.flag()? {
        for &(idc, model) in &seq.op_decoder_model {
            if model {
                let in_temporal = (idc >> temporal_id) & 1 == 1;
                let in_spatial = (idc >> (spatial_id + 8)) & 1 == 1;
                if idc == 0 || (in_temporal && in_spatial) {
                    r.f(seq.buffer_removal_time_length)?;
                }
            }
        }
    }
    let all_frames = 0xff;
    let refresh = if frame_type == KEY_FRAME && show_frame { all_frames } else { r.f(8)? };
    if refresh != all_frames && error_resilient && seq.enable_order_hint {
        for _ in 0..NUM_REF_FRAMES {
            r.f(seq.order_hint_bits)?; // ref_order_hint
        }
    }
    // frame_size()
    if frame_size_override {
        h.frame_width = r.f(seq.frame_width_bits)? + 1;
        h.frame_height = r.f(seq.frame_height_bits)? + 1;
    } else {
        h.frame_width = seq.max_frame_width;
        h.frame_height = seq.max_frame_height;
    }
    // superres_params()
    if seq.enable_superres && r.flag()? {
        return Err(Error::Unsupported("superresolucion"));
    }
    h.mi_cols = 2 * ((h.frame_width as usize + 7) >> 3);
    h.mi_rows = 2 * ((h.frame_height as usize + 7) >> 3);
    // render_size()
    if r.flag()? {
        r.f(16)?;
        r.f(16)?;
    }
    // Sin superresolucion, UpscaledWidth es FrameWidth.
    if h.allow_screen_content_tools {
        h.allow_intrabc = r.flag()?;
    }
    // disable_frame_end_update_cdf: solo importa para tramas siguientes.
    if !(seq.reduced_still_picture_header || h.disable_cdf_update) {
        r.flag()?;
    }
    tile_info(&mut r, seq, &mut h)?;
    quantization_params(&mut r, seq, &mut h)?;
    segmentation_params(&mut r, &mut h)?;
    // delta_q_params()
    if h.base_q_idx > 0 {
        h.delta_q_present = r.flag()?;
    }
    if h.delta_q_present {
        h.delta_q_res = r.f(2)?;
        // delta_lf_params()
        if !h.allow_intrabc {
            h.delta_lf_present = r.flag()?;
        }
        if h.delta_lf_present {
            h.delta_lf_res = r.f(2)?;
            h.delta_lf_multi = r.flag()?;
        }
    }
    h.coded_lossless = true;
    for segment in 0..MAX_SEGMENTS {
        let q = h.qindex_ignoring_delta(segment);
        let lossless = q == 0 && h.delta_q_y_dc == 0 && h.delta_q_u_ac == 0 && h.delta_q_u_dc == 0 && h.delta_q_v_ac == 0 && h.delta_q_v_dc == 0;
        h.lossless_array[segment] = lossless;
        if !lossless {
            h.coded_lossless = false;
        }
        for plane in 0..3 {
            h.seg_qm_level[plane][segment] = if h.using_qmatrix && !lossless { h.qm[plane] } else { 15 };
        }
    }
    let all_lossless = h.coded_lossless;
    loop_filter_params(&mut r, seq, &mut h)?;
    cdef_params(&mut r, seq, &mut h)?;
    lr_params(&mut r, seq, &mut h, all_lossless)?;
    h.tx_mode = if h.coded_lossless {
        ONLY_4X4
    } else if r.flag()? {
        TX_MODE_SELECT
    } else {
        TX_MODE_LARGEST
    };
    // frame_reference_mode() y skip_mode_params() no leen nada en tramas intra.
    h.reduced_tx_set = r.flag()?;
    // global_motion_params(): nada en tramas intra.
    if seq.film_grain_params_present {
        film_grain_params(&mut r, seq, frame_type)?;
    }
    r.byte_align();
    Ok((h, r.byte_position()))
}

fn tile_log2(blk: usize, target: usize) -> u32 {
    let mut k = 0;
    while (blk << k) < target {
        k += 1;
    }
    k
}

fn tile_info(r: &mut BitReader<'_>, seq: &SequenceHeader, h: &mut FrameHeader) -> Result<(), Error> {
    let (sb_cols, sb_rows, sb_shift) =
        if seq.use_128x128_superblock { ((h.mi_cols + 31) >> 5, (h.mi_rows + 31) >> 5, 5) } else { ((h.mi_cols + 15) >> 4, (h.mi_rows + 15) >> 4, 4) };
    let sb_size = sb_shift + 2;
    let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
    let mut max_tile_area_sb = (4096 * 2304) >> (2 * sb_size);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
    let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));
    h.mi_col_starts.clear();
    h.mi_row_starts.clear();
    if r.flag()? {
        h.tile_cols_log2 = min_log2_tile_cols;
        while h.tile_cols_log2 < max_log2_tile_cols {
            if r.flag()? {
                h.tile_cols_log2 += 1;
            } else {
                break;
            }
        }
        let tile_width_sb = (sb_cols + (1 << h.tile_cols_log2) - 1) >> h.tile_cols_log2;
        let mut start = 0;
        while start < sb_cols {
            h.mi_col_starts.push(start << sb_shift);
            start += tile_width_sb;
        }
        let min_log2_tile_rows = min_log2_tiles.saturating_sub(h.tile_cols_log2);
        h.tile_rows_log2 = min_log2_tile_rows;
        while h.tile_rows_log2 < max_log2_tile_rows {
            if r.flag()? {
                h.tile_rows_log2 += 1;
            } else {
                break;
            }
        }
        let tile_height_sb = (sb_rows + (1 << h.tile_rows_log2) - 1) >> h.tile_rows_log2;
        let mut start = 0;
        while start < sb_rows {
            h.mi_row_starts.push(start << sb_shift);
            start += tile_height_sb;
        }
    } else {
        let mut widest = 0;
        let mut start = 0;
        while start < sb_cols {
            h.mi_col_starts.push(start << sb_shift);
            let max_width = (sb_cols - start).min(max_tile_width_sb);
            let size = r.ns(max_width as u32)? as usize + 1;
            widest = widest.max(size);
            start += size;
        }
        h.tile_cols_log2 = tile_log2(1, h.mi_col_starts.len());
        if min_log2_tiles > 0 {
            max_tile_area_sb = (sb_rows * sb_cols) >> (min_log2_tiles + 1);
        } else {
            max_tile_area_sb = sb_rows * sb_cols;
        }
        let max_tile_height_sb = (max_tile_area_sb / widest).max(1);
        let mut start = 0;
        while start < sb_rows {
            h.mi_row_starts.push(start << sb_shift);
            let max_height = (sb_rows - start).min(max_tile_height_sb);
            let size = r.ns(max_height as u32)? as usize + 1;
            start += size;
        }
        h.tile_rows_log2 = tile_log2(1, h.mi_row_starts.len());
    }
    h.tile_cols = h.mi_col_starts.len();
    h.tile_rows = h.mi_row_starts.len();
    if h.tile_cols > MAX_TILE_COLS || h.tile_rows > MAX_TILE_ROWS {
        return Err(Error::Corrupt("demasiadas teselas"));
    }
    h.mi_col_starts.push(h.mi_cols);
    h.mi_row_starts.push(h.mi_rows);
    if h.tile_cols_log2 > 0 || h.tile_rows_log2 > 0 {
        r.f(h.tile_rows_log2 + h.tile_cols_log2)?; // context_update_tile_id
        h.tile_size_bytes = r.f(2)? + 1;
    }
    Ok(())
}

fn read_delta_q(r: &mut BitReader<'_>) -> Result<i32, Error> {
    if r.flag()? { r.su(7) } else { Ok(0) }
}

fn quantization_params(r: &mut BitReader<'_>, seq: &SequenceHeader, h: &mut FrameHeader) -> Result<(), Error> {
    h.base_q_idx = r.f(8)? as i32;
    h.delta_q_y_dc = read_delta_q(r)?;
    if seq.num_planes() > 1 {
        let diff_uv_delta = if seq.separate_uv_delta_q { r.flag()? } else { false };
        h.delta_q_u_dc = read_delta_q(r)?;
        h.delta_q_u_ac = read_delta_q(r)?;
        if diff_uv_delta {
            h.delta_q_v_dc = read_delta_q(r)?;
            h.delta_q_v_ac = read_delta_q(r)?;
        } else {
            h.delta_q_v_dc = h.delta_q_u_dc;
            h.delta_q_v_ac = h.delta_q_u_ac;
        }
    }
    h.using_qmatrix = r.flag()?;
    if h.using_qmatrix {
        let qm_y = r.f(4)?;
        let qm_u = r.f(4)?;
        let qm_v = if seq.separate_uv_delta_q { r.f(4)? } else { qm_u };
        h.qm = [qm_y, qm_u, qm_v];
    }
    Ok(())
}

fn segmentation_params(r: &mut BitReader<'_>, h: &mut FrameHeader) -> Result<(), Error> {
    h.segmentation_enabled = r.flag()?;
    if h.segmentation_enabled {
        // primary_ref_frame es PRIMARY_REF_NONE en tramas intra: se actualizan mapa y datos.
        for i in 0..MAX_SEGMENTS {
            for j in 0..SEG_LVL_MAX {
                let enabled = r.flag()?;
                h.feature_enabled[i][j] = enabled;
                let mut value = 0;
                if enabled {
                    let bits = u32::from(SEGMENTATION_FEATURE_BITS[j]);
                    let limit = SEGMENTATION_FEATURE_MAX[j];
                    if SEGMENTATION_FEATURE_SIGNED[j] == 1 {
                        value = r.su(1 + bits)?.clamp(-limit, limit);
                    } else {
                        value = (r.f(bits)? as i32).clamp(0, limit);
                    }
                }
                h.feature_data[i][j] = value;
            }
        }
    }
    for i in 0..MAX_SEGMENTS {
        for j in 0..SEG_LVL_MAX {
            if h.feature_enabled[i][j] {
                h.last_active_seg_id = i;
                if j >= SEG_LVL_REF_FRAME {
                    h.seg_id_pre_skip = true;
                }
            }
        }
    }
    Ok(())
}

fn loop_filter_params(r: &mut BitReader<'_>, seq: &SequenceHeader, h: &mut FrameHeader) -> Result<(), Error> {
    h.loop_filter_ref_deltas = [1, 0, 0, 0, -1, 0, -1, -1];
    h.loop_filter_mode_deltas = [0, 0];
    if h.coded_lossless || h.allow_intrabc {
        return Ok(());
    }
    h.loop_filter_level[0] = r.f(6)? as i32;
    h.loop_filter_level[1] = r.f(6)? as i32;
    if seq.num_planes() > 1 && (h.loop_filter_level[0] != 0 || h.loop_filter_level[1] != 0) {
        h.loop_filter_level[2] = r.f(6)? as i32;
        h.loop_filter_level[3] = r.f(6)? as i32;
    }
    h.loop_filter_sharpness = r.f(3)? as i32;
    h.loop_filter_delta_enabled = r.flag()?;
    if h.loop_filter_delta_enabled && r.flag()? {
        for i in 0..TOTAL_REFS_PER_FRAME {
            if r.flag()? {
                h.loop_filter_ref_deltas[i] = r.su(7)?;
            }
        }
        for i in 0..2 {
            if r.flag()? {
                h.loop_filter_mode_deltas[i] = r.su(7)?;
            }
        }
    }
    Ok(())
}

fn cdef_params(r: &mut BitReader<'_>, seq: &SequenceHeader, h: &mut FrameHeader) -> Result<(), Error> {
    h.cdef_damping = 3;
    if h.coded_lossless || h.allow_intrabc || !seq.enable_cdef {
        h.cdef_bits = 0;
        return Ok(());
    }
    h.cdef_damping = r.f(2)? as i32 + 3;
    h.cdef_bits = r.f(2)?;
    for i in 0..(1usize << h.cdef_bits) {
        h.cdef_y_pri_strength[i] = r.f(4)? as i32;
        h.cdef_y_sec_strength[i] = r.f(2)? as i32;
        if h.cdef_y_sec_strength[i] == 3 {
            h.cdef_y_sec_strength[i] += 1;
        }
        if seq.num_planes() > 1 {
            h.cdef_uv_pri_strength[i] = r.f(4)? as i32;
            h.cdef_uv_sec_strength[i] = r.f(2)? as i32;
            if h.cdef_uv_sec_strength[i] == 3 {
                h.cdef_uv_sec_strength[i] += 1;
            }
        }
    }
    Ok(())
}

fn lr_params(r: &mut BitReader<'_>, seq: &SequenceHeader, h: &mut FrameHeader, all_lossless: bool) -> Result<(), Error> {
    h.frame_restoration_type = [RESTORE_NONE; 3];
    if all_lossless || h.allow_intrabc || !seq.enable_restoration {
        return Ok(());
    }
    let mut uses_chroma_lr = false;
    for i in 0..seq.num_planes() {
        let lr_type = r.f(2)? as usize;
        h.frame_restoration_type[i] = usize::from(REMAP_LR_TYPE[lr_type]);
        if h.frame_restoration_type[i] != RESTORE_NONE {
            h.uses_lr = true;
            if i > 0 {
                uses_chroma_lr = true;
            }
        }
    }
    if h.uses_lr {
        let mut shift = r.bit()?;
        if seq.use_128x128_superblock {
            shift += 1;
        } else if shift != 0 {
            shift += r.bit()?;
        }
        h.loop_restoration_size[0] = RESTORATION_TILESIZE_MAX >> (2 - shift);
        let uv_shift = if seq.subsampling_x && seq.subsampling_y && uses_chroma_lr { r.bit()? } else { 0 };
        h.loop_restoration_size[1] = h.loop_restoration_size[0] >> uv_shift;
        h.loop_restoration_size[2] = h.loop_restoration_size[0] >> uv_shift;
    }
    Ok(())
}

/// Lee y descarta `film_grain_params()`: el grano no se sintetiza (ver el README).
fn film_grain_params(r: &mut BitReader<'_>, seq: &SequenceHeader, frame_type: u32) -> Result<(), Error> {
    if !r.flag()? {
        return Ok(()); // apply_grain
    }
    r.f(16)?; // grain_seed
    let _ = frame_type; // update_grain es 1 en tramas intra
    let num_y_points = r.f(4)?;
    for _ in 0..num_y_points {
        r.f(16)?;
    }
    let chroma_scaling_from_luma = if seq.mono_chrome { false } else { r.flag()? };
    let (mut num_cb, mut num_cr) = (0, 0);
    if !(seq.mono_chrome || chroma_scaling_from_luma || (seq.subsampling_x && seq.subsampling_y && num_y_points == 0)) {
        num_cb = r.f(4)?;
        for _ in 0..num_cb {
            r.f(16)?;
        }
        num_cr = r.f(4)?;
        for _ in 0..num_cr {
            r.f(16)?;
        }
    }
    r.f(2)?; // grain_scaling_minus_8
    let lag = r.f(2)?;
    let num_pos_luma = 2 * lag * (lag + 1);
    let num_pos_chroma = if num_y_points > 0 {
        for _ in 0..num_pos_luma {
            r.f(8)?;
        }
        num_pos_luma + 1
    } else {
        num_pos_luma
    };
    if chroma_scaling_from_luma || num_cb > 0 {
        for _ in 0..num_pos_chroma {
            r.f(8)?;
        }
    }
    if chroma_scaling_from_luma || num_cr > 0 {
        for _ in 0..num_pos_chroma {
            r.f(8)?;
        }
    }
    r.f(2)?;
    r.f(2)?;
    if num_cb > 0 {
        r.f(8)?;
        r.f(8)?;
        r.f(9)?;
    }
    if num_cr > 0 {
        r.f(8)?;
        r.f(8)?;
        r.f(9)?;
    }
    r.flag()?;
    r.flag()?;
    Ok(())
}
