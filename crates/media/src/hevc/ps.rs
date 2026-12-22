//! Conjuntos de parametros de HEVC (SPS y PPS) y cabeceras de corte, con lo que necesita un
//! decodificador de hardware. Todo lo leido se valida contra los limites de la especificacion; lo
//! que no hace falta (VUI, extensiones, el resto de la cabecera de corte) no se lee.

use super::bits::{Bits, ceil_log2};

/// Lado maximo de una imagen que se acepta.
pub const MAX_SIDE: u32 = crate::MAX_VIDEO_SIDE;
pub const MAX_ST_RPS: usize = 64;
pub const MAX_LT_SPS: usize = 32;
/// Imagenes de referencia de un conjunto corto (la especificacion limita a 16).
pub const MAX_RPS_PICS: usize = 16;

/// Conjunto de imagenes de referencia de corto plazo: diferencias de POC y si las usa la imagen
/// actual. `s0` de mayor a menor (negativas) y `s1` de menor a mayor (positivas).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StRps {
    pub s0: Vec<(i32, bool)>,
    pub s1: Vec<(i32, bool)>,
    /// Bits que ocupo en la cabecera de corte (0 si viene del SPS).
    pub bits: u32,
    /// NumDeltaPocs del conjunto del que se predijo (si se predijo en la cabecera de corte).
    pub ref_num_delta_pocs: u32,
}

impl StRps {
    pub fn num_delta_pocs(&self) -> u32 {
        (self.s0.len() + self.s1.len()) as u32
    }
}

/// `st_ref_pic_set(idx)`. `sets` son los ya leidos del SPS.
pub fn st_ref_pic_set(b: &mut Bits, idx: usize, num_sets: usize, sets: &[StRps]) -> Option<StRps> {
    let start = b.pos();
    let inter = idx != 0 && b.flag()?;
    let mut out = StRps::default();
    if inter {
        let delta_idx = if idx == num_sets { b.ue_max(idx as u32 - 1)? + 1 } else { 1 };
        let ref_idx = idx.checked_sub(delta_idx as usize)?;
        let r = sets.get(ref_idx)?;
        let sign = b.flag()?;
        let abs = b.ue_max(1 << 15)? as i32 + 1;
        let delta_rps = if sign { -abs } else { abs };
        let n = r.num_delta_pocs() as usize;
        let mut used = vec![false; n + 1];
        let mut use_delta = vec![true; n + 1];
        for j in 0..=n {
            used[j] = b.flag()?;
            if !used[j] {
                use_delta[j] = b.flag()?;
            }
        }
        let (neg, pos) = (r.s0.len(), r.s1.len());
        // (7-61)
        for j in (0..pos).rev() {
            let d = r.s1[j].0 + delta_rps;
            if d < 0 && use_delta[neg + j] {
                out.s0.push((d, used[neg + j]));
            }
        }
        if delta_rps < 0 && use_delta[n] {
            out.s0.push((delta_rps, used[n]));
        }
        for j in 0..neg {
            let d = r.s0[j].0 + delta_rps;
            if d < 0 && use_delta[j] {
                out.s0.push((d, used[j]));
            }
        }
        // (7-62)
        for j in (0..neg).rev() {
            let d = r.s0[j].0 + delta_rps;
            if d > 0 && use_delta[j] {
                out.s1.push((d, used[j]));
            }
        }
        if delta_rps > 0 && use_delta[n] {
            out.s1.push((delta_rps, used[n]));
        }
        for j in 0..pos {
            let d = r.s1[j].0 + delta_rps;
            if d > 0 && use_delta[neg + j] {
                out.s1.push((d, used[neg + j]));
            }
        }
        out.ref_num_delta_pocs = n as u32;
    } else {
        let neg = b.ue_max(MAX_RPS_PICS as u32)? as usize;
        let pos = b.ue_max(MAX_RPS_PICS as u32)? as usize;
        if neg + pos > MAX_RPS_PICS {
            return None;
        }
        let mut poc = 0i32;
        for _ in 0..neg {
            poc -= b.ue_max(1 << 15)? as i32 + 1;
            out.s0.push((poc, b.flag()?));
        }
        poc = 0;
        for _ in 0..pos {
            poc += b.ue_max(1 << 15)? as i32 + 1;
            out.s1.push((poc, b.flag()?));
        }
    }
    if out.s0.len() + out.s1.len() > MAX_RPS_PICS {
        return None;
    }
    out.bits = (b.pos() - start) as u32;
    Some(out)
}

