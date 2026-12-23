//! Demultiplexor WebM (subconjunto de Matroska) propio, para los decodificadores propios.
//!
//! Lee de una [`Source`] con acceso aleatorio (la cache del proceso de medios, o memoria): las
//! cabeceras al abrir y luego los bloques de cada `Cluster` en orden, con lacing Xiph, fijo y EBML,
//! segmentos y clusteres de tamano desconocido (directos y MSE) y saltos por `Cues` o, si no hay,
//! recorriendo las cabeceras de los clusteres. Toda entrada es hostil: nada de recursion, cada
//! tamano se acota con una constante antes de reservar y cada vuelta del bucle avanza.

use std::collections::VecDeque;
use std::io;

pub mod stream;

/// Pistas por archivo.
pub const MAX_TRACKS: usize = 16;
/// Bloque mas grande (un fotograma, o todos los de un bloque con lacing).
pub const MAX_BLOCK: u64 = 16 << 20;
/// Elemento de cabecera que se lee entero (`Info`, `Tracks`, `SeekHead`).
pub const MAX_HEADER_ELEMENT: u64 = 4 << 20;
/// `Cues` que se lee entero.
pub const MAX_CUES_ELEMENT: u64 = 16 << 20;
/// Puntos de `Cues` que se guardan.
pub const MAX_CUES: usize = 1 << 18;
/// `CodecPrivate` mas grande (cabeceras de Vorbis incluidas).
pub const MAX_CODEC_PRIVATE: usize = 1 << 20;
/// Cabecera EBML que se lee entera.
const MAX_EBML_HEADER: u64 = 4096;
/// Elementos de nivel de segmento que se recorren antes del primer cluster.
const MAX_TOP_ELEMENTS: usize = 4096;
/// Clusteres que se recorren buscando un instante sin `Cues`.
const MAX_SCAN_CLUSTERS: usize = 1 << 16;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_DOCTYPE: u32 = 0x4282;
const ID_DOCTYPE_READ_VERSION: u32 = 0x4285;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEKHEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POSITION: u32 = 0x53AC;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_FLAG_ENABLED: u32 = 0xB9;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_DEFAULT_DURATION: u32 = 0x23_E383;
const ID_CODEC_DELAY: u32 = 0x56AA;
const ID_SEEK_PREROLL: u32 = 0x56BB;
const ID_CONTENT_ENCODINGS: u32 = 0x6D80;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_DISPLAY_WIDTH: u32 = 0x54B0;
const ID_DISPLAY_HEIGHT: u32 = 0x54BA;
const ID_COLOUR: u32 = 0x55B0;
const ID_MATRIX: u32 = 0x55B1;
const ID_RANGE: u32 = 0x55B9;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;
const ID_BIT_DEPTH: u32 = 0x6264;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TIMESTAMP: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_BLOCK_DURATION: u32 = 0x9B;
const ID_REFERENCE_BLOCK: u32 = 0xFB;
const ID_DISCARD_PADDING: u32 = 0x75A2;

/// Elementos de nivel de segmento: cierran un cluster de tamano desconocido.
const TOP_LEVEL: [u32; 9] = [ID_SEEKHEAD, ID_INFO, ID_TRACKS, ID_CUES, ID_CLUSTER, 0x1941_A469, 0x1043_A770, 0x1254_C367, ID_SEGMENT];

/// Bytes con acceso aleatorio. `read_at` puede devolver menos de lo pedido; 0 es el final.
#[allow(clippy::len_without_is_empty)] // `None` es longitud desconocida, no vacio
pub trait Source {
    fn len(&self) -> Option<u64>;
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize>;
}

