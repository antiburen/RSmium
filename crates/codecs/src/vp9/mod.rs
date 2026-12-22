//! Decodificador VP9 (VP9 Bitstream & Decoding Process Specification v0.7), perfil 0 de 8 bits.
//!
//! [`Decoder::decode`] recibe un paquete del contenedor (un fotograma o un superfotograma del
//! anexo B) y devuelve el fotograma que hay que mostrar. Toda entrada es hostil: tamanos
//! acotados por [`MAX_DIMENSION`] y [`MAX_PIXELS`], sin panicos.

// Los bucles siguen los indices de la especificacion, que es la referencia para revisar el codigo.
#![allow(clippy::needless_range_loop)]

mod bits;
mod decode;
mod frame;
pub(crate) mod lf;
mod probs;
mod recon;
pub(crate) mod tables;
mod txfm;

use bits::{BitReader, BoolDecoder};
pub use frame::{Frame, Plane};
use probs::{Counts, Probs};
use std::sync::Arc;

/// Lado maximo de un fotograma (el mismo que acepta Chrome); el area la limita [`MAX_PIXELS`].
pub const MAX_DIMENSION: usize = 32767;
/// Muestras de luma maximas por fotograma (8K).
pub const MAX_PIXELS: usize = 8192 * 4352;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Unsupported(&'static str),
}

pub(crate) const KEY_FRAME: u32 = 0;
pub(crate) const INTRA_FRAME: i8 = 0;
pub(crate) const LAST_FRAME: i8 = 1;
pub(crate) const GOLDEN_FRAME: i8 = 2;
pub(crate) const ALTREF_FRAME: i8 = 3;
pub(crate) const NONE_FRAME: i8 = -1;
pub(crate) const SWITCHABLE: u8 = 4;
pub(crate) const TX_MODE_SELECT: usize = 4;
pub(crate) const SINGLE_REFERENCE: u8 = 0;
pub(crate) const COMPOUND_REFERENCE: u8 = 1;
pub(crate) const REFERENCE_MODE_SELECT: u8 = 2;
pub(crate) const SEG_LVL_ALT_Q: usize = 0;
pub(crate) const SEG_LVL_ALT_L: usize = 1;
pub(crate) const SEG_LVL_REF_FRAME: usize = 2;
pub(crate) const SEG_LVL_SKIP: usize = 3;

/// Lo que dice la cabecera de un fotograma (secciones 6.2 y 6.3).
#[derive(Clone, Default)]
pub(crate) struct Header {
    pub show_existing_frame: bool,
    pub frame_to_show: usize,
    pub frame_type: u32,
    pub show_frame: bool,
    pub error_resilient: bool,
    pub intra_only: bool,
    pub reset_frame_context: u32,
    pub refresh_frame_flags: u32,
    pub ref_frame_idx: [usize; 3],
    pub width: usize,
    pub height: usize,
    pub allow_hp: bool,
    pub interp_filter: u8,
    pub refresh_frame_context: bool,
    pub frame_parallel: bool,
    pub frame_context_idx: usize,
    pub lf_level: i32,
    pub lf_sharpness: i32,
    pub base_q_idx: i32,
    pub delta_q_y_dc: i32,
    pub delta_q_uv_dc: i32,
    pub delta_q_uv_ac: i32,
    pub lossless: bool,
    pub seg_enabled: bool,
    pub seg_update_map: bool,
    pub seg_tree_probs: [u8; 7],
    pub seg_pred_probs: [u8; 3],
    pub seg_temporal_update: bool,
    pub tile_cols_log2: u32,
    pub tile_rows_log2: u32,
    pub header_size: usize,
    pub tx_mode: usize,
    pub reference_mode: u8,
    pub comp_fixed_ref: i8,
    pub comp_var_ref: [i8; 2],
    pub intra: bool,
    pub color_space: u8,
    pub color_range: u8,
}

/// Estado que persiste entre fotogramas.
#[derive(Clone)]
pub(crate) struct Persist {
    pub lf_delta_enabled: bool,
    pub lf_delta_update: bool,
    pub lf_ref_deltas: [i32; 4],
    pub lf_mode_deltas: [i32; 2],
    pub seg_abs_delta: bool,
    pub feature_enabled: [[bool; 4]; 8],
    pub feature_data: [[i32; 4]; 8],
    pub ref_frame_sign_bias: [bool; 4],
}