/// Listas de escalado en el orden en que se codifican (diagonal), que es como las espera DXVA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScalingLists {
    pub s4: [[u8; 16]; 6],
    pub s8: [[u8; 64]; 6],
    pub s16: [[u8; 64]; 6],
    pub s32: [[u8; 64]; 2],
    pub dc16: [u8; 6],
    pub dc32: [u8; 2],
}

/// Tabla 7-6: listas 8x8 por defecto (intra e inter), en orden diagonal.
pub const DEFAULT_INTRA: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24, 22, 22, 24, 24, 22, 22, 24, 25, 25, 27,
    30, 27, 25, 25, 29, 31, 35, 35, 31, 29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
];
pub const DEFAULT_INTER: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25,
    25, 25, 25, 25, 28, 28, 28, 28, 28, 28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
];

impl Default for ScalingLists {
    fn default() -> Self {
        let d8 = |m: usize| if m < 3 { DEFAULT_INTRA } else { DEFAULT_INTER };
        ScalingLists {
            s4: [[16; 16]; 6],
            s8: [d8(0), d8(1), d8(2), d8(3), d8(4), d8(5)],
            s16: [d8(0), d8(1), d8(2), d8(3), d8(4), d8(5)],
            s32: [DEFAULT_INTRA, DEFAULT_INTER],
            dc16: [16; 6],
            dc32: [16; 2],
        }
    }
}

impl ScalingLists {
    fn list(&self, size: usize, m: usize) -> Vec<u8> {
        match size {
            0 => self.s4[m].to_vec(),
            1 => self.s8[m].to_vec(),
            2 => self.s16[m].to_vec(),
            _ => self.s32[m / 3].to_vec(),
        }
    }
    fn dc(&self, size: usize, m: usize) -> u8 {
        match size {
            2 => self.dc16[m],
            3 => self.dc32[m / 3],
            _ => 16,
        }
    }
    fn set(&mut self, size: usize, m: usize, v: &[u8], dc: u8) {
        match size {
            0 => self.s4[m].copy_from_slice(&v[..16]),
            1 => self.s8[m].copy_from_slice(&v[..64]),
            2 => {
                self.s16[m].copy_from_slice(&v[..64]);
                self.dc16[m] = dc;
            }
            _ => {
                self.s32[m / 3].copy_from_slice(&v[..64]);
                self.dc32[m / 3] = dc;
            }
        }
    }

    /// `scaling_list_data()`.
    pub fn parse(b: &mut Bits) -> Option<ScalingLists> {
        let defaults = ScalingLists::default();
        let mut s = ScalingLists::default();
        for size in 0..4usize {
            let step = if size == 3 { 3 } else { 1 };
            let mut m = 0;
            while m < 6 {
                if !b.flag()? {
                    let delta = b.ue_max((m / step) as u32)? as usize;
                    if delta == 0 {
                        s.set(size, m, &defaults.list(size, m), 16);
                    } else {
                        let r = m - delta * step;
                        let (l, dc) = (s.list(size, r), s.dc(size, r));
                        s.set(size, m, &l, dc);
                    }
                } else {
                    let n = if size == 0 { 16 } else { 64 };
                    let mut next = 8i32;
                    let mut dc = 16u8;
                    if size > 1 {
                        next = b.se_range(-7, 247)? + 8;
                        dc = next as u8;
                    }
                    let mut v = vec![0u8; n];
                    for x in v.iter_mut() {
                        let delta = b.se_range(-128, 127)?;
                        next = (next + delta + 256).rem_euclid(256);
                        *x = next as u8;
                    }
                    if v.contains(&0) || dc == 0 {
                        return None;
                    }
                    s.set(size, m, &v, dc);
                }
                m += step;
            }
        }
        Some(s)
    }
}

