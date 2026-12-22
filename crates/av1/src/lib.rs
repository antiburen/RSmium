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
//! 8, 10 y 12 bits; 4:2:0, 4:2:2, 4:4:4 y monocromo; con matrices de cuantizacion y copia intra
//! de bloques (intrabc). Sin superresolucion ni capas espaciales (devuelven
//! [`Error::Unsupported`]); el grano de pelicula se lee y no se sintetiza. CDEF y la restauracion
//! filtran la trama en su sitio, por franjas, asi que la memoria de trabajo es la de los planos y
//! poco mas ([`work_bytes`]).
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]
#![allow(clippy::needless_range_loop, clippy::too_many_lines, clippy::collapsible_if, clippy::collapsible_else_if, clippy::manual_range_contains)]

mod bits;
mod cdf;
mod consts;
mod decode;
mod filter;
mod intrabc;
mod obu;
mod predict;
mod residual;
mod symbol;
mod tables;
mod tables_base;
mod tables_br;
mod tables_cdf;
mod tables_coef;
mod tables_inter;
mod tables_qm0;
mod tables_qm1;
mod tables_qm2;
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
    /// Hilos que puede usar la decodificacion, este incluido: las teselas (una por hilo, cada una
    /// con su propio decodificador del tamano de la tesela) y los filtros, por franjas (unas 76
    /// filas de trabajo por hilo de mas). Esa memoria cuenta en `max_bytes`: si no cabe, se usan
    /// menos.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_pixels: 50_000_000, max_dimension: 32768, max_bytes: 1 << 30, exact_size: None, threads: 1 }
    }
}

/// Memoria de trabajo de una trama de `width` x `height` en el formato dado (monocromo o
/// submuestreo de croma): ver [`work`]. La salida cabe en ella (reutiliza los planos).
pub fn work_bytes(width: u32, height: u32, mono: bool, sub_x: bool, sub_y: bool) -> u64 {
    work(width, height, quarters(mono, sub_x, sub_y))
}

/// Muestras por pixel de luma, en cuartos.
fn quarters(mono: bool, sub_x: bool, sub_y: bool) -> u64 {
    match (mono, sub_x, sub_y) {
        (true, ..) => 4,
        (_, true, true) => 6,
        (_, true, false) => 8,
        _ => 12,
    }
}

/// Memoria de trabajo con `quarters` muestras por pixel de luma, en cuartos (12 en 4:4:4, 8 en
/// 4:2:2, 6 en 4:2:0 y 4 en monocromo): los planos `u16` alineados a 128, un 1/16 mas de filas
/// guardadas para la restauracion, 1 byte por pixel de datos por bloque de 4x4, unas 200 filas
/// de copias para CDEF y la restauracion, y 1 MiB fijo (CDF, tablas por bloque).
fn work(width: u32, height: u32, quarters: u64) -> u64 {
    let align = |v: u32| u64::from(v).div_ceil(128) * 128;
    let (aw, ah) = (align(width), align(height));
    let planes = aw * ah * quarters / 2;
    planes + planes / 16 + aw * ah + 200 * aw * quarters / 2 + (1 << 20)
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
    decode_with(config, data, limits, None)
}

/// [`decode_still`]; con `forced`, ese numero de hilos aunque la trama sea pequena (para probar el
/// reparto con flujos pequenos).
pub(crate) fn decode_with(config: &[u8], data: &[u8], limits: &Limits, forced: Option<usize>) -> Result<Frame, Error> {
    let (seq, h, tiles) = parse(config, data, Some(limits))?;
    let mut d = decode::Decoder::new(&seq, &h);
    let threads = forced.unwrap_or_else(|| threads(&seq, &h, limits));
    let tile_threads = if h.allow_intrabc { 1 } else { forced.unwrap_or_else(|| tile_threads(&seq, &h, limits)).min(tiles.len()) };
    if tile_threads > 1 {
        decode_tiles(&mut d, &seq, &h, &tiles, tile_threads)?;
    } else {
        for (i, t) in tiles.iter().enumerate() {
            d.decode_tile(t, i / h.tile_cols, i % h.tile_cols)?;
        }
    }
    d.loop_filter(threads);
    // Todo sobre la misma trama: CDEF y la restauracion trabajan por franjas con copias pequenas.
    let saved = d.lr_saved_rows();
    d.cdef(threads);
    if let Some(saved) = &saved {
        d.loop_restoration(saved);
    }
    let planes = std::mem::take(&mut d.cur);
    drop(d);
    drop(saved);
    Ok(output(&seq, &h, planes))
}

/// Lee las cabeceras y localiza las teselas sin decodificarlas: `Ok` si [`decode_still`] sabria
/// decodificarlo (sin mirar tamanos ni topes). Es barato: para decidir antes de reservar.
pub fn probe(config: &[u8], data: &[u8]) -> Result<(), Error> {
    parse(config, data, None).map(|_| ())
}