impl Persist {
    fn reset(&mut self) {
        self.feature_enabled = [[false; 4]; 8];
        self.feature_data = [[0; 4]; 8];
        self.seg_abs_delta = false;
        self.lf_delta_enabled = true;
        self.lf_ref_deltas = [1, 0, -1, -1];
        self.lf_mode_deltas = [0, 0];
        self.ref_frame_sign_bias = [false; 4];
    }
}

/// Lo que guarda una ranura de referencia.
#[derive(Clone)]
pub(crate) struct RefSlot {
    pub frame: Arc<Frame>,
}

pub struct Decoder {
    probs: Probs,
    saved: [Probs; 4],
    persist: Persist,
    refs: [Option<RefSlot>; 8],
    last_width: usize,
    last_height: usize,
    last_show_frame: bool,
    last_frame_type: u32,
    first_size: bool,
    /// Mapa de segmentos y vectores del fotograma anterior.
    prev_segment_ids: Vec<u8>,
    /// Informacion de modo del fotograma anterior (sus vectores) y la del que se decodifica:
    /// se intercambian al acabar cada fotograma, sin reservar ni copiar.
    prev_mi: Vec<decode::MiInfo>,
    mi: Vec<decode::MiInfo>,
    /// Fotogramas que ya no usa nadie, para no reservar (ni poner a cero) uno nuevo cada vez.
    pool: Vec<Frame>,
    pub(crate) threads: usize,
    /// Lado mayor y menor que se aceptan (ver [`Decoder::set_max_size`]).
    max_size: (usize, usize),
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        let mut persist = Persist {
            lf_delta_enabled: false,
            lf_delta_update: false,
            lf_ref_deltas: [0; 4],
            lf_mode_deltas: [0; 2],
            seg_abs_delta: false,
            feature_enabled: [[false; 4]; 8],
            feature_data: [[0; 4]; 8],
            ref_frame_sign_bias: [false; 4],
        };
        persist.reset();
        Decoder {
            probs: Probs::default(),
            saved: std::array::from_fn(|_| Probs::default()),
            persist,
            refs: Default::default(),
            last_width: 0,
            last_height: 0,
            last_show_frame: false,
            last_frame_type: KEY_FRAME,
            first_size: true,
            prev_segment_ids: Vec::new(),
            prev_mi: Vec::new(),
            mi: Vec::new(),
            pool: Vec::new(),
            threads: 1,
            max_size: (MAX_DIMENSION, MAX_DIMENSION),
        }
    }

    /// Hilos para decodificar columnas de teselas y el filtro (1 = todo en el llamante).
    pub fn set_threads(&mut self, n: usize) {
        self.threads = n.clamp(1, 16);
    }

    /// Tamano maximo de fotograma, en cualquier orientacion (`big` el lado mayor, `small` el
    /// menor). Se comprueba en la cabecera de cada fotograma (tambien ocultos y solo intra), antes
    /// de reservar nada; mas grande es [`Error::Unsupported`].
    pub fn set_max_size(&mut self, big: usize, small: usize) {
        self.max_size = (big.min(MAX_DIMENSION), small.min(big).min(MAX_DIMENSION));
    }

    /// Decodifica un paquete (quiza una supertrama, anexo B) y devuelve el fotograma que se muestra.
    /// Si la supertrama trae varios visibles (capas espaciales de SVC), se muestra el ultimo,
    /// como hace libvpx en Chrome.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Arc<Frame>>, Error> {
        let mut out = None;
        for range in superframe_index(data) {
            if let Some(f) = self.decode_frame(&data[range])? {
                out = Some(f);
            }
        }
        Ok(out)
    }

    fn decode_frame(&mut self, data: &[u8]) -> Result<Option<Arc<Frame>>, Error> {
        let mut h = Header::default();
        let mut br = BitReader::new(data);
        self.uncompressed_header(&mut br, &mut h)?;
        if h.show_existing_frame {
            let slot = self.refs[h.frame_to_show].as_ref().ok_or(Error::Invalid("fotograma a mostrar vacio"))?;
            return Ok(Some(slot.frame.clone()));
        }
        br.byte_align();
        let start = br.position() / 8;
        if br.overrun() || start > data.len() {
            return Err(Error::Invalid("cabecera truncada"));
        }
        if h.header_size == 0 {
            return Err(Error::Invalid("cabecera comprimida vacia"));
        }
        let comp_end = start.checked_add(h.header_size).filter(|&e| e <= data.len()).ok_or(Error::Invalid("cabecera comprimida truncada"))?;
        // load_probs / load_probs2 del contexto elegido.
        let ctx = h.frame_context_idx;
        let saved = self.saved[ctx].clone();
        self.probs.load(&saved, true);
        let mut bd = BoolDecoder::new(&data[start..comp_end]).ok_or(Error::Invalid("decodificador booleano"))?;
        self.compressed_header(&mut bd, &mut h);
        let tiles = &data[comp_end..];
        let mut counts = Counts::default();
        // Un fotograma reutilizado trae muestras viejas: la decodificacion escribe todo el area
        // de bloques antes de leerla, igual que con uno nuevo.
        let mut frame = match self.pool.pop() {
            Some(f) if f.width == h.width && f.height == h.height => f,
            _ => Frame::new(h.width, h.height, 1, 1),
        };
        frame.color_space = h.color_space;
        frame.color_range = h.color_range;
        let mut mi = std::mem::take(&mut self.mi);
        let mut lf = (h.lf_level != 0).then(|| lf::LoopFilter::new(&h, &self.persist));
        let decoded = decode::decode_tiles(self, &h, tiles, &mut frame, &mut counts, &mut mi, lf.as_mut());
        if let Err(e) = decoded {
            self.mi = mi;
            return Err(e);
        }
        // refresh_probs (6.1.2): la adaptacion parte de las probabilidades guardadas, no de las
        // actualizadas hacia delante en la cabecera comprimida.
        if !h.error_resilient && !h.frame_parallel {
            let saved = self.saved[ctx].clone();
            self.probs.load(&saved, false);
            let factor = if h.intra || self.last_frame_type != KEY_FRAME { 112 } else { 128 };
            probs::adapt_coef_probs(&mut self.probs, &counts, factor);
            if !h.intra {
                self.probs.tx8 = saved.tx8;
                self.probs.tx16 = saved.tx16;
                self.probs.tx32 = saved.tx32;
                self.probs.skip = saved.skip;
                probs::adapt_noncoef_probs(&mut self.probs, &counts, h.interp_filter == SWITCHABLE, h.tx_mode == TX_MODE_SELECT, h.allow_hp);
            }
        }
        if h.refresh_frame_context {
            self.saved[ctx] = self.probs.clone();
        }
        // Mapa de segmentos y vectores para el siguiente fotograma.
        if h.seg_enabled && h.seg_update_map {
            self.prev_segment_ids = mi.iter().map(|m| m.seg_id).collect();
        }
        self.mi = std::mem::replace(&mut self.prev_mi, mi);
        self.last_show_frame = h.show_frame;
        self.last_frame_type = h.frame_type;
        let frame = Arc::new(frame);
        for i in 0..8 {
            // El fotograma que sale de la ranura vuelve a la reserva si ya no lo usa nadie.
            if (h.refresh_frame_flags >> i) & 1 == 1
                && let Some(old) = self.refs[i].replace(RefSlot { frame: frame.clone() })
                && let Ok(f) = Arc::try_unwrap(old.frame)
                && self.pool.len() < 2
            {
                self.pool.push(f);
            }
        }
        Ok(if h.show_frame { Some(frame) } else { None })
    }

    fn uncompressed_header(&mut self, br: &mut BitReader, h: &mut Header) -> Result<(), Error> {
        if br.f(2) != 2 {
            return Err(Error::Invalid("frame_marker"));
        }
        let profile = br.bit() | (br.bit() << 1);
        if profile == 3 {
            br.bit();
        }
        if profile != 0 {
            return Err(Error::Unsupported("perfil de VP9 distinto de 0"));
        }
        h.show_existing_frame = br.bit() == 1;
        if h.show_existing_frame {
            h.frame_to_show = br.f(3) as usize;
            return Ok(());
        }
        h.frame_type = br.bit();
        h.show_frame = br.bit() == 1;
        h.error_resilient = br.bit() == 1;
        let p = &mut self.persist;
        if h.frame_type == KEY_FRAME {
            frame_sync(br)?;
            color_config(br, h)?;
            frame_size(br, h)?;
            render_size(br);
            h.refresh_frame_flags = 0xFF;
            h.intra = true;
        } else {
            h.intra_only = if h.show_frame { false } else { br.bit() == 1 };
            h.intra = h.intra_only;
            h.reset_frame_context = if h.error_resilient { 0 } else { br.f(2) };
            if h.intra_only {
                frame_sync(br)?;
                h.refresh_frame_flags = br.f(8);
                frame_size(br, h)?;
                render_size(br);
            } else {
                h.refresh_frame_flags = br.f(8);
                for i in 0..3 {
                    h.ref_frame_idx[i] = br.f(3) as usize;
                    p.ref_frame_sign_bias[1 + i] = br.bit() == 1;
                }
                // frame_size_with_refs
                let mut found = false;
                for i in 0..3 {
                    if br.bit() == 1 {
                        let r = self.refs[h.ref_frame_idx[i]].as_ref().ok_or(Error::Invalid("referencia vacia"))?;
                        h.width = r.frame.width;
                        h.height = r.frame.height;
                        found = true;
                        break;
                    }
                }
                if !found {
                    frame_size(br, h)?;
                }
                render_size(br);
                h.allow_hp = br.bit() == 1;
                h.interp_filter = if br.bit() == 1 { SWITCHABLE } else { [1u8, 0, 2, 3][br.f(2) as usize] };
                // Basta con una referencia de escala valida (como libvpx): las demas solo son un
                // error si un bloque las usa (en SVC quedan capas de otro tamano en las ranuras).
                let mut any_valid = false;
                for i in 0..3 {
                    let r = self.refs[h.ref_frame_idx[i]].as_ref().ok_or(Error::Invalid("referencia vacia"))?;
                    any_valid |= scale_valid(h.width, h.height, r.frame.width, r.frame.height);
                }
                if !any_valid {
                    return Err(Error::Invalid("escala de referencia fuera de rango"));
                }
            }
        }
        if h.width == 0 || h.height == 0 || h.width > MAX_DIMENSION || h.height > MAX_DIMENSION || h.width * h.height > MAX_PIXELS {
            return Err(Error::Unsupported("tamano de fotograma"));
        }
        if h.width.max(h.height) > self.max_size.0 || h.width.min(h.height) > self.max_size.1 {
            return Err(Error::Unsupported("fotograma mayor que el maximo pedido"));
        }
        if h.error_resilient {
            h.refresh_frame_context = false;
            h.frame_parallel = true;
        } else {
            h.refresh_frame_context = br.bit() == 1;
            h.frame_parallel = br.bit() == 1;
        }
        h.frame_context_idx = br.f(2) as usize;
        if h.intra || h.error_resilient {
            // setup_past_independence
            self.persist.reset();
            self.probs = Probs::default();
            self.prev_segment_ids.clear();
            if h.frame_type == KEY_FRAME || h.error_resilient || h.reset_frame_context == 3 {
                for s in self.saved.iter_mut() {
                    *s = Probs::default();
                }
            } else if h.reset_frame_context == 2 {
                self.saved[h.frame_context_idx] = Probs::default();
            }
            h.frame_context_idx = 0;
        }
        // compute_image_size: mapa de segmentos y uso de vectores previos.
        let size_changed = self.first_size || h.width != self.last_width || h.height != self.last_height;
        if size_changed {
            self.prev_segment_ids.clear();
            self.prev_mi.clear();
        }
        self.first_size = false;
        self.last_width = h.width;
        self.last_height = h.height;
        let p = &mut self.persist;
        // loop_filter_params
        h.lf_level = br.f(6) as i32;
        h.lf_sharpness = br.f(3) as i32;
        p.lf_delta_enabled = br.bit() == 1;
        p.lf_delta_update = false;
        if p.lf_delta_enabled {
            p.lf_delta_update = br.bit() == 1;
            if p.lf_delta_update {
                for i in 0..4 {
                    if br.bit() == 1 {
                        p.lf_ref_deltas[i] = br.s(6);
                    }
                }
                for i in 0..2 {
                    if br.bit() == 1 {
                        p.lf_mode_deltas[i] = br.s(6);
                    }
                }
            }
        }
        // quantization_params
        h.base_q_idx = br.f(8) as i32;
        let mut dq = || if br.bit() == 1 { br.s(4) } else { 0 };
        h.delta_q_y_dc = dq();
        h.delta_q_uv_dc = dq();
        h.delta_q_uv_ac = dq();
        h.lossless = h.base_q_idx == 0 && h.delta_q_y_dc == 0 && h.delta_q_uv_dc == 0 && h.delta_q_uv_ac == 0;
        // segmentation_params
        h.seg_enabled = br.bit() == 1;
        h.seg_tree_probs = [255; 7];
        h.seg_pred_probs = [255; 3];
        if h.seg_enabled {
            h.seg_update_map = br.bit() == 1;
            if h.seg_update_map {
                for i in 0..7 {
                    h.seg_tree_probs[i] = read_prob(br);
                }
                h.seg_temporal_update = br.bit() == 1;
                for i in 0..3 {
                    h.seg_pred_probs[i] = if h.seg_temporal_update { read_prob(br) } else { 255 };
                }
            }
            if br.bit() == 1 {
                p.seg_abs_delta = br.bit() == 1;
                const BITS: [u32; 4] = [8, 6, 2, 0];
                const SIGNED: [bool; 4] = [true, true, false, false];
                for i in 0..8 {
                    for j in 0..4 {
                        let mut v = 0;
                        let en = br.bit() == 1;
                        p.feature_enabled[i][j] = en;
                        if en {
                            v = br.f(BITS[j]) as i32;
                            if SIGNED[j] && br.bit() == 1 {
                                v = -v;
                            }
                        }
                        p.feature_data[i][j] = v;
                    }
                }
            }
        }
        // tile_info
        let mi_cols = (h.width + 7) >> 3;
        let sb64_cols = (mi_cols + 7) >> 3;
        let mut min_log2 = 0u32;
        while (64usize << min_log2) < sb64_cols {
            min_log2 += 1;
        }
        let mut max_log2 = 1u32;
        while (sb64_cols >> max_log2) >= 4 {
            max_log2 += 1;
        }
        max_log2 -= 1;
        h.tile_cols_log2 = min_log2;
        while h.tile_cols_log2 < max_log2 {
            if br.bit() == 1 {
                h.tile_cols_log2 += 1;
            } else {
                break;
            }
        }
        h.tile_rows_log2 = br.bit();
        if h.tile_rows_log2 == 1 {
            h.tile_rows_log2 += br.bit();
        }
        h.header_size = br.f(16) as usize;
        if br.overrun() {
            return Err(Error::Invalid("cabecera truncada"));
        }
        Ok(())
    }

    fn compressed_header(&mut self, d: &mut BoolDecoder, h: &mut Header) {
        let p = &mut self.probs;
        h.tx_mode = if h.lossless {
            0
        } else {
            let mut m = d.literal(2) as usize;
            if m == 3 {
                m += d.literal(1) as usize;
            }
            m
        };
        if h.tx_mode == TX_MODE_SELECT {
            for i in 0..2 {
                probs::diff_update_prob(d, &mut p.tx8[i][0]);
            }
            for i in 0..2 {
                for j in 0..2 {
                    probs::diff_update_prob(d, &mut p.tx16[i][j]);
                }
            }
            for i in 0..2 {
                for j in 0..3 {
                    probs::diff_update_prob(d, &mut p.tx32[i][j]);
                }
            }
        }
        probs::read_coef_probs(d, p, usize::from(tables::TX_MODE_TO_BIGGEST_TX_SIZE[h.tx_mode]));
        for v in p.skip.iter_mut() {
            probs::diff_update_prob(d, v);
        }
        if !h.intra {
            for row in p.inter_mode.iter_mut() {
                for v in row.iter_mut() {
                    probs::diff_update_prob(d, v);
                }
            }
            if h.interp_filter == SWITCHABLE {
                for row in p.interp_filter.iter_mut() {
                    for v in row.iter_mut() {
                        probs::diff_update_prob(d, v);
                    }
                }
            }
            for v in p.is_inter.iter_mut() {
                probs::diff_update_prob(d, v);
            }
            // frame_reference_mode
            let sb = &self.persist.ref_frame_sign_bias;
            let compound_allowed = sb[2] != sb[1] || sb[3] != sb[1];
            h.reference_mode = SINGLE_REFERENCE;
            if compound_allowed {
                if d.literal(1) == 1 {
                    h.reference_mode = if d.literal(1) == 0 { COMPOUND_REFERENCE } else { REFERENCE_MODE_SELECT };
                }
                // setup_compound_reference_mode
                if sb[1] == sb[2] {
                    h.comp_fixed_ref = ALTREF_FRAME;
                    h.comp_var_ref = [LAST_FRAME, GOLDEN_FRAME];
                } else if sb[1] == sb[3] {
                    h.comp_fixed_ref = GOLDEN_FRAME;
                    h.comp_var_ref = [LAST_FRAME, ALTREF_FRAME];
                } else {
                    h.comp_fixed_ref = LAST_FRAME;
                    h.comp_var_ref = [GOLDEN_FRAME, ALTREF_FRAME];
                }
            }
            if h.reference_mode == REFERENCE_MODE_SELECT {
                for v in p.comp_mode.iter_mut() {
                    probs::diff_update_prob(d, v);
                }
            }
            if h.reference_mode != COMPOUND_REFERENCE {
                for row in p.single_ref.iter_mut() {
                    probs::diff_update_prob(d, &mut row[0]);
                    probs::diff_update_prob(d, &mut row[1]);
                }
            }
            if h.reference_mode != SINGLE_REFERENCE {
                for v in p.comp_ref.iter_mut() {
                    probs::diff_update_prob(d, v);
                }
            }
            for row in p.y_mode.iter_mut() {
                for v in row.iter_mut() {
                    probs::diff_update_prob(d, v);
                }
            }
            for row in p.partition.iter_mut() {
                for v in row.iter_mut() {
                    probs::diff_update_prob(d, v);
                }
            }
            probs::read_mv_probs(d, p, h.allow_hp);
        }
    }
}