/// Parametros de secuencia.
#[derive(Clone, Debug)]
pub struct Sps {
    pub id: u8,
    /// general_profile_idc (1 Main, 2 Main 10).
    pub profile_idc: u8,
    pub chroma_format_idc: u8,
    pub separate_colour_plane: bool,
    pub width: u32,
    pub height: u32,
    /// Ventana de conformidad en pixeles de luma: izquierda, derecha, arriba, abajo.
    pub crop: (u32, u32, u32, u32),
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub log2_max_poc_lsb: u8,
    pub max_dec_pic_buffering_minus1: u8,
    pub max_num_reorder_pics: u8,
    pub log2_min_cb_minus3: u8,
    pub log2_diff_max_min_cb: u8,
    pub log2_min_tb_minus2: u8,
    pub log2_diff_max_min_tb: u8,
    pub max_th_depth_inter: u8,
    pub max_th_depth_intra: u8,
    pub scaling_list_enabled: bool,
    pub scaling_lists: Option<ScalingLists>,
    pub amp: bool,
    pub sao: bool,
    pub pcm: bool,
    pub pcm_bit_depth_luma_minus1: u8,
    pub pcm_bit_depth_chroma_minus1: u8,
    pub log2_min_pcm_cb_minus3: u8,
    pub log2_diff_max_min_pcm_cb: u8,
    pub pcm_loop_filter_disabled: bool,
    pub st_rps: Vec<StRps>,
    pub long_term_present: bool,
    pub lt_sps: Vec<(u32, bool)>,
    pub temporal_mvp: bool,
    pub strong_intra_smoothing: bool,
    /// Color de la VUI (sin VUI, o si no se entiende, el de por defecto).
    pub color: super::VuiColor,
}

impl Sps {
    pub fn min_cb(&self) -> u32 {
        1 << (self.log2_min_cb_minus3 + 3)
    }
    pub fn ctb_log2(&self) -> u32 {
        u32::from(self.log2_min_cb_minus3) + 3 + u32::from(self.log2_diff_max_min_cb)
    }
    pub fn pic_size_in_ctbs(&self) -> u32 {
        let c = 1u32 << self.ctb_log2();
        self.width.div_ceil(c) * self.height.div_ceil(c)
    }
    pub fn max_poc_lsb(&self) -> i32 {
        1 << self.log2_max_poc_lsb
    }
    /// 10 bits (Main 10).
    pub fn is_10bit(&self) -> bool {
        self.bit_depth_luma_minus8 > 0 || self.bit_depth_chroma_minus8 > 0
    }
}

fn profile_tier_level(b: &mut Bits, max_sub_layers_minus1: u32) -> Option<u8> {
    b.skip(3)?; // profile_space y tier
    let profile = b.u(5)? as u8;
    b.skip(32 + 4 + 43 + 1 + 8)?; // compatibilidades, banderas, reservado y nivel
    let mut sub = [(false, false); 8];
    for s in sub.iter_mut().take(max_sub_layers_minus1 as usize) {
        *s = (b.flag()?, b.flag()?);
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            b.skip(2)?;
        }
    }
    for (p, l) in sub.iter().take(max_sub_layers_minus1 as usize) {
        if *p {
            b.skip(88)?;
        }
        if *l {
            b.skip(8)?;
        }
    }
    Some(profile)
}