impl Source for [u8] {
    fn len(&self) -> Option<u64> {
        Some(<[u8]>::len(self) as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let at = usize::try_from(pos).unwrap_or(usize::MAX).min(<[u8]>::len(self));
        let n = buf.len().min(<[u8]>::len(self) - at);
        buf[..n].copy_from_slice(&self[at..at + n]);
        Ok(n)
    }
}

impl Source for Vec<u8> {
    fn len(&self) -> Option<u64> {
        Source::len(self.as_slice())
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.as_slice().read_at(pos, buf)
    }
}

#[derive(Debug)]
pub enum Error {
    /// Los datos se acaban antes de lo que declaran.
    Truncated,
    Invalid(&'static str),
    Unsupported(&'static str),
    Io(io::Error),
}

impl Error {
    pub fn message(&self) -> String {
        match self {
            Error::Truncated => "WebM truncado".into(),
            Error::Invalid(m) => format!("WebM no valido: {m}"),
            Error::Unsupported(m) => format!("WebM no admitido: {m}"),
            Error::Io(e) => format!("lectura: {e}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

type Res<T> = Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Vp8,
    Vp9,
    Av1,
    Opus,
    Vorbis,
    Other,
}

impl Codec {
    fn from_id(id: &str) -> Codec {
        match id {
            "V_VP8" => Codec::Vp8,
            "V_VP9" => Codec::Vp9,
            "V_AV1" => Codec::Av1,
            "A_OPUS" => Codec::Opus,
            "A_VORBIS" => Codec::Vorbis,
            _ => Codec::Other,
        }
    }
}

/// Las tres cabeceras de Vorbis de un `CodecPrivate` de Matroska (encaje de Xiph).
pub fn xiph_headers(b: &[u8]) -> Option<[Vec<u8>; 3]> {
    if b.first() != Some(&2) {
        return None;
    }
    let mut at = 1;
    let mut lens = [0usize; 2];
    for l in &mut lens {
        loop {
            let v = *b.get(at)?;
            at += 1;
            *l += usize::from(v);
            if v < 255 {
                break;
            }
        }
    }
    let first = b.get(at..at.checked_add(lens[0])?)?.to_vec();
    at += lens[0];
    let second = b.get(at..at.checked_add(lens[1])?)?.to_vec();
    at += lens[1];
    Some([first, second, b[at..].to_vec()])
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub number: u64,
    pub kind: TrackKind,
    pub codec: Codec,
    /// `CodecID` tal cual (acotado).
    pub codec_id: String,
    pub codec_private: Vec<u8>,
    /// Lleva cifrado o compresion de contenido: no se puede decodificar.
    pub encoded: bool,
    pub enabled: bool,
    pub default_duration_ns: u64,
    pub codec_delay_ns: u64,
    pub seek_preroll_ns: u64,
    pub width: u32,
    pub height: u32,
    pub display_width: u32,
    pub display_height: u32,
    /// `MatrixCoefficients` (ISO/IEC 23091-4) y rango (1 limitado, 2 completo), 0 si no constan.
    pub matrix: u32,
    pub range: u32,
    pub sample_rate: f64,
    pub channels: u32,
    pub bit_depth: u32,
}

impl Track {
    fn new() -> Track {
        Track {
            number: 0,
            kind: TrackKind::Other,
            codec: Codec::Other,
            codec_id: String::new(),
            codec_private: Vec::new(),
            encoded: false,
            enabled: true,
            default_duration_ns: 0,
            codec_delay_ns: 0,
            seek_preroll_ns: 0,
            width: 0,
            height: 0,
            display_width: 0,
            display_height: 0,
            matrix: 0,
            range: 0,
            sample_rate: 8000.0,
            channels: 1,
            bit_depth: 0,
        }
    }
}

/// Un fotograma (o paquete de audio) comprimido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub track: u64,
    /// Tiempo de presentacion en nanosegundos (puede ser negativo).
    pub time_ns: i64,
    pub duration_ns: Option<u64>,
    pub keyframe: bool,
    /// Nanosegundos de relleno que descartar al final (Opus), 0 si no hay.
    pub discard_padding_ns: i64,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
struct Cue {
    time: u64,
    track: u64,
    cluster: u64,
}

#[derive(Clone, Copy, Debug)]
struct Header {
    id: u32,
    /// `None`: tamano desconocido.
    size: Option<u64>,
    len: u64,
}

impl Header {
    fn end(&self, pos: u64) -> Option<u64> {
        self.size.and_then(|s| (pos + self.len).checked_add(s))
    }
}

#[derive(Clone, Copy, Debug)]
struct ClusterState {
    timestamp: u64,
    end: Option<u64>,
}

/// Lo que da [`Demuxer::next_within`].
#[derive(Debug)]
pub enum Next {
    Frame(Frame),
    /// Se acabo el trabajo del paso sin llegar a un fotograma.
    Pending,
    End,
}

/// Trabajo que cuenta [`Demuxer::next_within`] por cada elemento recorrido.
const ELEMENT_WORK: usize = 16;

/// Una fuente que cuenta los bytes leidos.
struct Counted<'a> {
    inner: &'a dyn Source,
    read: std::cell::Cell<usize>,
}

impl Source for Counted<'_> {
    fn len(&self) -> Option<u64> {
        self.inner.len()
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read_at(pos, buf)?;
        self.read.set(self.read.get().saturating_add(n));
        Ok(n)
    }
}

pub struct Demuxer {
    pub tracks: Vec<Track>,
    /// Nanosegundos por unidad de tiempo de los bloques.
    pub timestamp_scale: u64,
    pub duration_ns: Option<u64>,
    segment_start: u64,
    segment_end: Option<u64>,
    first_cluster: u64,
    cues_pos: Option<u64>,
    cues: Option<Vec<Cue>>,
    pos: u64,
    cluster: Option<ClusterState>,
    queue: VecDeque<Frame>,
    ended: bool,
}

// ---------------------------------------------------------------------------------------
// Lectura de enteros variables y elementos

fn read_exact(src: &dyn Source, mut pos: u64, buf: &mut [u8]) -> Res<()> {
    let mut done = 0;
    while done < buf.len() {
        let n = src.read_at(pos, &mut buf[done..])?;
        if n == 0 {
            return Err(Error::Truncated);
        }
        done += n;
        pos += n as u64;
    }
    Ok(())
}

/// Lee hasta `buf.len()` bytes; devuelve cuantos hay.
fn read_some(src: &dyn Source, pos: u64, buf: &mut [u8]) -> Res<usize> {
    let mut done = 0;
    while done < buf.len() {
        let n = src.read_at(pos + done as u64, &mut buf[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(done)
}

/// Longitud de un entero variable por su primer byte (1..=8), o `None` si es 0.
fn vint_len(b: u8) -> Option<usize> {
    if b == 0 { None } else { Some(b.leading_zeros() as usize + 1) }
}

/// ID de elemento (con su marca), de 1 a 4 bytes.
fn read_id(d: &[u8]) -> Option<(u32, usize)> {
    let n = vint_len(*d.first()?)?;
    if n > 4 || d.len() < n {
        return None;
    }
    Some((d[..n].iter().fold(0u32, |a, &b| (a << 8) | u32::from(b)), n))
}

/// Tamano (sin marca), con `None` en el valor si son todo unos (desconocido).
fn read_size(d: &[u8]) -> Option<(Option<u64>, usize)> {
    let n = vint_len(*d.first()?)?;
    if d.len() < n {
        return None;
    }
    let mask = if n == 8 { 0 } else { 0xFFu8 >> n };
    let mut v = u64::from(d[0] & mask);
    let mut ones = d[0] & mask == mask;
    for &b in &d[1..n] {
        v = (v << 8) | u64::from(b);
        ones &= b == 0xFF;
    }
    Some((if ones { None } else { Some(v) }, n))
}

fn parse_header(d: &[u8]) -> Option<Header> {
    let (id, a) = read_id(d)?;
    let (size, b) = read_size(&d[a..])?;
    Some(Header { id, size, len: (a + b) as u64 })
}

/// Cabecera de elemento en `pos`, o `None` si los datos acaban justo ahi.
fn header_at(src: &dyn Source, pos: u64, end: Option<u64>) -> Res<Option<Header>> {
    if end.is_some_and(|e| pos >= e) || src.len().is_some_and(|l| pos >= l) {
        return Ok(None);
    }
    let mut b = [0u8; 12];
    let n = read_some(src, pos, &mut b)?;
    if n == 0 {
        return Ok(None);
    }
    let h = parse_header(&b[..n]).ok_or(Error::Invalid("cabecera de elemento"))?;
    if let (Some(e), Some(he)) = (end, h.end(pos))
        && he > e
    {
        return Err(Error::Invalid("elemento que sale de su contenedor"));
    }
    Ok(Some(h))
}

/// Lee entero el cuerpo de un elemento de tamano conocido y no mayor que `max`.
fn read_body(src: &dyn Source, pos: u64, h: &Header, max: u64) -> Res<Vec<u8>> {
    let size = h.size.ok_or(Error::Unsupported("elemento de tamano desconocido"))?;
    if size > max {
        return Err(Error::Unsupported("elemento demasiado grande"));
    }
    let start = pos + h.len;
    if src.len().is_some_and(|l| start + size > l) {
        return Err(Error::Truncated);
    }
    let mut v = vec![0u8; size as usize];
    read_exact(src, start, &mut v)?;
    Ok(v)
}

/// Hijos de un elemento ya en memoria: (id, cuerpo). Un hijo de tamano desconocido es un error.
struct Children<'a> {
    d: &'a [u8],
}

impl<'a> Iterator for Children<'a> {
    type Item = Res<(u32, &'a [u8])>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.d.is_empty() {
            return None;
        }
        let r = (|| {
            let h = parse_header(self.d).ok_or(Error::Invalid("cabecera de elemento"))?;
            let size = h.size.ok_or(Error::Invalid("tamano desconocido dentro de una cabecera"))?;
            let start = h.len as usize;
            let end = usize::try_from(size).ok().and_then(|s| start.checked_add(s)).filter(|&e| e <= self.d.len()).ok_or(Error::Truncated)?;
            let body = &self.d[start..end];
            self.d = &self.d[end..];
            Ok((h.id, body))
        })();
        if r.is_err() {
            self.d = &[];
        }
        Some(r)
    }
}

fn children(d: &[u8]) -> Children<'_> {
    Children { d }
}

fn uint(d: &[u8]) -> Res<u64> {
    if d.len() > 8 {
        return Err(Error::Invalid("entero de mas de 8 bytes"));
    }
    Ok(d.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b)))
}

fn sint(d: &[u8]) -> Res<i64> {
    if d.is_empty() {
        return Ok(0);
    }
    let u = uint(d)?;
    let shift = 64 - 8 * d.len() as u32;
    Ok(((u << shift) as i64) >> shift)
}

fn float(d: &[u8]) -> Res<f64> {
    match d.len() {
        0 => Ok(0.0),
        4 => Ok(f64::from(f32::from_be_bytes([d[0], d[1], d[2], d[3]]))),
        8 => Ok(f64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])),
        _ => Err(Error::Invalid("flotante de tamano raro")),
    }
}

