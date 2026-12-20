//! Copias de trabajo de las CDF de una tesela (seccion 8.2.2: `init_non_coeff_cdfs` e
//! `init_coeff_cdfs`), solo las de las tramas intra.

use crate::tables_base::*;
use crate::tables_br::*;
use crate::tables_cdf::*;
use crate::tables_coef::*;

#[derive(Clone)]
pub(crate) struct Cdfs {
    pub(crate) y_mode: [[[u16; 14]; 5]; 5],
    pub(crate) uv_mode_cfl_not_allowed: [[u16; 14]; 13],
    pub(crate) uv_mode_cfl_allowed: [[u16; 15]; 13],
    pub(crate) angle_delta: [[u16; 8]; 8],
    pub(crate) partition_w8: [[u16; 5]; 4],
    pub(crate) partition_w16: [[u16; 11]; 4],
    pub(crate) partition_w32: [[u16; 11]; 4],
    pub(crate) partition_w64: [[u16; 11]; 4],
    pub(crate) partition_w128: [[u16; 9]; 4],
    pub(crate) tx_8x8: [[u16; 3]; 3],
    pub(crate) tx_16x16: [[u16; 4]; 3],
    pub(crate) tx_32x32: [[u16; 4]; 3],
    pub(crate) tx_64x64: [[u16; 4]; 3],
    pub(crate) filter_intra_mode: [u16; 6],
    pub(crate) filter_intra: [[u16; 3]; 22],
    pub(crate) segment_id: [[u16; 9]; 3],
    pub(crate) skip: [[u16; 3]; 3],
    pub(crate) palette_y_size: [[u16; 8]; 7],
    pub(crate) palette_uv_size: [[u16; 8]; 7],
    pub(crate) palette_y_color_2: [[u16; 3]; 5],
    pub(crate) palette_y_color_3: [[u16; 4]; 5],
    pub(crate) palette_y_color_4: [[u16; 5]; 5],
    pub(crate) palette_y_color_5: [[u16; 6]; 5],
    pub(crate) palette_y_color_6: [[u16; 7]; 5],
    pub(crate) palette_y_color_7: [[u16; 8]; 5],
    pub(crate) palette_y_color_8: [[u16; 9]; 5],
    pub(crate) palette_uv_color_2: [[u16; 3]; 5],
    pub(crate) palette_uv_color_3: [[u16; 4]; 5],
    pub(crate) palette_uv_color_4: [[u16; 5]; 5],
    pub(crate) palette_uv_color_5: [[u16; 6]; 5],
    pub(crate) palette_uv_color_6: [[u16; 7]; 5],
    pub(crate) palette_uv_color_7: [[u16; 8]; 5],
    pub(crate) palette_uv_color_8: [[u16; 9]; 5],
    pub(crate) palette_y_mode: [[[u16; 3]; 3]; 7],
    pub(crate) palette_uv_mode: [[u16; 3]; 2],
    pub(crate) delta_q: [u16; 5],
    pub(crate) delta_lf: [u16; 5],
    pub(crate) delta_lf_multi: [[u16; 5]; 4],
    pub(crate) intra_tx_type_set1: [[[u16; 8]; 13]; 2],
    pub(crate) intra_tx_type_set2: [[[u16; 6]; 13]; 3],
    pub(crate) cfl_sign: [u16; 9],
    pub(crate) cfl_alpha: [[u16; 17]; 6],
    pub(crate) use_wiener: [u16; 3],
    pub(crate) use_sgrproj: [u16; 3],
    pub(crate) restoration_type: [u16; 4],
    pub(crate) txb_skip: [[[u16; 3]; 13]; 5],
    pub(crate) eob_pt_16: [[[u16; 6]; 2]; 2],
    pub(crate) eob_pt_32: [[[u16; 7]; 2]; 2],
    pub(crate) eob_pt_64: [[[u16; 8]; 2]; 2],
    pub(crate) eob_pt_128: [[[u16; 9]; 2]; 2],
    pub(crate) eob_pt_256: [[[u16; 10]; 2]; 2],
    pub(crate) eob_pt_512: [[u16; 11]; 2],
    pub(crate) eob_pt_1024: [[u16; 12]; 2],
    pub(crate) eob_extra: [[[[u16; 3]; 9]; 2]; 5],
    pub(crate) dc_sign: [[[u16; 3]; 3]; 2],
    pub(crate) coeff_base_eob: [[[[u16; 4]; 4]; 2]; 5],
    pub(crate) coeff_base: [[[[u16; 5]; 42]; 2]; 5],
    pub(crate) coeff_br: [[[[u16; 5]; 21]; 2]; 5],
}

