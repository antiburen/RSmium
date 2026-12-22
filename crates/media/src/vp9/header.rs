//! Cabecera sin comprimir de VP9 (seccion 6.2 de la especificacion) y division de supertramas
//! (anexo B): lo que el anfitrion lee para el decodificador de hardware. La cabecera comprimida y
//! las teselas las lee el hardware.
//!
//! Entrada hostil: la lectura se acota a los bytes que hay (pasado el final se leen ceros y se
//! marca), y lo que no cumple la especificacion es un error, nunca un panico.

/// Tipo de fotograma clave.
pub const KEY_FRAME: u8 = 0;
/// `interp_filter` que se elige por bloque.
pub const SWITCHABLE: u8 = 4;
/// Espacios de color (`color_space`); RGB solo en los perfiles 4:4:4.
pub const CS_BT_601: u8 = 1;
pub const CS_BT_709: u8 = 2;
pub const CS_SMPTE_170: u8 = 3;
pub const CS_SMPTE_240: u8 = 4;
pub const CS_BT_2020: u8 = 5;
const CS_RGB: u8 = 7;

/// Lector de bits, del mas significativo al menos.
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    over: bool,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0, over: false }
    }

    pub fn bit(&mut self) -> u32 {
        let Some(&b) = self.data.get(self.pos / 8) else {
            self.over = true;
            return 0;
        };
        let v = (b >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        u32::from(v)
    }

    /// `f(n)`, con `n` hasta 32.
    pub fn f(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| (v << 1) | self.bit())
    }

    /// `su(n)`: magnitud y despues el signo.
    pub fn s(&mut self, n: u32) -> i32 {
        let v = self.f(n) as i32;
        if self.bit() == 1 { -v } else { v }
    }

    /// Si se leyo pasado el final.
    pub fn overrun(&self) -> bool {
        self.over
    }

    /// Bytes leidos, contando el ultimo empezado.
    pub fn bytes(&self) -> usize {
        self.pos.div_ceil(8)
    }
}

/// Por que no se puede usar un fotograma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// No cumple la especificacion o esta truncado.
    Invalid(&'static str),
    /// Valido pero fuera de lo que se hace por hardware (4:4:4, 12 bits).
    Unsupported(&'static str),
    /// Usa una ranura de referencia vacia (normal al empezar o tras un salto).
    NoReference,
}

/// Lo que se conserva entre fotogramas (seccion 7.2): deltas del filtro de bucle, datos de
/// segmentos y tamanos de las ranuras de referencia.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Persist {
    pub ref_deltas: [i8; 4],
    pub mode_deltas: [i8; 2],
    pub seg_abs_delta: bool,
    pub feature_enabled: [[bool; 4]; 8],
    pub feature_data: [[i16; 4]; 8],
    /// Tamano de cada ranura (0: vacia).
    pub ref_size: [(u32, u32); 8],
    /// Profundidad y submuestreo del flujo (de la ultima clave o intra).
    pub bit_depth: u8,
    pub subsampling: (u8, u8),
}

impl Default for Persist {
    fn default() -> Self {
        let mut p = Persist {
            ref_deltas: [0; 4],
            mode_deltas: [0; 2],
            seg_abs_delta: false,
            feature_enabled: [[false; 4]; 8],
            feature_data: [[0; 4]; 8],
            ref_size: [(0, 0); 8],
            bit_depth: 8,
            subsampling: (1, 1),
        };
        p.reset();
        p
    }
}

impl Persist {
    /// `setup_past_independence`: deltas y segmentos por defecto.
    pub fn reset(&mut self) {
        self.ref_deltas = [1, 0, -1, -1];
        self.mode_deltas = [0, 0];
        self.seg_abs_delta = false;
        self.feature_enabled = [[false; 4]; 8];
        self.feature_data = [[0; 4]; 8];
    }
}