/// `seq_parameter_set_rbsp()` hasta lo que se necesita.
pub fn parse_sps(rbsp: &[u8]) -> Option<Sps> {
    let mut b = Bits::new(rbsp);
    b.skip(4)?; // vps id
    let max_sub_layers_minus1 = b.u(3)?;
    if max_sub_layers_minus1 > 6 {
        return None;
    }
    b.skip(1)?;
    let profile_idc = profile_tier_level(&mut b, max_sub_layers_minus1)?;
    let id = b.ue_max(15)? as u8;
    let chroma_format_idc = b.ue_max(3)? as u8;
    let separate_colour_plane = chroma_format_idc == 3 && b.flag()?;
    let width = b.ue()?;
    let height = b.ue()?;
    if !(8..=MAX_SIDE).contains(&width) || !(8..=MAX_SIDE).contains(&height) {
        return None;
    }
    let mut crop = (0, 0, 0, 0);
    if b.flag()? {
        let (sx, sy) = match chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let mut o = [0u32; 4];
        for v in o.iter_mut() {
            *v = b.ue_max(MAX_SIDE)?;
        }
        crop = (o[0] * sx, o[1] * sx, o[2] * sy, o[3] * sy);
        if crop.0 + crop.1 >= width || crop.2 + crop.3 >= height {
            return None;
        }
    }
    let bit_depth_luma_minus8 = b.ue_max(8)? as u8;
    let bit_depth_chroma_minus8 = b.ue_max(8)? as u8;
    let log2_max_poc_lsb = b.ue_max(12)? as u8 + 4;
    let ordering_all = b.flag()?;
    let mut dpb = 0u32;
    let mut reorder = 0u32;
    let first = if ordering_all { 0 } else { max_sub_layers_minus1 };
    for _ in first..=max_sub_layers_minus1 {
        dpb = b.ue_max(15)?;
        reorder = b.ue_max(dpb)?;
        b.ue()?;
    }
    let log2_min_cb_minus3 = b.ue_max(3)? as u8;
    let log2_diff_max_min_cb = b.ue_max(3)? as u8;
    let log2_min_tb_minus2 = b.ue_max(3)? as u8;
    let log2_diff_max_min_tb = b.ue_max(3)? as u8;
    let ctb_log2 = u32::from(log2_min_cb_minus3) + 3 + u32::from(log2_diff_max_min_cb);
    let min_tb_log2 = u32::from(log2_min_tb_minus2) + 2;
    if !(4..=6).contains(&ctb_log2) || min_tb_log2 >= u32::from(log2_min_cb_minus3) + 3 || min_tb_log2 + u32::from(log2_diff_max_min_tb) > 5 {
        return None;
    }
    let min_cb = 1u32 << (log2_min_cb_minus3 + 3);
    if !width.is_multiple_of(min_cb) || !height.is_multiple_of(min_cb) {
        return None;
    }
    let max_th_depth_inter = b.ue_max(ctb_log2 - min_tb_log2)? as u8;
    let max_th_depth_intra = b.ue_max(ctb_log2 - min_tb_log2)? as u8;
    let scaling_list_enabled = b.flag()?;
    let mut scaling_lists = None;
    if scaling_list_enabled {
        scaling_lists = Some(if b.flag()? { ScalingLists::parse(&mut b)? } else { ScalingLists::default() });
    }
    let amp = b.flag()?;
    let sao = b.flag()?;
    let pcm = b.flag()?;
    let (mut pl, mut pc, mut pmin, mut pdiff, mut plf) = (0, 0, 0, 0, false);
    if pcm {
        pl = b.u(4)? as u8;
        pc = b.u(4)? as u8;
        pmin = b.ue_max(2)? as u8;
        pdiff = b.ue_max(3)? as u8;
        plf = b.flag()?;
    }
    let n = b.ue_max(MAX_ST_RPS as u32)? as usize;
    let mut st_rps: Vec<StRps> = Vec::with_capacity(n);
    for i in 0..n {
        let r = st_ref_pic_set(&mut b, i, n, &st_rps)?;
        st_rps.push(r);
    }
    let long_term_present = b.flag()?;
    let mut lt_sps = Vec::new();
    if long_term_present {
        let n = b.ue_max(MAX_LT_SPS as u32)?;
        for _ in 0..n {
            lt_sps.push((b.u(u32::from(log2_max_poc_lsb))?, b.flag()?));
        }
    }
    let temporal_mvp = b.flag()?;
    let strong_intra_smoothing = b.flag()?;
    // De la VUI solo el color; una VUI cortada no invalida lo demas.
    let color = if b.flag().unwrap_or(false) { vui_color(&mut b).unwrap_or_default() } else { super::VuiColor::default() };
    Some(Sps {
        id,
        profile_idc,
        chroma_format_idc,
        separate_colour_plane,
        width,
        height,
        crop,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        log2_max_poc_lsb,
        max_dec_pic_buffering_minus1: dpb as u8,
        max_num_reorder_pics: reorder as u8,
        log2_min_cb_minus3,
        log2_diff_max_min_cb,
        log2_min_tb_minus2,
        log2_diff_max_min_tb,
        max_th_depth_inter,
        max_th_depth_intra,
        scaling_list_enabled,
        scaling_lists,
        amp,
        sao,
        pcm,
        pcm_bit_depth_luma_minus1: pl,
        pcm_bit_depth_chroma_minus1: pc,
        log2_min_pcm_cb_minus3: pmin,
        log2_diff_max_min_pcm_cb: pdiff,
        pcm_loop_filter_disabled: plf,
        st_rps,
        long_term_present,
        lt_sps,
        temporal_mvp,
        strong_intra_smoothing,
        color,
    })
}