impl Cdfs {
    /// CDF iniciales para un `base_q_idx` dado.
    pub(crate) fn new(base_q_idx: i32) -> Box<Cdfs> {
        let q = if base_q_idx <= 20 {
            0
        } else if base_q_idx <= 60 {
            1
        } else if base_q_idx <= 120 {
            2
        } else {
            3
        };
        Box::new(Cdfs {
            y_mode: DEFAULT_INTRA_FRAME_Y_MODE_CDF,
            uv_mode_cfl_not_allowed: DEFAULT_UV_MODE_CFL_NOT_ALLOWED_CDF,
            uv_mode_cfl_allowed: DEFAULT_UV_MODE_CFL_ALLOWED_CDF,
            angle_delta: DEFAULT_ANGLE_DELTA_CDF,
            partition_w8: DEFAULT_PARTITION_W8_CDF,
            partition_w16: DEFAULT_PARTITION_W16_CDF,
            partition_w32: DEFAULT_PARTITION_W32_CDF,
            partition_w64: DEFAULT_PARTITION_W64_CDF,
            partition_w128: DEFAULT_PARTITION_W128_CDF,
            tx_8x8: DEFAULT_TX_8X8_CDF,
            tx_16x16: DEFAULT_TX_16X16_CDF,
            tx_32x32: DEFAULT_TX_32X32_CDF,
            tx_64x64: DEFAULT_TX_64X64_CDF,
            filter_intra_mode: DEFAULT_FILTER_INTRA_MODE_CDF,
            filter_intra: DEFAULT_FILTER_INTRA_CDF,
            segment_id: DEFAULT_SEGMENT_ID_CDF,
            skip: DEFAULT_SKIP_CDF,
            palette_y_size: DEFAULT_PALETTE_Y_SIZE_CDF,
            palette_uv_size: DEFAULT_PALETTE_UV_SIZE_CDF,
            palette_y_color_2: DEFAULT_PALETTE_SIZE_2_Y_COLOR_CDF,
            palette_y_color_3: DEFAULT_PALETTE_SIZE_3_Y_COLOR_CDF,
            palette_y_color_4: DEFAULT_PALETTE_SIZE_4_Y_COLOR_CDF,
            palette_y_color_5: DEFAULT_PALETTE_SIZE_5_Y_COLOR_CDF,
            palette_y_color_6: DEFAULT_PALETTE_SIZE_6_Y_COLOR_CDF,
            palette_y_color_7: DEFAULT_PALETTE_SIZE_7_Y_COLOR_CDF,
            palette_y_color_8: DEFAULT_PALETTE_SIZE_8_Y_COLOR_CDF,
            palette_uv_color_2: DEFAULT_PALETTE_SIZE_2_UV_COLOR_CDF,
            palette_uv_color_3: DEFAULT_PALETTE_SIZE_3_UV_COLOR_CDF,
            palette_uv_color_4: DEFAULT_PALETTE_SIZE_4_UV_COLOR_CDF,
            palette_uv_color_5: DEFAULT_PALETTE_SIZE_5_UV_COLOR_CDF,
            palette_uv_color_6: DEFAULT_PALETTE_SIZE_6_UV_COLOR_CDF,
            palette_uv_color_7: DEFAULT_PALETTE_SIZE_7_UV_COLOR_CDF,
            palette_uv_color_8: DEFAULT_PALETTE_SIZE_8_UV_COLOR_CDF,
            palette_y_mode: DEFAULT_PALETTE_Y_MODE_CDF,
            palette_uv_mode: DEFAULT_PALETTE_UV_MODE_CDF,
            delta_q: DEFAULT_DELTA_Q_CDF,
            delta_lf: DEFAULT_DELTA_LF_CDF,
            delta_lf_multi: [DEFAULT_DELTA_LF_CDF; 4],
            intra_tx_type_set1: DEFAULT_INTRA_TX_TYPE_SET1_CDF,
            intra_tx_type_set2: DEFAULT_INTRA_TX_TYPE_SET2_CDF,
            cfl_sign: DEFAULT_CFL_SIGN_CDF,
            cfl_alpha: DEFAULT_CFL_ALPHA_CDF,
            use_wiener: DEFAULT_USE_WIENER_CDF,
            use_sgrproj: DEFAULT_USE_SGRPROJ_CDF,
            restoration_type: DEFAULT_RESTORATION_TYPE_CDF,
            txb_skip: DEFAULT_TXB_SKIP_CDF[q],
            eob_pt_16: DEFAULT_EOB_PT_16_CDF[q],
            eob_pt_32: DEFAULT_EOB_PT_32_CDF[q],
            eob_pt_64: DEFAULT_EOB_PT_64_CDF[q],
            eob_pt_128: DEFAULT_EOB_PT_128_CDF[q],
            eob_pt_256: DEFAULT_EOB_PT_256_CDF[q],
            eob_pt_512: DEFAULT_EOB_PT_512_CDF[q],
            eob_pt_1024: DEFAULT_EOB_PT_1024_CDF[q],
            eob_extra: DEFAULT_EOB_EXTRA_CDF[q],
            dc_sign: DEFAULT_DC_SIGN_CDF[q],
            coeff_base_eob: DEFAULT_COEFF_BASE_EOB_CDF[q],
            coeff_base: DEFAULT_COEFF_BASE_CDF[q],
            coeff_br: DEFAULT_COEFF_BR_CDF[q],
        })
    }
}