fn frame_sync(br: &mut BitReader) -> Result<(), Error> {
    if br.f(8) != 0x49 || br.f(8) != 0x83 || br.f(8) != 0x42 {
        return Err(Error::Invalid("codigo de sincronismo"));
    }
    Ok(())
}

fn color_config(br: &mut BitReader, h: &mut Header) -> Result<(), Error> {
    // Perfil 0: 8 bits y 4:2:0.
    h.color_space = br.f(3) as u8;
    if h.color_space == 7 {
        return Err(Error::Unsupported("RGB en perfil 0"));
    }
    h.color_range = br.bit() as u8;
    Ok(())
}

fn frame_size(br: &mut BitReader, h: &mut Header) -> Result<(), Error> {
    h.width = br.f(16) as usize + 1;
    h.height = br.f(16) as usize + 1;
    Ok(())
}

fn render_size(br: &mut BitReader) {
    if br.bit() == 1 {
        br.f(16);
        br.f(16);
    }
}

fn read_prob(br: &mut BitReader) -> u8 {
    if br.bit() == 1 { br.f(8) as u8 } else { 255 }
}

/// Fotogramas de un paquete segun el indice de superfotograma (anexo B).
#[allow(clippy::single_range_in_vec_init)]
fn superframe_index(data: &[u8]) -> Vec<std::ops::Range<usize>> {
    let whole = vec![0..data.len()];
    let Some(&last) = data.last() else { return whole };
    if last & 0xE0 != 0xC0 {
        return whole;
    }
    let sz_bytes = usize::from((last >> 3) & 3) + 1;
    let n = usize::from(last & 7) + 1;
    let index_size = 2 + n * sz_bytes;
    if data.len() < index_size || data[data.len() - index_size] != last {
        return whole;
    }
    let mut pos = data.len() - index_size + 1;
    let mut out = Vec::with_capacity(n);
    let mut start = 0usize;
    for _ in 0..n {
        let mut size = 0usize;
        for b in 0..sz_bytes {
            size |= usize::from(data[pos + b]) << (8 * b);
        }
        pos += sz_bytes;
        let end = start.saturating_add(size);
        if end > data.len() - index_size {
            break;
        }
        if size > 0 {
            out.push(start..end);
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests;

/// Una referencia se puede escalar si no es mas del doble de grande ni 16 veces mas pequena.
pub(crate) fn scale_valid(w: usize, h: usize, rw: usize, rh: usize) -> bool {
    2 * w >= rw && 2 * h >= rh && w <= 16 * rw && h <= 16 * rh
}