/// Principio de `vui_parameters()` (E.2.1) hasta `matrix_coeffs`.
fn vui_color(b: &mut Bits) -> Option<super::VuiColor> {
    if b.flag()? && b.u(8)? == 255 {
        b.skip(32)?; // sar_width y sar_height
    }
    if b.flag()? {
        b.skip(1)?; // overscan_appropriate_flag
    }
    let mut c = super::VuiColor::default();
    if b.flag()? {
        b.skip(3)?; // video_format
        c.full_range = b.flag()?;
        if b.flag()? {
            b.skip(16)?; // colour_primaries y transfer_characteristics
            c.matrix_coeffs = Some(b.u(8)? as u8);
        }
    }
    Some(c)
}

/// Parametros de imagen.
#[derive(Clone, Debug, Default)]
pub struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub dependent_slice_segments_enabled: bool,
    pub output_flag_present: bool,
    pub num_extra_slice_header_bits: u8,
    pub sign_data_hiding: bool,
    pub cabac_init_present: bool,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub init_qp_minus26: i8,
    pub constrained_intra_pred: bool,
    pub transform_skip: bool,
    pub cu_qp_delta: bool,
    pub diff_cu_qp_delta_depth: u8,
    pub cb_qp_offset: i8,
    pub cr_qp_offset: i8,
    pub slice_chroma_qp_offsets_present: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass: bool,
    pub tiles: bool,
    pub entropy_coding_sync: bool,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub uniform_spacing: bool,
    pub column_width_minus1: Vec<u16>,
    pub row_height_minus1: Vec<u16>,
    pub loop_filter_across_tiles: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_override_enabled: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i8,
    pub tc_offset_div2: i8,
    pub scaling_lists: Option<ScalingLists>,
    pub lists_modification_present: bool,
    pub log2_parallel_merge_level_minus2: u8,
    pub slice_header_extension_present: bool,
}