/// Cabecera sin comprimir de un fotograma.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub profile: u8,
    pub show_existing_frame: bool,
    pub frame_to_show: u8,
    pub frame_type: u8,
    pub show_frame: bool,
    pub error_resilient: bool,
    pub intra_only: bool,
    pub reset_frame_context: u8,
    pub refresh_frame_flags: u8,
    pub ref_frame_idx: [u8; 3],
    pub ref_frame_sign_bias: [bool; 4],
    pub width: u32,
    pub height: u32,
    pub allow_hp: bool,
    /// Como en la especificacion: 0 EIGHTTAP, 1 SMOOTH, 2 SHARP, 3 BILINEAR, 4 SWITCHABLE.
    pub interp_filter: u8,
    pub refresh_frame_context: bool,
    pub frame_parallel: bool,
    pub frame_context_idx: u8,
    pub lf_level: u8,
    pub lf_sharpness: u8,
    pub lf_delta_enabled: bool,
    pub lf_delta_update: bool,
    pub base_q_idx: u8,
    pub delta_q_y_dc: i8,
    pub delta_q_uv_dc: i8,
    pub delta_q_uv_ac: i8,
    pub seg_enabled: bool,
    pub seg_update_map: bool,
    pub seg_temporal_update: bool,
    pub seg_tree_probs: [u8; 7],
    pub seg_pred_probs: [u8; 3],
    pub tile_cols_log2: u8,
    pub tile_rows_log2: u8,
    /// Bytes de esta cabecera (alineada a byte) y de la comprimida que la sigue.
    pub uncompressed_size: usize,
    pub compressed_size: usize,
    pub color_space: u8,
    pub color_range: u8,
}

impl Header {
    /// Fotograma sin referencias (clave o solo intra).
    pub fn intra(&self) -> bool {
        self.frame_type == KEY_FRAME || self.intra_only
    }
}

fn frame_sync(br: &mut BitReader) -> Result<(), HeaderError> {
    if br.f(24) != 0x49_83_42 {
        return Err(HeaderError::Invalid("codigo de sincronismo"));
    }
    Ok(())
}

fn color_config(br: &mut BitReader, h: &mut Header, p: &mut Persist) -> Result<(), HeaderError> {
    p.bit_depth = if h.profile >= 2 { if br.bit() == 1 { 12 } else { 10 } } else { 8 };
    h.color_space = br.f(3) as u8;
    if h.color_space != CS_RGB {
        h.color_range = br.bit() as u8;
        p.subsampling = if h.profile == 1 || h.profile == 3 {
            let s = (br.bit() as u8, br.bit() as u8);
            br.bit();
            // Los perfiles 1 y 3 son los que no son 4:2:0 (seccion 7.2).
            if s == (1, 1) {
                return Err(HeaderError::Invalid("4:2:0 en un perfil 1 o 3"));
            }
            s
        } else {
            (1, 1)
        };
    } else {
        h.color_range = 1;
        if h.profile == 0 || h.profile == 2 {
            return Err(HeaderError::Invalid("RGB en un perfil 4:2:0"));
        }
        p.subsampling = (0, 0);
        br.bit();
    }
    Ok(())
}

fn frame_size(br: &mut BitReader, h: &mut Header) {
    h.width = br.f(16) + 1;
    h.height = br.f(16) + 1;
}

fn render_size(br: &mut BitReader) {
    if br.bit() == 1 {
        br.f(32);
    }
}

fn read_prob(br: &mut BitReader) -> u8 {
    if br.bit() == 1 { br.f(8) as u8 } else { 255 }
}