fn u32_sat(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

// ---------------------------------------------------------------------------------------
// Cabeceras

/// Cuerpo de la cabecera EBML: tipo de documento y version que hace falta para leerlo.
fn check_ebml(body: &[u8]) -> Res<()> {
    let mut doctype = String::new();
    let mut read_version = 1;
    for c in children(body) {
        let (id, b) = c?;
        match id {
            ID_DOCTYPE => doctype = String::from_utf8_lossy(&b[..b.len().min(16)]).trim_end_matches('\0').to_string(),
            ID_DOCTYPE_READ_VERSION => read_version = uint(b)?,
            _ => {}
        }
    }
    if doctype != "webm" && doctype != "matroska" {
        return Err(Error::Unsupported("tipo de documento"));
    }
    if read_version > 4 {
        return Err(Error::Unsupported("version de Matroska"));
    }
    Ok(())
}

fn parse_info(d: &[u8], scale: &mut u64, duration: &mut Option<f64>) -> Res<()> {
    for c in children(d) {
        let (id, b) = c?;
        match id {
            ID_TIMESTAMP_SCALE => *scale = uint(b)?,
            ID_DURATION => *duration = Some(float(b)?),
            _ => {}
        }
    }
    Ok(())
}

fn parse_track(d: &[u8]) -> Res<Track> {
    let mut t = Track::new();
    for c in children(d) {
        let (id, b) = c?;
        match id {
            ID_TRACK_NUMBER => t.number = uint(b)?,
            ID_TRACK_TYPE => {
                t.kind = match uint(b)? {
                    1 => TrackKind::Video,
                    2 => TrackKind::Audio,
                    _ => TrackKind::Other,
                }
            }
            ID_FLAG_ENABLED => t.enabled = uint(b)? != 0,
            ID_CODEC_ID => {
                let s = &b[..b.len().min(64)];
                t.codec_id = String::from_utf8_lossy(s).trim_end_matches('\0').to_string();
                t.codec = Codec::from_id(&t.codec_id);
            }
            ID_CODEC_PRIVATE => {
                if b.len() > MAX_CODEC_PRIVATE {
                    return Err(Error::Unsupported("CodecPrivate demasiado grande"));
                }
                t.codec_private = b.to_vec();
            }
            ID_DEFAULT_DURATION => t.default_duration_ns = uint(b)?,
            ID_CODEC_DELAY => t.codec_delay_ns = uint(b)?,
            ID_SEEK_PREROLL => t.seek_preroll_ns = uint(b)?,
            ID_CONTENT_ENCODINGS => t.encoded = true,
            ID_VIDEO => {
                for c in children(b) {
                    let (id, b) = c?;
                    match id {
                        ID_PIXEL_WIDTH => t.width = u32_sat(uint(b)?),
                        ID_PIXEL_HEIGHT => t.height = u32_sat(uint(b)?),
                        ID_DISPLAY_WIDTH => t.display_width = u32_sat(uint(b)?),
                        ID_DISPLAY_HEIGHT => t.display_height = u32_sat(uint(b)?),
                        ID_COLOUR => {
                            for c in children(b) {
                                let (id, b) = c?;
                                match id {
                                    ID_MATRIX => t.matrix = u32_sat(uint(b)?),
                                    ID_RANGE => t.range = u32_sat(uint(b)?),
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            ID_AUDIO => {
                for c in children(b) {
                    let (id, b) = c?;
                    match id {
                        ID_SAMPLING_FREQUENCY => t.sample_rate = float(b)?,
                        ID_CHANNELS => t.channels = u32_sat(uint(b)?),
                        ID_BIT_DEPTH => t.bit_depth = u32_sat(uint(b)?),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if t.number == 0 {
        return Err(Error::Invalid("pista sin numero"));
    }
    if t.kind == TrackKind::Audio && !(t.sample_rate.is_finite() && t.sample_rate > 0.0 && t.sample_rate <= 768_000.0) {
        return Err(Error::Invalid("frecuencia de muestreo"));
    }
    Ok(t)
}

fn parse_tracks(d: &[u8], out: &mut Vec<Track>) -> Res<()> {
    for c in children(d) {
        let (id, b) = c?;
        if id == ID_TRACK_ENTRY {
            if out.len() >= MAX_TRACKS {
                return Err(Error::Unsupported("demasiadas pistas"));
            }
            let t = parse_track(b)?;
            if out.iter().any(|o| o.number == t.number) {
                return Err(Error::Invalid("numero de pista repetido"));
            }
            out.push(t);
        }
    }
    Ok(())
}

/// Posicion (relativa al segmento) de `Cues` segun el `SeekHead`.
fn parse_seekhead(d: &[u8]) -> Res<Option<u64>> {
    let mut found = None;
    for c in children(d) {
        let (id, b) = c?;
        if id != ID_SEEK {
            continue;
        }
        let (mut target, mut position) = (None, None);
        for c in children(b) {
            let (id, b) = c?;
            match id {
                ID_SEEK_ID => target = read_id(b).map(|x| x.0),
                ID_SEEK_POSITION => position = Some(uint(b)?),
                _ => {}
            }
        }
        if target == Some(ID_CUES) {
            found = position;
        }
    }
    Ok(found)
}

fn parse_cues(d: &[u8]) -> Res<Vec<Cue>> {
    let mut v = Vec::new();
    for c in children(d) {
        let (id, b) = c?;
        if id != ID_CUE_POINT {
            continue;
        }
        let mut time = None;
        let mut positions = Vec::new();
        for c in children(b) {
            let (id, b) = c?;
            match id {
                ID_CUE_TIME => time = Some(uint(b)?),
                ID_CUE_TRACK_POSITIONS => {
                    let (mut track, mut cluster) = (0, None);
                    for c in children(b) {
                        let (id, b) = c?;
                        match id {
                            ID_CUE_TRACK => track = uint(b)?,
                            ID_CUE_CLUSTER_POSITION => cluster = Some(uint(b)?),
                            _ => {}
                        }
                    }
                    if let Some(cluster) = cluster {
                        positions.push((track, cluster));
                    }
                }
                _ => {}
            }
        }
        if let Some(time) = time {
            for (track, cluster) in positions {
                if v.len() >= MAX_CUES {
                    return Ok(v);
                }
                v.push(Cue { time, track, cluster });
            }
        }
    }
    v.sort_by_key(|c| c.time);
    Ok(v)
}

// ---------------------------------------------------------------------------------------
// Bloques

/// Tamanos de los fotogramas de un bloque con lacing; `d` empieza en el byte de cuenta.
fn lace_sizes(kind: u8, d: &[u8]) -> Res<(Vec<usize>, usize)> {
    let count = usize::from(*d.first().ok_or(Error::Truncated)?) + 1;
    let mut p = 1;
    let mut sizes = Vec::with_capacity(count);
    match kind {
        1 => {
            for _ in 0..count - 1 {
                let mut s = 0usize;
                loop {
                    let b = *d.get(p).ok_or(Error::Truncated)?;
                    p += 1;
                    s += usize::from(b);
                    if b != 255 {
                        break;
                    }
                }
                sizes.push(s);
            }
        }
        2 => {
            let rest = d.len() - p;
            if !rest.is_multiple_of(count) {
                return Err(Error::Invalid("lacing fijo con tamanos desiguales"));
            }
            sizes.resize(count - 1, rest / count);
        }
        _ => {
            let (first, n) = read_size(&d[p..]).ok_or(Error::Truncated)?;
            p += n;
            let mut prev = i64::try_from(first.ok_or(Error::Invalid("lacing EBML"))?).map_err(|_| Error::Invalid("lacing EBML"))?;
            sizes.push(usize::try_from(prev).map_err(|_| Error::Invalid("lacing EBML"))?);
            for _ in 1..count - 1 {
                let (raw, n) = read_size(&d[p..]).ok_or(Error::Truncated)?;
                let raw = raw.ok_or(Error::Invalid("lacing EBML"))?;
                // Entero con signo: se resta la mitad del rango de su longitud.
                let bias = (1i64 << (7 * n - 1)) - 1;
                p += n;
                prev = prev.checked_add(raw as i64 - bias).filter(|&v| v >= 0).ok_or(Error::Invalid("lacing EBML"))?;
                sizes.push(prev as usize);
            }
        }
    }
    let used = sizes.iter().try_fold(p, |a, &s| a.checked_add(s)).filter(|&u| u <= d.len()).ok_or(Error::Invalid("lacing mas grande que el bloque"))?;
    sizes.push(d.len() - used);
    Ok((sizes, p))
}

/// `BlockGroup` mas grande: su bloque y algo de metadatos.
const MAX_BLOCK_GROUP: u64 = MAX_BLOCK + 4096;

/// El `Block` de un `BlockGroup` y lo que lo acompana.
fn block_group(b: &[u8]) -> Res<Option<(&[u8], BlockMeta)>> {
    let mut block = None;
    let mut meta = BlockMeta { duration: None, keyframe: Some(true), discard_padding: 0 };
    for c in children(b) {
        let (id, v) = c?;
        match id {
            ID_BLOCK => block = Some(v),
            ID_BLOCK_DURATION => meta.duration = Some(uint(v)?),
            ID_REFERENCE_BLOCK => meta.keyframe = Some(false),
            ID_DISCARD_PADDING => meta.discard_padding = sint(v)?,
            _ => {}
        }
    }
    Ok(block.map(|b| (b, meta)))
}

struct BlockMeta {
    duration: Option<u64>,
    keyframe: Option<bool>,
    discard_padding: i64,
}

impl Demuxer {
    /// Lee las cabeceras hasta el primer cluster.
    pub fn open(src: &dyn Source) -> Res<Demuxer> {
        // Cabecera EBML.
        let h = header_at(src, 0, None)?.ok_or(Error::Truncated)?;
        if h.id != ID_EBML {
            return Err(Error::Invalid("no empieza por EBML"));
        }
        check_ebml(&read_body(src, 0, &h, MAX_EBML_HEADER)?)?;
        let mut pos = h.len + h.size.unwrap_or(0);
        // Segmento (se saltan elementos Void o desconocidos delante).
        let seg = loop {
            let h = header_at(src, pos, None)?.ok_or(Error::Truncated)?;
            if h.id == ID_SEGMENT {
                break h;
            }
            pos = h.end(pos).ok_or(Error::Invalid("elemento sin tamano antes del segmento"))?;
        };
        let segment_start = pos + seg.len;
        let segment_end = seg.end(pos);
        let mut d = Demuxer {
            tracks: Vec::new(),
            timestamp_scale: 1_000_000,
            duration_ns: None,
            segment_start,
            segment_end,
            first_cluster: 0,
            cues_pos: None,
            cues: None,
            pos: segment_start,
            cluster: None,
            queue: VecDeque::new(),
            ended: false,
        };
        let mut duration = None;
        let mut have_tracks = false;
        let mut p = segment_start;
        for _ in 0..MAX_TOP_ELEMENTS {
            let Some(h) = header_at(src, p, segment_end)? else { break };
            match h.id {
                ID_CLUSTER => {
                    d.first_cluster = p;
                    break;
                }
                ID_INFO => parse_info(&read_body(src, p, &h, MAX_HEADER_ELEMENT)?, &mut d.timestamp_scale, &mut duration)?,
                ID_TRACKS => {
                    parse_tracks(&read_body(src, p, &h, MAX_HEADER_ELEMENT)?, &mut d.tracks)?;
                    have_tracks = true;
                }
                ID_SEEKHEAD => {
                    if let Some(c) = parse_seekhead(&read_body(src, p, &h, MAX_HEADER_ELEMENT)?)? {
                        d.cues_pos = segment_start.checked_add(c);
                    }
                }
                ID_CUES => {
                    d.cues_pos = Some(p);
                    d.cues = Some(parse_cues(&read_body(src, p, &h, MAX_CUES_ELEMENT)?)?);
                }
                _ => {}
            }
            p = h.end(p).ok_or(Error::Unsupported("elemento de cabecera de tamano desconocido"))?;
        }
        if !have_tracks || d.tracks.is_empty() {
            return Err(Error::Invalid("sin pistas"));
        }
        if d.first_cluster == 0 {
            // Sin clusteres todavia: el primero empezara donde acabaron las cabeceras.
            d.first_cluster = p;
        }
        if !(1..=1_000_000_000).contains(&d.timestamp_scale) {
            return Err(Error::Invalid("TimestampScale"));
        }
        d.duration_ns = duration.filter(|v| v.is_finite() && *v > 0.0).map(|v| (v * d.timestamp_scale as f64).min(9.0e18) as u64);
        d.pos = d.first_cluster;
        Ok(d)
    }

    pub fn track(&self, number: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.number == number)
    }

    /// Siguiente fotograma, en el orden del archivo; `None` al final.
    pub fn next(&mut self, src: &dyn Source) -> Res<Option<Frame>> {
        loop {
            if let Some(f) = self.queue.pop_front() {
                return Ok(Some(f));
            }
            if self.ended {
                return Ok(None);
            }
            self.step(src)?;
        }
    }

    /// Como [`Demuxer::next`], pero haciendo como mucho unas `budget` unidades de trabajo (16 por
    /// elemento recorrido mas los bytes leidos): `Pending` si se acaba antes de llegar a un
    /// fotograma, para que quien llama reparta el trabajo (64 MiB de elementos `Void` vacios son
    /// 32 millones de elementos). Da tambien el trabajo hecho.
    pub fn next_within(&mut self, src: &dyn Source, budget: usize) -> (Res<Next>, usize) {
        let counted = Counted { inner: src, read: std::cell::Cell::new(0) };
        let mut work = 0usize;
        loop {
            if let Some(f) = self.queue.pop_front() {
                return (Ok(Next::Frame(f)), work);
            }
            if self.ended {
                return (Ok(Next::End), work);
            }
            if work >= budget {
                return (Ok(Next::Pending), work);
            }
            let r = self.step(&counted);
            work = work.saturating_add(ELEMENT_WORK).saturating_add(counted.read.replace(0));
            if let Err(e) = r {
                return (Err(e), work);
            }
        }
    }

    /// Avanza un elemento; puede dejar fotogramas en la cola.
    fn step(&mut self, src: &dyn Source) -> Res<()> {
        let pos = self.pos;
        if let Some(c) = self.cluster {
            let h = match header_at(src, pos, c.end.or(self.segment_end))? {
                Some(h) if c.end.is_some() || !TOP_LEVEL.contains(&h.id) => h,
                _ => {
                    // Fin del cluster (por tamano, por el siguiente de nivel superior o por el final).
                    self.cluster = None;
                    if c.end.is_some_and(|e| e > pos) {
                        self.pos = c.end.unwrap_or(pos);
                    }
                    return Ok(());
                }
            };
            let end = h.end(pos).ok_or(Error::Unsupported("elemento de tamano desconocido en un cluster"))?;
            match h.id {
                ID_TIMESTAMP => {
                    let b = read_body(src, pos, &h, 8)?;
                    if let Some(c) = &mut self.cluster {
                        c.timestamp = uint(&b)?;
                    }
                }
                ID_SIMPLE_BLOCK => {
                    let b = read_body(src, pos, &h, MAX_BLOCK)?;
                    self.block(&b, true, BlockMeta { duration: None, keyframe: None, discard_padding: 0 })?;
                }
                ID_BLOCK_GROUP => {
                    let b = read_body(src, pos, &h, MAX_BLOCK_GROUP)?;
                    if let Some((block, meta)) = block_group(&b)? {
                        self.block(block, false, meta)?;
                    }
                }
                _ => {}
            }
            self.pos = end;
            return Ok(());
        }
        let Some(h) = header_at(src, pos, self.segment_end)? else {
            self.ended = true;
            return Ok(());
        };
        if h.id == ID_CLUSTER {
            self.cluster = Some(ClusterState { timestamp: 0, end: h.end(pos) });
            self.pos = pos + h.len;
            return Ok(());
        }
        match h.end(pos) {
            Some(e) => self.pos = e,
            // Otro elemento de tamano desconocido a nivel de segmento: no se puede saltar.
            None => return Err(Error::Unsupported("elemento de tamano desconocido")),
        }
        Ok(())
    }

    fn block(&mut self, b: &[u8], simple: bool, meta: BlockMeta) -> Res<()> {
        let cluster_ts = self.cluster.map_or(0, |c| c.timestamp);
        block_frames(b, simple, meta, &self.tracks, cluster_ts, self.timestamp_scale, &mut self.queue)
    }

    /// Se coloca en el cluster que contiene `time_ns` o el anterior a el (o al principio). Los
    /// fotogramas que siguen pueden ser anteriores a `time_ns`: el llamante los descarta.
    pub fn seek(&mut self, src: &dyn Source, time_ns: i64) -> Res<()> {
        self.queue.clear();
        self.cluster = None;
        self.ended = false;
        let target = u64::try_from(time_ns.max(0)).unwrap_or(0) / self.timestamp_scale.max(1);
        if self.cues.is_none()
            && let Some(cp) = self.cues_pos
        {
            self.cues = Some(match header_at(src, cp, self.segment_end) {
                Ok(Some(h)) if h.id == ID_CUES => parse_cues(&read_body(src, cp, &h, MAX_CUES_ELEMENT)?)?,
                _ => Vec::new(),
            });
        }
        let video = self.tracks.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.number);
        let mut best = self.first_cluster;
        if let Some(cues) = self.cues.as_ref().filter(|c| !c.is_empty()) {
            for c in cues.iter().filter(|c| video.is_none_or(|v| c.track == v)) {
                if c.time > target {
                    break;
                }
                if let Some(p) = self.segment_start.checked_add(c.cluster) {
                    best = p;
                }
            }
            match header_at(src, best, self.segment_end) {
                Ok(Some(h)) if h.id == ID_CLUSTER => {}
                _ => best = self.first_cluster,
            }
        } else {
            // Sin Cues: se recorren las cabeceras de los clusteres (solo los de tamano conocido).
            let mut p = self.first_cluster;
            for _ in 0..MAX_SCAN_CLUSTERS {
                let Some(h) = header_at(src, p, self.segment_end)? else { break };
                if h.id == ID_CLUSTER {
                    let Some(ts) = cluster_timestamp(src, p, &h)? else { break };
                    if ts > target {
                        break;
                    }
                    best = p;
                }
                match h.end(p) {
                    Some(e) => p = e,
                    None => break,
                }
            }
        }
        self.pos = best;
        Ok(())
    }
}

/// Fotogramas de un bloque (con su lacing), a la cola.
fn block_frames(b: &[u8], simple: bool, meta: BlockMeta, tracks: &[Track], cluster_ts: u64, timestamp_scale: u64, queue: &mut VecDeque<Frame>) -> Res<()> {
    let (track, n) = read_size(b).ok_or(Error::Truncated)?;
    let track = track.ok_or(Error::Invalid("numero de pista del bloque"))?;
    let rest = &b[n..];
    if rest.len() < 3 {
        return Err(Error::Truncated);
    }
    let rel = i64::from(i16::from_be_bytes([rest[0], rest[1]]));
    let flags = rest[2];
    let data = &rest[3..];
    let Some(t) = tracks.iter().find(|t| t.number == track) else { return Ok(()) };
    let default_duration = t.default_duration_ns;
    let scale = i64::try_from(timestamp_scale).unwrap_or(i64::MAX);
    let units = i64::try_from(cluster_ts).unwrap_or(i64::MAX).saturating_add(rel);
    let time_ns = units.saturating_mul(scale);
    let keyframe = if simple { flags & 0x80 != 0 } else { meta.keyframe.unwrap_or(true) };
    let duration_ns = meta.duration.map(|d| d.saturating_mul(timestamp_scale)).or((default_duration > 0).then_some(default_duration));
    let lacing = (flags >> 1) & 3;
    if lacing == 0 {
        queue.push_back(Frame { track, time_ns, duration_ns, keyframe, discard_padding_ns: meta.discard_padding, data: data.to_vec() });
        return Ok(());
    }
    let (sizes, mut p) = lace_sizes(lacing, data)?;
    let count = sizes.len() as i64;
    // Duraciones de 64 bits sin signo: mas alla de i64::MAX no se vuelven negativas.
    let signed = |d: u64| i64::try_from(d).unwrap_or(i64::MAX);
    let each = match (meta.duration, default_duration) {
        (_, d) if d > 0 => signed(d),
        (Some(d), _) => signed(d.saturating_mul(timestamp_scale)) / count.max(1),
        _ => 0,
    };
    for (i, s) in sizes.into_iter().enumerate() {
        let last = i as i64 == count - 1;
        queue.push_back(Frame {
            track,
            time_ns: time_ns.saturating_add(each.saturating_mul(i as i64)),
            duration_ns: (each > 0).then_some(each as u64),
            keyframe: keyframe && i == 0,
            discard_padding_ns: if last { meta.discard_padding } else { 0 },
            data: data[p..p + s].to_vec(),
        });
        p += s;
    }
    Ok(())
}

/// Duracion de un paquete Opus segun su TOC (RFC 6716, 3.1), como la calcula Chrome para los
/// bloques de WebM sin duracion. `None` si el paquete no la dice o pasa de 120 ms.
pub fn opus_packet_duration_ns(p: &[u8]) -> Option<u64> {
    let toc = *p.first()?;
    let config = toc >> 3;
    // En microsegundos.
    let frame_us: u64 = match config {
        0..=11 => [10_000, 20_000, 40_000, 60_000][usize::from(config % 4)],
        12..=15 => [10_000, 20_000][usize::from(config % 2)],
        _ => [2_500, 5_000, 10_000, 20_000][usize::from(config % 4)],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u64::from(*p.get(1)? & 0x3F),
    };
    let us = frame_us * frames;
    (frames > 0 && us <= 120_000).then_some(us * 1000)
}

/// `Timestamp` de un cluster, si es su primer hijo (lo habitual) o esta entre los primeros.
fn cluster_timestamp(src: &dyn Source, pos: u64, h: &Header) -> Res<Option<u64>> {
    let mut p = pos + h.len;
    let end = h.end(pos);
    for _ in 0..4 {
        let Some(c) = header_at(src, p, end)? else { return Ok(None) };
        if c.id == ID_TIMESTAMP {
            return Ok(Some(uint(&read_body(src, p, &c, 8)?)?));
        }
        match c.end(p) {
            Some(e) => p = e,
            None => return Ok(None),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size8(n: u64) -> [u8; 8] {
        let mut b = n.to_be_bytes();
        b[0] = 0x01;
        b
    }

    fn id_bytes(id: u32) -> Vec<u8> {
        let b = id.to_be_bytes();
        let skip = b.iter().position(|&x| x != 0).unwrap_or(3);
        b[skip..].to_vec()
    }

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        v.extend_from_slice(&size8(body.len() as u64));
        v.extend_from_slice(body);
        v
    }

    fn unknown(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        v.push(0xFF);
        v.extend_from_slice(body);
        v
    }

    fn uel(id: u32, v: u64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn simple(track: u8, rel: i16, key: bool, flags: u8, data: &[u8]) -> Vec<u8> {
        let mut b = vec![0x80 | track];
        b.extend_from_slice(&rel.to_be_bytes());
        b.push(if key { 0x80 } else { 0 } | flags);
        b.extend_from_slice(data);
        el(ID_SIMPLE_BLOCK, &b)
    }

    fn ebml_header() -> Vec<u8> {
        el(ID_EBML, &cat(&[el(ID_DOCTYPE, b"webm"), uel(ID_DOCTYPE_READ_VERSION, 2)]))
    }

    fn tracks() -> Vec<u8> {
        let video = el(
            ID_TRACK_ENTRY,
            &cat(&[
                uel(ID_TRACK_NUMBER, 1),
                uel(ID_TRACK_TYPE, 1),
                el(ID_CODEC_ID, b"V_VP9"),
                el(ID_VIDEO, &cat(&[uel(ID_PIXEL_WIDTH, 320), uel(ID_PIXEL_HEIGHT, 240), el(ID_COLOUR, &cat(&[uel(ID_RANGE, 1)]))])),
            ]),
        );
        let audio = el(
            ID_TRACK_ENTRY,
            &cat(&[
                uel(ID_TRACK_NUMBER, 2),
                uel(ID_TRACK_TYPE, 2),
                el(ID_CODEC_ID, b"A_OPUS"),
                el(ID_CODEC_PRIVATE, b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0"),
                uel(ID_CODEC_DELAY, 6_500_000),
                uel(ID_SEEK_PREROLL, 80_000_000),
                el(ID_AUDIO, &cat(&[el(ID_SAMPLING_FREQUENCY, &48000f64.to_be_bytes()), uel(ID_CHANNELS, 2)])),
            ]),
        );
        el(ID_TRACKS, &cat(&[video, audio]))
    }

    fn sample_file(with_cues: bool) -> Vec<u8> {
        let info = el(ID_INFO, &cat(&[uel(ID_TIMESTAMP_SCALE, 1_000_000), el(ID_DURATION, &2000f64.to_be_bytes())]));
        let c1 = el(
            ID_CLUSTER,
            &cat(&[
                uel(ID_TIMESTAMP, 0),
                simple(1, 0, true, 0, b"key0"),
                simple(2, 0, true, 0, b"aud0"),
                simple(1, 33, false, 0, b"p1"),
                el(ID_BLOCK_GROUP, &cat(&[el(ID_BLOCK, &[0x82, 0, 20, 0, b'a', b'1']), uel(ID_BLOCK_DURATION, 20), el(ID_DISCARD_PADDING, &[0x01, 0x00])])),
            ]),
        );
        let c2 = el(
            ID_CLUSTER,
            &cat(&[
                uel(ID_TIMESTAMP, 1000),
                simple(1, 0, true, 0, b"key1"),
                el(ID_BLOCK_GROUP, &cat(&[el(ID_BLOCK, &[0x81, 0, 33, 0, b'p', b'2']), el(ID_REFERENCE_BLOCK, &[0xDF])])),
            ]),
        );
        let mut body = cat(&[info, tracks()]);
        let c1_pos = body.len() as u64;
        let c2_pos = c1_pos + c1.len() as u64;
        body.extend_from_slice(&c1);
        body.extend_from_slice(&c2);
        if with_cues {
            let cp = |t: u64, pos: u64| {
                el(ID_CUE_POINT, &cat(&[uel(ID_CUE_TIME, t), el(ID_CUE_TRACK_POSITIONS, &cat(&[uel(ID_CUE_TRACK, 1), uel(ID_CUE_CLUSTER_POSITION, pos)]))]))
            };
            body.extend_from_slice(&el(ID_CUES, &cat(&[cp(0, c1_pos), cp(1000, c2_pos)])));
        }
        cat(&[ebml_header(), el(ID_SEGMENT, &body)])
    }

    #[allow(clippy::ptr_arg)] // `Vec<u8>` es la `Source` de las pruebas
    fn all(src: &Vec<u8>) -> Res<(Demuxer, Vec<Frame>)> {
        let mut d = Demuxer::open(src)?;
        let mut v = Vec::new();
        while let Some(f) = d.next(src)? {
            v.push(f);
        }
        Ok((d, v))
    }

    #[test]
    fn opus_durations_from_the_toc() {
        // CELT 20 ms, una trama; SILK 60 ms, dos; CELT 2,5 ms, codigo 3 con 48 tramas.
        assert_eq!(opus_packet_duration_ns(&[0xF8]), Some(20_000_000));
        assert_eq!(opus_packet_duration_ns(&[0x19, 0]), Some(120_000_000));
        assert_eq!(opus_packet_duration_ns(&[0x83, 48]), Some(120_000_000));
        assert_eq!(opus_packet_duration_ns(&[0x63]), None, "codigo 3 sin cuenta");
        assert_eq!(opus_packet_duration_ns(&[0xFB, 0]), None, "cero tramas");
        assert_eq!(opus_packet_duration_ns(&[0xFB, 7]), None, "140 ms");
        assert_eq!(opus_packet_duration_ns(&[]), None);
    }

    /// Una duracion de 64 bits sin signo mayor que i64::MAX no se vuelve negativa en un bloque
    /// con lacing: los tiempos no retroceden y la duracion se queda en el maximo.
    #[test]
    fn huge_lacing_durations_are_clamped() {
        let file = sample_file(false);
        let d = Demuxer::open(&file).unwrap();
        let mut t = d.tracks[0].clone();
        t.default_duration_ns = u64::MAX;
        // Pista 1, tiempo relativo 0, clave con lacing fijo; dos fotogramas de un byte.
        let block = [0x81, 0, 0, 0x84, 1, b'a', b'b'];
        let mut q = VecDeque::new();
        block_frames(&block, true, BlockMeta { duration: None, keyframe: None, discard_padding: 0 }, &[t], 0, 1_000_000, &mut q).unwrap();
        let f: Vec<&Frame> = q.iter().collect();
        assert_eq!(f.len(), 2);
        assert!(f[1].time_ns >= f[0].time_ns, "{} {}", f[0].time_ns, f[1].time_ns);
        assert_eq!(f[0].duration_ns, Some(i64::MAX as u64));
    }

    #[test]
    fn reads_tracks_and_blocks() {
        let file = sample_file(false);
        let (d, frames) = all(&file).unwrap();
        assert_eq!(d.tracks.len(), 2);
        let v = d.track(1).unwrap();
        assert_eq!((v.kind, v.codec, v.width, v.height, v.range), (TrackKind::Video, Codec::Vp9, 320, 240, 1));
        let a = d.track(2).unwrap();
        assert_eq!((a.codec, a.channels, a.sample_rate, a.codec_delay_ns), (Codec::Opus, 2, 48000.0, 6_500_000));
        assert!(a.codec_private.starts_with(b"OpusHead"));
        assert_eq!(d.duration_ns, Some(2_000_000_000));
        let got: Vec<(u64, i64, bool, &[u8])> = frames.iter().map(|f| (f.track, f.time_ns, f.keyframe, f.data.as_slice())).collect();
        assert_eq!(
            got,
            vec![
                (1, 0, true, &b"key0"[..]),
                (2, 0, true, &b"aud0"[..]),
                (1, 33_000_000, false, &b"p1"[..]),
                (2, 20_000_000, true, &b"a1"[..]),
                (1, 1_000_000_000, true, &b"key1"[..]),
                (1, 1_033_000_000, false, &b"p2"[..]),
            ]
        );
        assert_eq!(frames[3].duration_ns, Some(20_000_000));
        assert_eq!(frames[3].discard_padding_ns, 256);
    }

    #[test]
    fn bounded_reads_split_long_runs_of_elements() {
        // Un cluster con miles de `Void` vacios (2 bytes cada uno) antes de su bloque.
        let voids: Vec<u8> = (0..20_000).flat_map(|_| [0xEC, 0x80]).collect();
        let cluster = el(ID_CLUSTER, &cat(&[uel(ID_TIMESTAMP, 0), voids, simple(2, 0, true, 0, b"aud0")]));
        let info = el(ID_INFO, &uel(ID_TIMESTAMP_SCALE, 1_000_000));
        let file = cat(&[ebml_header(), el(ID_SEGMENT, &cat(&[info, tracks(), cluster]))]);
        let mut d = Demuxer::open(&file).unwrap();
        let (mut pending, mut total) = (0, 0);
        loop {
            let (r, work) = d.next_within(&file, 1000);
            // Como mucho un elemento de mas sobre el presupuesto.
            assert!(work < 1000 + 64, "{work}");
            total += work;
            match r.unwrap() {
                Next::Pending => pending += 1,
                Next::Frame(f) => {
                    assert_eq!(f.data, b"aud0");
                    break;
                }
                Next::End => panic!("sin bloque"),
            }
        }
        // 20 000 elementos de 16 de trabajo y sus cabeceras leidas.
        assert!(total >= 20_000 * 16, "{total}");
        assert!(pending >= 20_000 * 16 / 1000, "{pending}");
        assert!(matches!(d.next_within(&file, 1000).0, Ok(Next::End)));
        // Y da lo mismo que `next`.
        let (_, frames) = all(&file).unwrap();
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn seeks_with_and_without_cues() {
        for cues in [true, false] {
            let file = sample_file(cues);
            let mut d = Demuxer::open(&file).unwrap();
            d.seek(&file, 1_500_000_000).unwrap();
            assert_eq!(d.next(&file).unwrap().unwrap().data, b"key1");
            d.seek(&file, 500_000_000).unwrap();
            assert_eq!(d.next(&file).unwrap().unwrap().data, b"key0");
            d.seek(&file, -5).unwrap();
            assert_eq!(d.next(&file).unwrap().unwrap().data, b"key0");
        }
    }

    #[test]
    fn unknown_sizes() {
        let info = el(ID_INFO, &uel(ID_TIMESTAMP_SCALE, 1_000_000));
        let c1 = unknown(ID_CLUSTER, &cat(&[uel(ID_TIMESTAMP, 10), simple(1, 0, true, 0, b"x")]));
        let c2 = unknown(ID_CLUSTER, &cat(&[uel(ID_TIMESTAMP, 20), simple(1, 5, false, 0, b"y")]));
        let file = cat(&[ebml_header(), unknown(ID_SEGMENT, &cat(&[info, tracks(), c1, c2]))]);
        let (_, frames) = all(&file).unwrap();
        let got: Vec<(i64, &[u8])> = frames.iter().map(|f| (f.time_ns, f.data.as_slice())).collect();
        assert_eq!(got, vec![(10_000_000, &b"x"[..]), (25_000_000, &b"y"[..])]);
    }

    #[test]
    fn lacing() {
        // Xiph: 3 fotogramas de 2, 300 y 1 bytes.
        let mut xiph = vec![2, 2, 255, 45];
        xiph.extend_from_slice(&[1u8; 2]);
        xiph.extend_from_slice(&[2u8; 300]);
        xiph.push(3);
        // Fijo: 2 de 3 bytes.
        let fixed = [1u8, 7, 7, 7, 8, 8, 8];
        // EBML: 3 fotogramas de 4, 2 y 5 bytes (diferencia -2 con 1 byte: 0x80 | (63 - 2)).
        let mut ebml = vec![2, 0x84, 0x80 | 61];
        ebml.extend_from_slice(&[4u8; 4]);
        ebml.extend_from_slice(&[5u8; 2]);
        ebml.extend_from_slice(&[6u8; 5]);
        let cluster = el(
            ID_CLUSTER,
            &cat(&[uel(ID_TIMESTAMP, 0), simple(2, 0, true, 0x02, &xiph), simple(2, 100, true, 0x04, &fixed), simple(2, 200, true, 0x06, &ebml)]),
        );
        let file = cat(&[ebml_header(), el(ID_SEGMENT, &cat(&[tracks(), cluster]))]);
        let (_, frames) = all(&file).unwrap();
        let sizes: Vec<usize> = frames.iter().map(|f| f.data.len()).collect();
        assert_eq!(sizes, vec![2, 300, 1, 3, 3, 4, 2, 5]);
        assert_eq!(frames[4].data, [8, 8, 8]);
        assert_eq!(frames[7].data, [6; 5]);
        assert!(frames[0].keyframe && !frames[1].keyframe);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Demuxer::open(&vec![]).is_err());
        assert!(Demuxer::open(&b"RIFF....WAVE".to_vec()).is_err());
        let no_tracks = cat(&[ebml_header(), el(ID_SEGMENT, &el(ID_CLUSTER, &uel(ID_TIMESTAMP, 0)))]);
        assert!(Demuxer::open(&no_tracks).is_err());
        let wrong_doc = cat(&[el(ID_EBML, &el(ID_DOCTYPE, b"mkv3d")), el(ID_SEGMENT, &tracks())]);
        assert!(matches!(Demuxer::open(&wrong_doc), Err(Error::Unsupported(_))));
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Miles de variantes mutadas con semilla fija: ni panicos ni bucles sin fin.
    #[test]
    fn mutations_never_panic() {
        let bases = [sample_file(true), sample_file(false)];
        let mut rng = Rng(0x5EED_F3EB);
        for i in 0..6000 {
            let mut f = bases[i % 2].clone();
            match rng.next() % 4 {
                0 => {
                    for _ in 0..1 + rng.next() % 4 {
                        let at = (rng.next() as usize) % f.len();
                        f[at] = rng.next() as u8;
                    }
                }
                1 => f.truncate((rng.next() as usize) % f.len()),
                2 => {
                    let at = (rng.next() as usize) % f.len();
                    f[at] = [0x00, 0x01, 0xFF, 0x7F, 0x80][(rng.next() % 5) as usize];
                }
                _ => {
                    let at = (rng.next() as usize) % f.len();
                    let n = 1 + (rng.next() % 16) as usize;
                    let junk: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
                    f.splice(at..at, junk);
                }
            }
            if let Ok(mut d) = Demuxer::open(&f) {
                let mut steps = 0;
                while let Ok(Some(_)) = d.next(&f) {
                    steps += 1;
                    assert!(steps < 10_000, "no avanza");
                }
                let _ = d.seek(&f, (rng.next() % 3_000_000_000) as i64);
                let mut steps = 0;
                while let Ok(Some(_)) = d.next(&f) {
                    steps += 1;
                    assert!(steps < 10_000, "no avanza tras saltar");
                }
            }
        }
    }

    /// Archivos reales si se indica una carpeta en `RSM_WEBM_MUESTRAS` (nunca en el repositorio).
    #[test]
    fn real_files() {
        let Ok(dir) = std::env::var("RSM_WEBM_MUESTRAS") else { return };
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("webm") {
                continue;
            }
            let data = std::fs::read(&path).unwrap();
            let (d, frames) = all(&data).unwrap_or_else(|e| panic!("{}: {}", path.display(), e.message()));
            for t in &d.tracks {
                let n = frames.iter().filter(|f| f.track == t.number).count();
                assert!(n > 0, "{}: pista {} vacia", path.display(), t.number);
                let first = frames.iter().find(|f| f.track == t.number).unwrap();
                assert!(first.keyframe, "{}: la pista {} no empieza por un fotograma clave", path.display(), t.number);
            }
            let mut d2 = Demuxer::open(&data).unwrap();
            let half = d.duration_ns.unwrap_or(0) as i64 / 2;
            d2.seek(&data, half).unwrap();
            let f = d2.next(&data).unwrap().unwrap();
            assert!(f.time_ns <= half.max(0) + 1_000_000);
            println!("{}: {} pistas, {} fotogramas", path.display(), d.tracks.len(), frames.len());
        }
    }
}
