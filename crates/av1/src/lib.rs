//! Decodificador de AV1 para imagenes fijas (AVIF), escrito desde la especificacion de AOMedia
//! (AV1 Bitstream & Decoding Process Specification).
//!
//! Decodifica la primera trama intra que se muestra: cabecera de secuencia y de trama, teselas,
//! prediccion intra (direccional, suave, Paeth, filtro recursivo, paleta y croma desde luma),
//! coeficientes, transformadas inversas, desbloqueo, CDEF y restauracion. No hay prediccion
//! inter: AVIF no la usa en imagenes fijas.
//!
//! Toda entrada se trata como hostil: los tamanos se comprueban contra [`Limits`] antes de
//! reservar memoria y ningun dato del flujo hace leer fuera de los buffers.
//!
//! Por ahora (fase 2): solo 8 bits, 4:2:0 o monocromo; sin superresolucion, matrices de
//! cuantizacion, intrabc ni capas espaciales (devuelven [`Error::Unsupported`]); el grano de
//! pelicula se lee y no se sintetiza.

#![forbid(unsafe_code)]
#![allow(clippy::needless_range_loop, clippy::too_many_lines, clippy::collapsible_if, clippy::collapsible_else_if, clippy::manual_range_contains)]

mod bits;
mod cdf;
mod consts;
mod decode;
mod filter;
mod obu;
mod predict;
mod residual;
mod symbol;
mod tables;
mod tables_base;
mod tables_br;
mod tables_cdf;
mod tables_coef;
mod tables_scan;
mod transform;

#[cfg(test)]
mod tests;

use obu::{OBU_FRAME, OBU_FRAME_HEADER, OBU_SEQUENCE_HEADER, OBU_TILE_GROUP};

/// Error de decodificacion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Faltan datos.
    Truncated,
    /// Datos que la especificacion no permite.
    Corrupt(&'static str),
    /// Valido, pero esta version no lo decodifica.
    Unsupported(&'static str),
    /// Mas grande que los [`Limits`].
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated => write!(f, "AV1 truncado"),
            Error::Corrupt(m) => write!(f, "AV1 corrupto: {m}"),
            Error::Unsupported(m) => write!(f, "AV1 no soportado: {m}"),
            Error::TooLarge => write!(f, "AV1 demasiado grande"),
        }
    }
}

impl std::error::Error for Error {}

/// Topes de la trama. Se comprueban con la cabecera de trama, antes de reservar nada.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_pixels: u64,
    pub max_dimension: u32,
    /// Memoria de trabajo maxima, segun [`work_bytes`].
    pub max_bytes: u64,
    /// Tamano exacto que tiene que tener la trama (el que declara el contenedor), si se sabe.
    pub exact_size: Option<(u32, u32)>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_pixels: 50_000_000, max_dimension: 32768, max_bytes: 1 << 30, exact_size: None }
    }
}

/// Bytes por pixel de luma, con los planos alineados a 128: la trama, la copia de CDEF y la de
/// restauracion (tres planos `u16` de 4:2:0, 3 bytes cada uno) y los datos por bloque de 4x4
/// (1 byte), con margen.
const WORK_BYTES_PER_PIXEL: u64 = 12;

/// Memoria de trabajo de una trama de `width` x `height` en el peor caso (la salida cabe en ella:
/// se crea cuando ya se han soltado la trama y la copia de CDEF).
pub fn work_bytes(width: u32, height: u32) -> u64 {
    let align = |v: u32| u64::from(v).div_ceil(128) * 128;
    align(width) * align(height) * WORK_BYTES_PER_PIXEL
}

/// Color que declara la cabecera de secuencia (H.273).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
}

/// Trama decodificada: planos sin margen, una muestra `u16` por valor.
#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub mono: bool,
    pub sub_x: bool,
    pub sub_y: bool,
    pub full_range: bool,
    /// `None` si la cabecera no describe el color.
    pub color: Option<Color>,
    pub y: Vec<u16>,
    /// Vacios si `mono`.
    pub u: Vec<u16>,
    pub v: Vec<u16>,
}

impl Frame {
    /// Tamano de los planos de croma.
    pub fn chroma_size(&self) -> (u32, u32) {
        ((self.width + u32::from(self.sub_x)) >> u32::from(self.sub_x), (self.height + u32::from(self.sub_y)) >> u32::from(self.sub_y))
    }
}