/// Lee la cabecera sin comprimir de `data` y actualiza `p` como lo haria el decodificador. Si
/// falla, `p` puede quedar a medias: quien llama debe esperar al siguiente fotograma clave.
pub fn parse(data: &[u8], p: &mut Persist) -> Result<Header, HeaderError> {
    let mut br = BitReader::new(data);
    let mut h = Header::default();
    if br.f(2) != 2 {
        return Err(HeaderError::Invalid("frame_marker"));
    }
    h.profile = (br.bit() | (br.bit() << 1)) as u8;
    if h.profile == 3 && br.bit() != 0 {
        return Err(HeaderError::Invalid("bit reservado del perfil"));
    }
    h.show_existing_frame = br.bit() == 1;
    if h.show_existing_frame {
        h.frame_to_show = br.f(3) as u8;
        h.uncompressed_size = br.bytes();
        return if br.overrun() { Err(HeaderError::Invalid("cabecera truncada")) } else { Ok(h) };
    }
    h.frame_type = br.bit() as u8;
    h.show_frame = br.bit() == 1;
    h.error_resilient = br.bit() == 1;
    if h.frame_type == KEY_FRAME {
        frame_sync(&mut br)?;
        color_config(&mut br, &mut h, p)?;
        frame_size(&mut br, &mut h);
        render_size(&mut br);
        h.refresh_frame_flags = 0xFF;
    } else {
        h.intra_only = if h.show_frame { false } else { br.bit() == 1 };
        h.reset_frame_context = if h.error_resilient { 0 } else { br.f(2) as u8 };
        if h.intra_only {
            frame_sync(&mut br)?;
            if h.profile > 0 {
                color_config(&mut br, &mut h, p)?;
            } else {
                // Perfil 0: 8 bits y 4:2:0, BT.601 (seccion 6.2).
                p.bit_depth = 8;
                p.subsampling = (1, 1);
                h.color_space = 1;
            }
            h.refresh_frame_flags = br.f(8) as u8;
            frame_size(&mut br, &mut h);
            render_size(&mut br);
        } else {
            h.refresh_frame_flags = br.f(8) as u8;
            for i in 0..3 {
                h.ref_frame_idx[i] = br.f(3) as u8;
                h.ref_frame_sign_bias[1 + i] = br.bit() == 1;
            }
            let mut found = false;
            for i in 0..3 {
                if br.bit() == 1 {
                    let (w, hh) = p.ref_size[usize::from(h.ref_frame_idx[i])];
                    if w == 0 {
                        return Err(HeaderError::NoReference);
                    }
                    (h.width, h.height) = (w, hh);
                    found = true;
                    break;
                }
            }
            if !found {
                frame_size(&mut br, &mut h);
            }
            render_size(&mut br);
            h.allow_hp = br.bit() == 1;
            h.interp_filter = if br.bit() == 1 { SWITCHABLE } else { [1u8, 0, 2, 3][br.f(2) as usize] };
            for i in 0..3 {
                let (rw, rh) = p.ref_size[usize::from(h.ref_frame_idx[i])];
                if rw == 0 {
                    return Err(HeaderError::NoReference);
                }
                // Seccion 7.2: cada referencia, como mucho el doble de grande y 16 veces mas
                // pequena que el fotograma. Se exige a las tres (libvpx solo a las que usa): el
                // hardware no se entera de cuales usa y escalar fuera de eso no esta definido.
                if 2 * h.width < rw || 2 * h.height < rh || h.width > 16 * rw || h.height > 16 * rh {
                    return Err(HeaderError::Invalid("referencia con una escala fuera de 1/16 a 2"));
                }
            }
        }
    }
    if p.bit_depth == 12 || p.subsampling != (1, 1) {
        return Err(HeaderError::Unsupported("VP9 de 12 bits o sin submuestreo 4:2:0"));
    }
    if h.error_resilient {
        h.refresh_frame_context = false;
        h.frame_parallel = true;
    } else {
        h.refresh_frame_context = br.bit() == 1;
        h.frame_parallel = br.bit() == 1;
    }
    h.frame_context_idx = br.f(2) as u8;
    if h.intra() || h.error_resilient {
        p.reset();
    }
    // loop_filter_params
    h.lf_level = br.f(6) as u8;
    h.lf_sharpness = br.f(3) as u8;
    h.lf_delta_enabled = br.bit() == 1;
    if h.lf_delta_enabled {
        h.lf_delta_update = br.bit() == 1;
        if h.lf_delta_update {
            for d in p.ref_deltas.iter_mut().chain(p.mode_deltas.iter_mut()) {
                if br.bit() == 1 {
                    *d = br.s(6) as i8;
                }
            }
        }
    }
    // quantization_params
    h.base_q_idx = br.f(8) as u8;
    let mut dq = || if br.bit() == 1 { br.s(4) as i8 } else { 0 };
    h.delta_q_y_dc = dq();
    h.delta_q_uv_dc = dq();
    h.delta_q_uv_ac = dq();
    // segmentation_params
    h.seg_enabled = br.bit() == 1;
    h.seg_tree_probs = [255; 7];
    h.seg_pred_probs = [255; 3];
    if h.seg_enabled {
        h.seg_update_map = br.bit() == 1;
        if h.seg_update_map {
            for prob in &mut h.seg_tree_probs {
                *prob = read_prob(&mut br);
            }
            h.seg_temporal_update = br.bit() == 1;
            for prob in &mut h.seg_pred_probs {
                *prob = if h.seg_temporal_update { read_prob(&mut br) } else { 255 };
            }
        }
        if br.bit() == 1 {
            p.seg_abs_delta = br.bit() == 1;
            const BITS: [u32; 4] = [8, 6, 2, 0];
            const SIGNED: [bool; 4] = [true, true, false, false];
            for i in 0..8 {
                for j in 0..4 {
                    let enabled = br.bit() == 1;
                    p.feature_enabled[i][j] = enabled;
                    let mut v = 0;
                    if enabled {
                        v = br.f(BITS[j]) as i16;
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
    let sb64_cols = (h.width.div_ceil(8)).div_ceil(8);
    let mut min_log2 = 0u8;
    while (64u32 << min_log2) < sb64_cols {
        min_log2 += 1;
    }
    let mut max_log2 = 1u8;
    while (sb64_cols >> max_log2) >= 4 {
        max_log2 += 1;
    }
    max_log2 -= 1;
    h.tile_cols_log2 = min_log2;
    while h.tile_cols_log2 < max_log2 && br.bit() == 1 {
        h.tile_cols_log2 += 1;
    }
    h.tile_rows_log2 = br.bit() as u8;
    if h.tile_rows_log2 == 1 {
        h.tile_rows_log2 += br.bit() as u8;
    }
    h.compressed_size = br.f(16) as usize;
    if br.overrun() {
        return Err(HeaderError::Invalid("cabecera truncada"));
    }
    h.uncompressed_size = br.bytes();
    if h.compressed_size == 0 {
        return Err(HeaderError::Invalid("cabecera comprimida vacia"));
    }
    if h.uncompressed_size + h.compressed_size > data.len() {
        return Err(HeaderError::Invalid("cabecera comprimida truncada"));
    }
    Ok(h)
}

/// Si el decodificador ([`super::Decoder::feed`]) devolvera una imagen de este paquete.
/// `need_key` es el suyo: `true` al abrir y tras un salto, hasta el primer fotograma clave o solo
/// intra; mientras, no decodifica ni muestra nada. Solo mira los primeros bits de cada fotograma.
pub fn returns_picture(packet: &[u8], need_key: &mut bool) -> bool {
    let mut picture = false;
    for r in superframe(packet) {
        let mut br = BitReader::new(&packet[r]);
        if br.f(2) != 2 {
            continue;
        }
        let profile = br.bit() | (br.bit() << 1);
        if profile == 3 {
            br.bit();
        }
        if br.bit() == 1 {
            // show_existing_frame
            picture |= !*need_key;
            continue;
        }
        let key = br.bit() == u32::from(KEY_FRAME);
        let show = br.bit() == 1;
        br.bit(); // error_resilient_mode
        if key || (!show && br.bit() == 1) {
            // fotograma clave o intra_only
            *need_key = false;
        }
        picture |= show && !*need_key;
    }
    picture
}

/// Fotogramas de un paquete: los del indice de supertrama si lo hay y es coherente; si no, el
/// paquete entero (anexo B). Como mucho 8.
pub fn superframe(data: &[u8]) -> Vec<std::ops::Range<usize>> {
    #[allow(clippy::single_range_in_vec_init)] // un tramo, no sus indices
    let whole = vec![0..data.len()];
    let Some(&last) = data.last() else { return Vec::new() };
    if last & 0xE0 != 0xC0 {
        return whole;
    }
    let frames = usize::from(last & 7) + 1;
    let size_bytes = usize::from((last >> 3) & 3) + 1;
    let index_len = 2 + size_bytes * frames;
    if data.len() < index_len || data[data.len() - index_len] != last {
        return whole;
    }
    let mut out = Vec::with_capacity(frames);
    let mut pos = 0usize;
    let mut at = data.len() - index_len + 1;
    for _ in 0..frames {
        let size = (0..size_bytes).fold(0usize, |v, k| v | (usize::from(data[at + k]) << (8 * k)));
        at += size_bytes;
        let end = match pos.checked_add(size) {
            Some(e) if e <= data.len() - index_len => e,
            _ => return whole,
        };
        // Un tamano 0 no es un fotograma (libvpx lo salta).
        if size > 0 {
            out.push(pos..end);
        }
        pos = end;
    }
    out
}
