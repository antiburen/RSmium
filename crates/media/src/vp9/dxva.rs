//! Estructuras de DXVA para VP9 (`DXVA_PicParams_VP9` y `DXVA_Slice_VPx_Short`) escritas byte a
//! byte en little-endian, tal como las define `dxva.h`. Asi el lado del sistema solo copia bytes.
//!
//! El hardware recibe el fotograma entero (cabecera sin comprimir incluida) y lee el mismo la
//! cabecera comprimida y las teselas; aqui va lo de la cabecera sin comprimir y las superficies.

use super::header::{Header, Persist};

/// Tamano de `DXVA_PicParams_VP9`.
pub const PIC_PARAMS_LEN: usize = 208;
/// Tamano de `DXVA_Slice_VPx_Short`.
pub const SLICE_LEN: usize = 10;
/// Entrada de imagen vacia (`bPicEntry` 0xFF).
pub const NO_PIC: u8 = 0xFF;

/// Lo que depende de las superficies.
pub struct Surfaces {
    /// Superficie del fotograma que se decodifica.
    pub current: u8,
    /// Superficie de cada ranura de referencia (`NO_PIC` si esta vacia) y su tamano.
    pub ref_map: [u8; 8],
    pub ref_size: [(u32, u32); 8],
    /// `use_prev_in_find_mvs`: el fotograma anterior se puede usar para predecir vectores.
    pub use_prev_mvs: bool,
    pub feedback: u32,
}

fn flags(bits: &[(u32, u32)]) -> u32 {
    let mut v = 0;
    let mut shift = 0;
    for &(value, width) in bits {
        v |= (value & ((1 << width) - 1)) << shift;
        shift += width;
    }
    v
}

/// `DXVA_PicParams_VP9` del fotograma `h`.
pub fn pic_params(h: &Header, p: &Persist, s: &Surfaces) -> Vec<u8> {
    let mut w = Vec::with_capacity(PIC_PARAMS_LEN);
    w.push(s.current & 0x7F);
    w.push(h.profile);
    let b = |v: bool| u32::from(v);
    let intra = h.intra();
    let format = flags(&[
        (b(h.frame_type != 0), 1),
        (b(h.show_frame), 1),
        (b(h.error_resilient), 1),
        (u32::from(p.subsampling.0), 1),
        (u32::from(p.subsampling.1), 1),
        (0, 1),
        (b(h.refresh_frame_context), 1),
        (b(h.frame_parallel), 1),
        (b(h.intra_only), 1),
        // Como libvpx y FFmpeg: los fotogramas sin referencias usan el contexto 0.
        (if intra { 0 } else { u32::from(h.frame_context_idx) }, 2),
        (u32::from(h.reset_frame_context), 2),
        (b(h.frame_type != 0 && h.allow_hp), 1),
    ]);
    w.extend_from_slice(&(format as u16).to_le_bytes());
    w.extend_from_slice(&h.width.to_le_bytes());
    w.extend_from_slice(&h.height.to_le_bytes());
    w.push(p.bit_depth - 8);
    w.push(p.bit_depth - 8);
    w.push(h.interp_filter);
    w.push(0);
    w.extend_from_slice(&s.ref_map);
    for (wd, _) in s.ref_size {
        w.extend_from_slice(&wd.to_le_bytes());
    }
    for (_, ht) in s.ref_size {
        w.extend_from_slice(&ht.to_le_bytes());
    }
    for idx in h.ref_frame_idx {
        w.push(if intra { NO_PIC } else { s.ref_map[usize::from(idx)] });
    }
    for bias in h.ref_frame_sign_bias {
        w.push(u8::from(bias));
    }
    w.push(h.lf_level);
    w.push(h.lf_sharpness);
    w.push(flags(&[(b(h.lf_delta_enabled), 1), (b(h.lf_delta_update), 1), (b(s.use_prev_mvs), 1)]) as u8);
    for d in p.ref_deltas {
        w.push(d as u8);
    }
    for d in p.mode_deltas {
        w.push(d as u8);
    }
    w.extend_from_slice(&i16::from(h.base_q_idx).to_le_bytes());
    w.push(h.delta_q_y_dc as u8);
    w.push(h.delta_q_uv_dc as u8);
    w.push(h.delta_q_uv_ac as u8);
    // DXVA_segmentation_VP9
    w.push(flags(&[(b(h.seg_enabled), 1), (b(h.seg_update_map), 1), (b(h.seg_temporal_update), 1), (b(p.seg_abs_delta), 1)]) as u8);
    w.extend_from_slice(&h.seg_tree_probs);
    w.extend_from_slice(&h.seg_pred_probs);
    for data in p.feature_data.iter().flatten() {
        w.extend_from_slice(&data.to_le_bytes());
    }
    for e in p.feature_enabled {
        w.push(flags(&[(b(e[0]), 1), (b(e[1]), 1), (b(e[2]), 1), (b(e[3]), 1)]) as u8);
    }
    w.push(h.tile_cols_log2);
    w.push(h.tile_rows_log2);
    w.extend_from_slice(&(h.uncompressed_size as u16).to_le_bytes());
    w.extend_from_slice(&(h.compressed_size as u16).to_le_bytes());
    w.extend_from_slice(&0u16.to_le_bytes());
    w.extend_from_slice(&0u32.to_le_bytes());
    w.extend_from_slice(&s.feedback.to_le_bytes());
    debug_assert_eq!(w.len(), PIC_PARAMS_LEN);
    w
}

/// `DXVA_Slice_VPx_Short` de un fotograma de `len` bytes al principio del bufer.
pub fn slice(len: u32) -> Vec<u8> {
    let mut w = Vec::with_capacity(SLICE_LEN);
    w.extend_from_slice(&0u32.to_le_bytes());
    w.extend_from_slice(&len.to_le_bytes());
    w.extend_from_slice(&0u16.to_le_bytes());
    w
}