/// `pic_parameter_set_rbsp()` hasta lo que se necesita.
pub fn parse_pps(rbsp: &[u8]) -> Option<Pps> {
    let mut b = Bits::new(rbsp);
    let mut p = Pps { id: b.ue_max(63)? as u8, sps_id: b.ue_max(15)? as u8, ..Pps::default() };
    p.dependent_slice_segments_enabled = b.flag()?;
    p.output_flag_present = b.flag()?;
    p.num_extra_slice_header_bits = b.u(3)? as u8;
    p.sign_data_hiding = b.flag()?;
    p.cabac_init_present = b.flag()?;
    p.num_ref_idx_l0_default_active_minus1 = b.ue_max(14)? as u8;
    p.num_ref_idx_l1_default_active_minus1 = b.ue_max(14)? as u8;
    p.init_qp_minus26 = b.se_range(-26 - 6 * 8, 25)? as i8;
    p.constrained_intra_pred = b.flag()?;
    p.transform_skip = b.flag()?;
    p.cu_qp_delta = b.flag()?;
    if p.cu_qp_delta {
        p.diff_cu_qp_delta_depth = b.ue_max(3)? as u8;
    }
    p.cb_qp_offset = b.se_range(-12, 12)? as i8;
    p.cr_qp_offset = b.se_range(-12, 12)? as i8;
    p.slice_chroma_qp_offsets_present = b.flag()?;
    p.weighted_pred = b.flag()?;
    p.weighted_bipred = b.flag()?;
    p.transquant_bypass = b.flag()?;
    p.tiles = b.flag()?;
    p.entropy_coding_sync = b.flag()?;
    if p.tiles {
        p.num_tile_columns_minus1 = b.ue_max(19)? as u8;
        p.num_tile_rows_minus1 = b.ue_max(21)? as u8;
        if p.num_tile_columns_minus1 == 0 && p.num_tile_rows_minus1 == 0 {
            return None;
        }
        p.uniform_spacing = b.flag()?;
        if !p.uniform_spacing {
            for _ in 0..p.num_tile_columns_minus1 {
                p.column_width_minus1.push(b.ue_max(1023)? as u16);
            }
            for _ in 0..p.num_tile_rows_minus1 {
                p.row_height_minus1.push(b.ue_max(1023)? as u16);
            }
        }
        p.loop_filter_across_tiles = b.flag()?;
    }
    p.loop_filter_across_slices = b.flag()?;
    if b.flag()? {
        p.deblocking_override_enabled = b.flag()?;
        p.deblocking_disabled = b.flag()?;
        if !p.deblocking_disabled {
            p.beta_offset_div2 = b.se_range(-6, 6)? as i8;
            p.tc_offset_div2 = b.se_range(-6, 6)? as i8;
        }
    }
    if b.flag()? {
        p.scaling_lists = Some(ScalingLists::parse(&mut b)?);
    }
    p.lists_modification_present = b.flag()?;
    p.log2_parallel_merge_level_minus2 = b.ue_max(4)? as u8;
    p.slice_header_extension_present = b.flag()?;
    Some(p)
}

/// Lo que se necesita de la cabecera de un corte.
#[derive(Clone, Debug, Default)]
pub struct SliceHeader {
    pub first_slice_in_pic: bool,
    pub no_output_of_prior_pics: bool,
    pub pps_id: u8,
    pub dependent: bool,
    pub slice_type: u8,
    pub pic_output: bool,
    pub poc_lsb: i32,
    /// Conjunto corto en uso (del SPS o de la propia cabecera).
    pub st_rps: StRps,
    /// Largo plazo: (bits bajos del POC, se usa, desplazamiento de MSB si lo lleva).
    pub lt: Vec<(i32, bool, Option<i64>)>,
}

/// Tipo de corte I.
pub const SLICE_I: u8 = 2;