/// Cabeceras y datos de cada tesela.
type Parsed<'d> = (obu::SequenceHeader, obu::FrameHeader, Vec<&'d [u8]>);

fn parse<'d>(config: &[u8], data: &'d [u8], limits: Option<&Limits>) -> Result<Parsed<'d>, Error> {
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
                if h.frame_width > seq.max_frame_width || h.frame_height > seq.max_frame_height {
                    return Err(Error::Corrupt("trama mayor que la secuencia"));
                }
                if let Some(limits) = limits {
                    check_size(&seq, &h, limits)?;
                }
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
    Ok((seq, h, tiles))
}

/// Por debajo de esto no compensa crear hilos.
const MIN_PIXELS_PER_THREAD: u64 = 1 << 17;

/// Hilos para los filtros de una trama: los de `limits`, sin pasar de uno por cada
/// [`MIN_PIXELS_PER_THREAD`] ni de lo que cabe en `max_bytes` (cada uno copia unas 76 filas).
fn threads(seq: &obu::SequenceHeader, h: &obu::FrameHeader, limits: &Limits) -> usize {
    let px = u64::from(h.frame_width) * u64::from(h.frame_height);
    let quarters = quarters(seq.mono_chrome, seq.subsampling_x, seq.subsampling_y);
    let base = work(h.frame_width, h.frame_height, quarters);
    let each = thread_bytes(h.frame_width, quarters);
    let fit = limits.max_bytes.saturating_sub(base) / each + 1;
    (limits.threads.max(1) as u64).min(px / MIN_PIXELS_PER_THREAD + 1).min(fit) as usize
}

/// Las teselas en `threads` hilos: cada una con su decodificador (solo su rectangulo), que al
/// acabar se copia a `d`. Las teselas se reparten en orden; si una falla, no se empiezan mas, y
/// sale el error de la primera que fallo, como decodificandolas una tras otra.
fn decode_tiles<'a>(
    d: &mut decode::Decoder<'a>,
    seq: &'a obu::SequenceHeader,
    h: &'a obu::FrameHeader,
    tiles: &[&'a [u8]],
    threads: usize,
) -> Result<(), Error> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let errors: Mutex<Vec<(usize, Error)>> = Mutex::new(Vec::new());
    let frame = Mutex::new(d);
    let work = || {
        while !failed.load(Ordering::Relaxed) {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(&data) = tiles.get(i) else { break };
            let (tr, tc) = (i / h.tile_cols, i % h.tile_cols);
            let mut t = decode::Decoder::for_tile(seq, h, tr, tc);
            let r = t.decode_tile(data, tr, tc);
            match (r, frame.lock()) {
                (Ok(()), Ok(mut f)) => f.merge_tile(&t),
                (Err(e), _) => {
                    failed.store(true, Ordering::Relaxed);
                    if let Ok(mut v) = errors.lock() {
                        v.push((i, e));
                    }
                }
                (Ok(()), Err(_)) => failed.store(true, Ordering::Relaxed),
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            let _ = std::thread::Builder::new().spawn_scoped(s, work);
        }
        work();
    });
    let errors = errors.into_inner().unwrap_or_default();
    match errors.into_iter().min_by_key(|e| e.0) {
        Some((_, e)) => Err(e),
        // Un candado envenenado (un hilo que se paro a medias) sin error de decodificacion.
        None if failed.load(Ordering::Relaxed) => Err(Error::Corrupt("tesela sin terminar")),
        None => Ok(()),
    }
}

/// Hilos para decodificar las teselas: uno por tesela como mucho, sin pasar de `limits.threads`
/// ni de lo que cabe en `max_bytes` (cada hilo tiene el decodificador de la tesela mas grande).
fn tile_threads(seq: &obu::SequenceHeader, h: &obu::FrameHeader, limits: &Limits) -> usize {
    let px = u64::from(h.frame_width) * u64::from(h.frame_height);
    let quarters = quarters(seq.mono_chrome, seq.subsampling_x, seq.subsampling_y);
    let base = work(h.frame_width, h.frame_height, quarters);
    let fit = limits.max_bytes.saturating_sub(base) / tile_bytes(seq, h);
    (limits.threads.max(1) as u64).min(px / MIN_PIXELS_PER_THREAD + 1).min(fit).min((h.tile_cols * h.tile_rows) as u64).max(1) as usize
}