/// Decodifica la imagen fija de `data` (OBU en formato de bajo coste, como en AVIF). La
/// cabecera de secuencia puede ir en `data` o en `config` (las OBU de `av1C`).
pub fn decode_still(config: &[u8], data: &[u8], limits: &Limits) -> Result<Frame, Error> {
    let config_obus = obu::split(config)?;
    let obus = obu::split(data)?;
    let mut seq_data = None;
    for o in config_obus.iter().chain(obus.iter()) {
        if o.kind == OBU_SEQUENCE_HEADER {
            seq_data = Some(o.payload);
        }
    }
    let seq = obu::sequence_header(seq_data.ok_or(Error::Corrupt("sin cabecera de secuencia"))?)?;
    // Varias capas espaciales: la que se muestra es la ultima y se predice de las otras.
    if ((seq.operating_point_idc >> 8) & 0xf).count_ones() > 1 {
        return Err(Error::Unsupported("capas espaciales"));
    }
    if seq.bit_depth != 8 {
        return Err(Error::Unsupported("profundidad distinta de 8 bits"));
    }
    if !seq.subsampling_x || !seq.subsampling_y {
        return Err(Error::Unsupported("submuestreo distinto de 4:2:0"));
    }
    let mut header: Option<obu::FrameHeader> = None;
    let mut tiles: Vec<&[u8]> = Vec::new();
    let mut done = false;
    for o in &obus {
        match o.kind {
            OBU_FRAME | OBU_FRAME_HEADER => {
                if header.is_some() {
                    if o.kind == OBU_FRAME_HEADER {
                        continue; // copia redundante
                    }
                    return Err(Error::Corrupt("trama sin teselas"));
                }
                let (h, size) = obu::frame_header(o.payload, &seq, o.temporal_id, o.spatial_id)?;
                check_size(&h, &seq, limits)?;
                let n = h.tile_cols * h.tile_rows;
                tiles = vec![&[][..]; n];
                header = Some(h);
                if o.kind == OBU_FRAME {
                    done = tile_group(header.as_ref().unwrap(), &o.payload[size..], &mut tiles)?;
                }
            }
            OBU_TILE_GROUP => {
                let h = header.as_ref().ok_or(Error::Corrupt("teselas sin cabecera"))?;
                done = tile_group(h, o.payload, &mut tiles)?;
            }
            _ => {}
        }
        if done {
            break;
        }
    }
    let h = header.ok_or(Error::Corrupt("sin trama"))?;
    if !done {
        return Err(Error::Truncated);
    }
    let mut d = decode::Decoder::new(&seq, &h);
    for (i, t) in tiles.iter().enumerate() {
        d.decode_tile(t, i / h.tile_cols, i % h.tile_cols)?;
    }
    d.loop_filter();
    let cdef = d.cdef();
    let restored = d.loop_restoration(cdef.as_deref().unwrap_or(&d.cur));
    // Lo que no se va a leer se suelta antes de crear la salida.
    let planes = restored.or(cdef).unwrap_or_else(|| std::mem::take(&mut d.cur));
    drop(d);
    Ok(output(&seq, &h, &planes))
}

fn check_size(h: &obu::FrameHeader, seq: &obu::SequenceHeader, limits: &Limits) -> Result<(), Error> {
    if h.frame_width > seq.max_frame_width || h.frame_height > seq.max_frame_height {
        return Err(Error::Corrupt("trama mayor que la secuencia"));
    }
    if limits.exact_size.is_some_and(|s| s != (h.frame_width, h.frame_height)) {
        return Err(Error::Corrupt("trama de otro tamano que el declarado"));
    }
    if h.frame_width > limits.max_dimension
        || h.frame_height > limits.max_dimension
        || u64::from(h.frame_width) * u64::from(h.frame_height) > limits.max_pixels
        || work_bytes(h.frame_width, h.frame_height) > limits.max_bytes
    {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// Lee un `tile_group_obu()` y guarda los datos de cada tesela; devuelve si era el ultimo.
fn tile_group<'d>(h: &obu::FrameHeader, data: &'d [u8], tiles: &mut [&'d [u8]]) -> Result<bool, Error> {
    let num_tiles = h.tile_cols * h.tile_rows;
    let mut r = bits::BitReader::new(data);
    let (mut start, mut end) = (0, num_tiles - 1);
    if num_tiles > 1 && r.flag()? {
        let bits = h.tile_cols_log2 + h.tile_rows_log2;
        start = r.f(bits)? as usize;
        end = r.f(bits)? as usize;
    }
    if start > end || end >= num_tiles {
        return Err(Error::Corrupt("grupo de teselas"));
    }
    r.byte_align();
    let mut pos = r.byte_position();
    for (n, tile) in tiles.iter_mut().enumerate().take(end + 1).skip(start) {
        let size = if n == end {
            data.len().checked_sub(pos).ok_or(Error::Truncated)?
        } else {
            let mut r = bits::BitReader::new(data.get(pos..).ok_or(Error::Truncated)?);
            let s = r.le(h.tile_size_bytes)? as usize + 1;
            pos += h.tile_size_bytes as usize;
            s
        };
        let t = data.get(pos..pos.checked_add(size).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
        if t.is_empty() {
            return Err(Error::Truncated);
        }
        *tile = t;
        pos += size;
    }
    Ok(end == num_tiles - 1)
}

fn output(seq: &obu::SequenceHeader, h: &obu::FrameHeader, planes: &[decode::Plane]) -> Frame {
    let w = h.frame_width as usize;
    let hh = h.frame_height as usize;
    let crop = |p: &decode::Plane, w: usize, h: usize| {
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            out.extend_from_slice(&p.data[y * p.stride..y * p.stride + w]);
        }
        out
    };
    let mut f = Frame {
        width: h.frame_width,
        height: h.frame_height,
        bit_depth: seq.bit_depth as u8,
        mono: seq.mono_chrome,
        sub_x: seq.subsampling_x,
        sub_y: seq.subsampling_y,
        full_range: seq.color_range,
        color: None,
        y: crop(&planes[0], w, hh),
        u: Vec::new(),
        v: Vec::new(),
    };
    if seq.color_primaries != 2 || seq.transfer_characteristics != 2 || seq.matrix_coefficients != 2 {
        f.color = Some(Color { primaries: seq.color_primaries as u8, transfer: seq.transfer_characteristics as u8, matrix: seq.matrix_coefficients as u8 });
    }
    if !seq.mono_chrome {
        let (cw, ch) = f.chroma_size();
        f.u = crop(&planes[1], cw as usize, ch as usize);
        f.v = crop(&planes[2], cw as usize, ch as usize);
    }
    f
}
