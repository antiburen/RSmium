//! Estructuras de DXVA para HEVC (`DXVA_PicParams_HEVC`, `DXVA_Qmatrix_HEVC` y
//! `DXVA_Slice_HEVC_Short`) escritas byte a byte, empaquetadas y en little-endian, tal como las
//! define `dxva.h`. Asi el lado del sistema solo copia bytes.

use super::ps::{Pps, ScalingLists, Sps};

/// Tamano de `DXVA_PicParams_HEVC`.
pub const PIC_PARAMS_LEN: usize = 232;
/// Tamano de `DXVA_Qmatrix_HEVC`.
pub const QMATRIX_LEN: usize = 1000;
/// Tamano de `DXVA_Slice_HEVC_Short`.
pub const SLICE_LEN: usize = 10;

/// Entrada de la lista de referencias: superficie y si es de largo plazo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefEntry {
    pub slot: u8,
    pub long_term: bool,
    pub poc: i32,
}

/// Lo que depende de la imagen actual.
pub struct Current<'a> {
    pub slot: u8,
    pub poc: i32,
    pub irap: bool,
    pub idr: bool,
    pub intra: bool,
    /// Bits del conjunto corto en la cabecera y NumDeltaPocs del conjunto del que se predijo.
    pub st_rps_bits: u32,
    pub st_rps_ref_num_delta_pocs: u32,
    pub refs: &'a [RefEntry],
    /// Indices en `refs` de StCurrBefore, StCurrAfter y LtCurr.
    pub before: &'a [u8],
    pub after: &'a [u8],
    pub lt_curr: &'a [u8],
    pub feedback: u32,
}

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn i8(&mut self, v: i8) {
        self.0.push(v as u8);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
}

fn bits(flags: &[(bool, u32)]) -> u32 {
    flags.iter().fold(0, |acc, (on, shift)| acc | (u32::from(*on) << shift))
}