/// Memoria del decodificador de una tesela, la mayor de todas: sus muestras (la ultima de cada
/// fila o columna llega al margen de 128), sus datos por bloque (de 12 a 20 bytes por bloque de
/// 4x4) y lo que va por toda la trama: contextos de arriba e izquierda (unos 38 bytes por bloque de
/// lado), CDEF y unidades de restauracion; y 256 KB de buferes y probabilidades.
fn tile_bytes(seq: &obu::SequenceHeader, h: &obu::FrameHeader) -> u64 {
    let (ssx, ssy) = (usize::from(seq.subsampling_x), usize::from(seq.subsampling_y));
    let align = |v: usize| v.div_ceil(128) * 128;
    let (lw, lh) = (align(h.mi_cols * 4), align(h.mi_rows * 4));
    // Modos, salto, tamanos, segmento, paletas, transformadas y tamanos para el desbloqueo: 12
    // bytes; y los deltas del filtro y los vectores de intrabc si los hay.
    let per_block = 12 + if h.delta_lf_present { 4 } else { 0 } + if h.allow_intrabc { 4 } else { 0 };
    let mut most = 0u64;
    for tr in 0..h.tile_rows {
        for tc in 0..h.tile_cols {
            let (r0, r1) = (h.mi_row_starts[tr], h.mi_row_starts[tr + 1]);
            let (c0, c1) = (h.mi_col_starts[tc], h.mi_col_starts[tc + 1]);
            let w = if tc + 1 == h.tile_cols { lw - c0 * 4 } else { (c1 - c0) * 4 };
            let ht = if tr + 1 == h.tile_rows { lh - r0 * 4 } else { (r1 - r0) * 4 };
            let chroma = if seq.mono_chrome { 0 } else { 2 * (w >> ssx) * (ht >> ssy) };
            most = most.max((2 * (w * ht + chroma) + per_block * (r1 - r0) * (c1 - c0)) as u64);
        }
    }
    let (mr, mc) = (h.mi_rows as u64, h.mi_cols as u64);
    let mut units = 0;
    for plane in 0..seq.num_planes() {
        if h.frame_restoration_type[plane] != consts::RESTORE_NONE {
            let (sx, sy) = if plane == 0 { (0, 0) } else { (ssx, ssy) };
            let size = h.loop_restoration_size[plane];
            let rows = decode::count_units(size, (h.frame_height as usize + sy) >> sy);
            let cols = decode::count_units(size, (h.frame_width as usize + sx) >> sx);
            units += (rows * cols) as u64;
        }
    }
    let unit = (size_of::<decode::LrUnit>() + 8) as u64;
    most + 64 * (mr + mc) + unit * units + mr.div_ceil(16) * mc.div_ceil(16) + (256 << 10)
}

/// Memoria de cada hilo de mas, en todos los planos: su franja de CDEF (64 filas y 2 de margen
/// arriba y abajo), las 2 de la anterior que lee la siguiente y las 4 sin filtrar de encima y de
/// debajo de su grupo; 76 filas, y 64 KB de lo demas.
fn thread_bytes(width: u32, quarters: u64) -> u64 {
    let aw = u64::from(width).div_ceil(128) * 128;
    76 * aw * quarters / 2 + (64 << 10)
}

fn check_size(seq: &obu::SequenceHeader, h: &obu::FrameHeader, limits: &Limits) -> Result<(), Error> {
    let quarters = quarters(seq.mono_chrome, seq.subsampling_x, seq.subsampling_y);
    if limits.exact_size.is_some_and(|s| s != (h.frame_width, h.frame_height)) {
        return Err(Error::Corrupt("trama de otro tamano que el declarado"));
    }
    if h.frame_width > limits.max_dimension
        || h.frame_height > limits.max_dimension
        || u64::from(h.frame_width) * u64::from(h.frame_height) > limits.max_pixels
        || work(h.frame_width, h.frame_height, quarters) > limits.max_bytes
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

/// La salida reutiliza la memoria de los planos: cada fila se mueve a su sitio sin margen.
fn output(seq: &obu::SequenceHeader, h: &obu::FrameHeader, planes: Vec<decode::Plane>) -> Frame {
    let crop = |p: decode::Plane, w: usize, h: usize| {
        let mut data = p.data;
        for y in 1..h {
            data.copy_within(y * p.stride..y * p.stride + w, y * w);
        }
        data.truncate(w * h);
        data
    };
    let mut planes = planes.into_iter();
    let mut f = Frame {
        width: h.frame_width,
        height: h.frame_height,
        bit_depth: seq.bit_depth as u8,
        mono: seq.mono_chrome,
        sub_x: seq.subsampling_x,
        sub_y: seq.subsampling_y,
        full_range: seq.color_range,
        color: None,
        y: Vec::new(),
        u: Vec::new(),
        v: Vec::new(),
    };
    if let Some(p) = planes.next() {
        f.y = crop(p, h.frame_width as usize, h.frame_height as usize);
    }
    if seq.color_primaries != 2 || seq.transfer_characteristics != 2 || seq.matrix_coefficients != 2 {
        f.color = Some(Color { primaries: seq.color_primaries as u8, transfer: seq.transfer_characteristics as u8, matrix: seq.matrix_coefficients as u8 });
    }
    if !seq.mono_chrome {
        let (cw, ch) = f.chroma_size();
        if let (Some(u), Some(v)) = (planes.next(), planes.next()) {
            f.u = crop(u, cw as usize, ch as usize);
            f.v = crop(v, cw as usize, ch as usize);
        }
    }
    f
}