/// `slice_segment_header()` hasta lo que se necesita. `ps` da el SPS y el PPS de un id de PPS.
pub fn parse_slice_header(rbsp: &[u8], nal_type: u8, ps: impl Fn(u8) -> Option<(std::sync::Arc<Sps>, std::sync::Arc<Pps>)>) -> Option<SliceHeader> {
    let mut b = Bits::new(rbsp);
    let mut h = SliceHeader { first_slice_in_pic: b.flag()?, pic_output: true, ..SliceHeader::default() };
    if (16..=23).contains(&nal_type) {
        h.no_output_of_prior_pics = b.flag()?;
    }
    h.pps_id = b.ue_max(63)? as u8;
    let (sps, pps) = ps(h.pps_id)?;
    if !h.first_slice_in_pic {
        if pps.dependent_slice_segments_enabled {
            h.dependent = b.flag()?;
        }
        let n = sps.pic_size_in_ctbs();
        let addr = b.u(ceil_log2(n))?;
        if addr >= n {
            return None;
        }
    }
    if h.dependent {
        return Some(h);
    }
    b.skip(usize::from(pps.num_extra_slice_header_bits))?;
    h.slice_type = b.ue_max(2)? as u8;
    if pps.output_flag_present {
        h.pic_output = b.flag()?;
    }
    if sps.separate_colour_plane {
        b.skip(2)?;
    }
    if nal_type != 19 && nal_type != 20 {
        h.poc_lsb = b.u(u32::from(sps.log2_max_poc_lsb))? as i32;
        if !b.flag()? {
            h.st_rps = st_ref_pic_set(&mut b, sps.st_rps.len(), sps.st_rps.len(), &sps.st_rps)?;
        } else {
            if sps.st_rps.is_empty() {
                return None;
            }
            let idx = if sps.st_rps.len() > 1 { b.u(ceil_log2(sps.st_rps.len() as u32))? as usize } else { 0 };
            let mut r = sps.st_rps.get(idx)?.clone();
            (r.bits, r.ref_num_delta_pocs) = (0, 0);
            h.st_rps = r;
        }
        if sps.long_term_present {
            let num_sps = if sps.lt_sps.is_empty() { 0 } else { b.ue_max(sps.lt_sps.len() as u32)? };
            let num_pics = b.ue_max(32)?;
            if num_sps + num_pics > 32 {
                return None;
            }
            let mut msb_cycle = 0i64;
            for i in 0..(num_sps + num_pics) {
                let (lsb, used) = if i < num_sps {
                    let idx = if sps.lt_sps.len() > 1 { b.u(ceil_log2(sps.lt_sps.len() as u32))? as usize } else { 0 };
                    let (l, u) = *sps.lt_sps.get(idx)?;
                    (l as i32, u)
                } else {
                    (b.u(u32::from(sps.log2_max_poc_lsb))? as i32, b.flag()?)
                };
                let msb = if b.flag()? {
                    let d = i64::from(b.ue_max(1 << 24)?);
                    msb_cycle = if i == 0 || i == num_sps { d } else { msb_cycle + d };
                    Some(msb_cycle)
                } else {
                    None
                };
                h.lt.push((lsb, used, msb));
            }
        }
    }
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inter_rps_prediction_matches_the_standard() {
        // Conjunto 0: -1, -2 (usados). El 1 se predice del 0 con deltaRps = -1 y todo usado:
        // primero el propio deltaRps (-1) y luego -1-1 y -2-1, segun (7-61).
        let s0 = StRps { s0: vec![(-1, true), (-2, true)], ..StRps::default() };
        // inter=1, sign=1, abs_minus1=0 ("1"), used x3 = 1,1,1: seis bits.
        let data = [0b1111_1100, 0];
        let mut b = Bits::new(&data);
        let r = st_ref_pic_set(&mut b, 1, 2, &[s0]).unwrap();
        assert_eq!(r.s0, vec![(-1, true), (-2, true), (-3, true)]);
        assert!(r.s1.is_empty());
        assert_eq!(r.bits, 6);
    }

    #[test]
    fn default_lists_are_the_standard_tables() {
        let d = ScalingLists::default();
        assert_eq!(d.s8[0][63], 115);
        assert_eq!(d.s8[3][63], 91);
        assert_eq!(d.s32[1], DEFAULT_INTER);
    }
}