pub fn pic_params(sps: &Sps, pps: &Pps, c: &Current) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(PIC_PARAMS_LEN));
    let min_cb = sps.min_cb();
    w.u16((sps.width / min_cb) as u16);
    w.u16((sps.height / min_cb) as u16);
    let fmt = u16::from(sps.chroma_format_idc)
        | (u16::from(sps.separate_colour_plane) << 2)
        | (u16::from(sps.bit_depth_luma_minus8) << 3)
        | (u16::from(sps.bit_depth_chroma_minus8) << 6)
        | (u16::from(sps.log2_max_poc_lsb - 4) << 9);
    w.u16(fmt);
    w.u8(c.slot & 0x7F);
    w.u8(sps.max_dec_pic_buffering_minus1);
    w.u8(sps.log2_min_cb_minus3);
    w.u8(sps.log2_diff_max_min_cb);
    w.u8(sps.log2_min_tb_minus2);
    w.u8(sps.log2_diff_max_min_tb);
    w.u8(sps.max_th_depth_inter);
    w.u8(sps.max_th_depth_intra);
    w.u8(sps.st_rps.len() as u8);
    w.u8(sps.lt_sps.len() as u8);
    w.u8(pps.num_ref_idx_l0_default_active_minus1);
    w.u8(pps.num_ref_idx_l1_default_active_minus1);
    w.i8(pps.init_qp_minus26);
    w.u8(c.st_rps_ref_num_delta_pocs as u8);
    w.u16(c.st_rps_bits as u16);
    w.u16(0);
    let tools = bits(&[
        (sps.scaling_list_enabled, 0),
        (sps.amp, 1),
        (sps.sao, 2),
        (sps.pcm, 3),
        (sps.long_term_present, 17),
        (sps.temporal_mvp, 18),
        (sps.strong_intra_smoothing, 19),
        (pps.dependent_slice_segments_enabled, 20),
        (pps.output_flag_present, 21),
        (pps.sign_data_hiding, 25),
        (pps.cabac_init_present, 26),
    ]) | (u32::from(sps.pcm_bit_depth_luma_minus1 & 0xF) << 4)
        | (u32::from(sps.pcm_bit_depth_chroma_minus1 & 0xF) << 8)
        | (u32::from(sps.log2_min_pcm_cb_minus3 & 3) << 12)
        | (u32::from(sps.log2_diff_max_min_pcm_cb & 3) << 14)
        | (u32::from(sps.pcm_loop_filter_disabled) << 16)
        | (u32::from(pps.num_extra_slice_header_bits & 7) << 22);
    w.u32(tools);
    let props = bits(&[
        (pps.constrained_intra_pred, 0),
        (pps.transform_skip, 1),
        (pps.cu_qp_delta, 2),
        (pps.slice_chroma_qp_offsets_present, 3),
        (pps.weighted_pred, 4),
        (pps.weighted_bipred, 5),
        (pps.transquant_bypass, 6),
        (pps.tiles, 7),
        (pps.entropy_coding_sync, 8),
        (pps.uniform_spacing, 9),
        (pps.loop_filter_across_tiles, 10),
        (pps.loop_filter_across_slices, 11),
        (pps.deblocking_override_enabled, 12),
        (pps.deblocking_disabled, 13),
        (pps.lists_modification_present, 14),
        (pps.slice_header_extension_present, 15),
        (c.irap, 16),
        (c.idr, 17),
        (c.intra, 18),
    ]);
    w.u32(props);
    w.i8(pps.cb_qp_offset);
    w.i8(pps.cr_qp_offset);
    w.u8(pps.num_tile_columns_minus1);
    w.u8(pps.num_tile_rows_minus1);
    for i in 0..19 {
        w.u16(pps.column_width_minus1.get(i).copied().unwrap_or(0));
    }
    for i in 0..21 {
        w.u16(pps.row_height_minus1.get(i).copied().unwrap_or(0));
    }
    w.u8(pps.diff_cu_qp_delta_depth);
    w.i8(pps.beta_offset_div2);
    w.i8(pps.tc_offset_div2);
    w.u8(pps.log2_parallel_merge_level_minus2);
    w.i32(c.poc);
    for i in 0..15 {
        w.u8(c.refs.get(i).map_or(0xFF, |r| (r.slot & 0x7F) | (u8::from(r.long_term) << 7)));
    }
    w.u8(0);
    for i in 0..15 {
        w.i32(c.refs.get(i).map_or(0, |r| r.poc));
    }
    for list in [c.before, c.after, c.lt_curr] {
        for i in 0..8 {
            w.u8(list.get(i).copied().unwrap_or(0xFF));
        }
    }
    w.u16(0);
    w.u16(0);
    w.u32(c.feedback);
    debug_assert_eq!(w.0.len(), PIC_PARAMS_LEN);
    w.0
}

pub fn qmatrix(l: &ScalingLists) -> Vec<u8> {
    let mut v = Vec::with_capacity(QMATRIX_LEN);
    for m in &l.s4 {
        v.extend_from_slice(m);
    }
    for m in l.s8.iter().chain(&l.s16).chain(&l.s32) {
        v.extend_from_slice(m);
    }
    v.extend_from_slice(&l.dc16);
    v.extend_from_slice(&l.dc32);
    debug_assert_eq!(v.len(), QMATRIX_LEN);
    v
}

/// Bufer de datos (cada corte con su codigo de inicio) y control de cortes corto. El bufer se
/// rellena con ceros hasta un multiplo de 128 bytes, que se suman al ultimo corte, como hacen los
/// demas decodificadores (algunos controladores leen de 128 en 128).
pub fn bitstream(slices: &[&[u8]]) -> (Vec<u8>, Vec<u8>) {
    let mut data = Vec::new();
    let mut control = Vec::with_capacity(slices.len() * SLICE_LEN);
    let mut sizes = Vec::with_capacity(slices.len());
    for s in slices {
        let at = data.len() as u32;
        data.extend_from_slice(&[0, 0, 1]);
        data.extend_from_slice(s);
        sizes.push((at, (s.len() + 3) as u32));
    }
    let pad = data.len().next_multiple_of(128) - data.len();
    data.resize(data.len() + pad, 0);
    if let Some(last) = sizes.last_mut() {
        last.1 += pad as u32;
    }
    for (at, len) in sizes {
        control.extend_from_slice(&at.to_le_bytes());
        control.extend_from_slice(&len.to_le_bytes());
        control.extend_from_slice(&0u16.to_le_bytes());
    }
    (data, control)
}
