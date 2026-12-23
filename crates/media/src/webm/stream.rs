//! WebM por trozos para Media Source Extensions (formato de flujo de bytes WebM del W3C): el
//! segmento de inicializacion (cabecera EBML, `Segment`, `Info` y `Tracks`) y los de medios
//! (`Cluster`), en trozos de cualquier tamano y sin acceso aleatorio.
//!
//! Los fotogramas salen segun se completa cada bloque, asi que un cluster de tamano desconocido
//! (directos) se reproduce mientras llega. Toda entrada es hostil y lo que se guarda esta
//! acotado: un elemento se espera entero solo si es de los que se leen (cabeceras hasta
//! [`MAX_HEADER_ELEMENT`], bloques hasta [`MAX_BLOCK`]); el resto (`Cues`, `SeekHead`, `Void`,
//! etiquetas) se salta segun pasa, sin guardarlo, y como en Chrome un elemento desconocido a
//! nivel de segmento es un error. Lo pendiente nunca supera un elemento leido.

use std::collections::VecDeque;

use super::BlockMeta;
use super::{
    Codec, Error, Frame, ID_BLOCK_GROUP, ID_CLUSTER, ID_CUES, ID_EBML, ID_INFO, ID_SEEKHEAD, ID_SEGMENT, ID_SIMPLE_BLOCK, ID_TIMESTAMP, ID_TRACKS, MAX_BLOCK,
    MAX_BLOCK_GROUP, MAX_EBML_HEADER, MAX_HEADER_ELEMENT, Res, TOP_LEVEL, Track, TrackKind, block_frames, block_group, check_ebml, parse_header, parse_info,
    parse_tracks, read_size, uint,
};

const ID_VOID: u32 = 0xEC;
const ID_CRC32: u32 = 0xBF;
/// Elementos de nivel de segmento que se saltan: `SeekHead`, `Cues`, `Chapters`, `Tags`,
/// `Attachments`, `Void` y `CRC-32`.
const SKIPPED: [u32; 7] = [ID_SEEKHEAD, ID_CUES, 0x1043_A770, 0x1254_C367, 0x1941_A469, ID_VOID, ID_CRC32];

/// Cabecera de elemento mas larga: 4 bytes de ID y 8 de tamano.
const MAX_ELEMENT_HEADER: usize = 12;

/// Lo que declara un segmento de inicializacion.
#[derive(Clone, Debug, PartialEq)]
pub struct Init {
    pub tracks: Vec<Track>,
    /// Nanosegundos por unidad de tiempo de los clusteres.
    pub timestamp_scale: u64,
    /// Duracion que declara `Info`, si la hay.
    pub duration_ns: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum Item {
    Init(Init),
    /// Empieza un segmento de medios: el `Timestamp` de su cluster.
    Cluster {
        time_ns: i64,
    },
    /// Acaba el cluster en curso (su tamano, o lo siguiente de nivel superior si es desconocido).
    ClusterEnd,
    Frame(Frame),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// Antes de la cabecera EBML.
    Start,
    /// Tras la cabecera EBML, esperando el `Segment`.
    Ebml,
    /// Dentro del `Segment`.
    Segment,
}

#[derive(Clone, Copy, Debug)]
struct Cluster {
    timestamp: Option<u64>,
    /// Posicion absoluta del final; `None` si su tamano es desconocido.
    end: Option<u64>,
}

/// Analizador de un flujo WebM que llega a trozos (`appendBuffer`).
pub struct Parser {
    buf: Vec<u8>,
    /// Primer byte sin consumir de `buf`.
    at: usize,
    /// Posicion absoluta en el flujo de `buf[at]`.
    pos: u64,
    level: Level,
    /// Bytes de un elemento que se salta y aun no han llegado.
    skip: u64,
    cluster: Option<Cluster>,
    /// `Info` del segmento en curso.
    scale: u64,
    duration: Option<f64>,
    /// El ultimo segmento de inicializacion: sus pistas y escala.
    init: Option<Init>,
    out: VecDeque<Item>,
}

impl Default for Parser {
    fn default() -> Parser {
        Parser {
            buf: Vec::new(),
            at: 0,
            pos: 0,
            level: Level::Start,
            skip: 0,
            cluster: None,
            scale: 1_000_000,
            duration: None,
            init: None,
            out: VecDeque::new(),
        }
    }
}

impl Parser {
    pub fn push(&mut self, data: &[u8]) {
        if self.at > 0 && self.at >= self.buf.len() / 2 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// Bytes recibidos que aun no forman un elemento completo.
    pub fn pending(&self) -> usize {
        self.buf.len() - self.at
    }

    /// Ya llego un segmento de inicializacion.
    pub fn has_init(&self) -> bool {
        self.init.is_some()
    }

    /// Olvida lo que estuviera a medias (`abort()`, `changeType()`, o el error de un anadido):
    /// lo siguiente puede ser otro segmento de inicializacion o, si ya hubo uno, un cluster.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.at = 0;
        self.skip = 0;
        self.cluster = None;
        self.out.clear();
        self.level = if self.init.is_some() { Level::Segment } else { Level::Start };
    }

    /// Hay un `Cluster` de tamano conocido a medio llegar. Uno sin tamano (directos) no dice
    /// donde acaba: no cuenta.
    pub fn in_media_segment(&self) -> bool {
        self.cluster.is_some_and(|c| c.end.is_some())
    }

    /// Siguiente cosa completa; `None` si hacen falta mas bytes.
    #[allow(clippy::should_implement_trait)] // falible y reanudable: no es un `Iterator`
    pub fn next(&mut self) -> Res<Option<Item>> {
        loop {
            if let Some(i) = self.out.pop_front() {
                return Ok(Some(i));
            }
            if !self.step()? {
                return Ok(None);
            }
        }
    }

    fn avail(&self) -> &[u8] {
        &self.buf[self.at..]
    }

    fn consume(&mut self, n: usize) {
        self.at += n;
        self.pos += n as u64;
    }

    /// Avanza un elemento (o lo que haya de uno que se salta). `false`: faltan bytes.
    fn step(&mut self) -> Res<bool> {
        if self.skip > 0 {
            let n = self.skip.min(self.avail().len() as u64);
            self.consume(n as usize);
            self.skip -= n;
            return Ok(self.skip == 0);
        }
        if let Some(c) = self.cluster
            && c.end.is_some_and(|e| self.pos >= e)
        {
            self.cluster = None;
            self.out.push_back(Item::ClusterEnd);
            return Ok(true);
        }
        let Some(h) = parse_header(self.avail()) else {
            if self.avail().len() >= MAX_ELEMENT_HEADER || self.avail().first() == Some(&0) {
                return Err(Error::Invalid("cabecera de elemento"));
            }
            return Ok(false);
        };
        let head = h.len as usize;
        if let Some(c) = self.cluster {
            // Un cluster de tamano desconocido acaba donde empieza algo de nivel superior.
            if c.end.is_none() && (TOP_LEVEL.contains(&h.id) || h.id == ID_EBML) {
                self.cluster = None;
                self.out.push_back(Item::ClusterEnd);
                return Ok(true);
            }
            let size = h.size.ok_or(Error::Unsupported("elemento de tamano desconocido en un cluster"))?;
            if let Some(end) = c.end
                && self.pos.saturating_add(h.len).saturating_add(size) > end
            {
                return Err(Error::Invalid("elemento que sale de su cluster"));
            }
            let max = match h.id {
                ID_TIMESTAMP => 8,
                ID_SIMPLE_BLOCK => MAX_BLOCK,
                ID_BLOCK_GROUP => MAX_BLOCK_GROUP,
                _ => return self.skip_element(head, size),
            };
            let Some(body) = self.body(head, size, max)? else { return Ok(false) };
            let mut frames = VecDeque::new();
            let init = self.init.as_ref().ok_or(Error::Invalid("cluster sin inicializacion"))?;
            match h.id {
                ID_TIMESTAMP => {
                    let ts = uint(&body)?;
                    if let Some(c) = &mut self.cluster {
                        c.timestamp = Some(ts);
                    }
                    let time_ns = i64::try_from(ts.saturating_mul(init.timestamp_scale)).unwrap_or(i64::MAX);
                    self.out.push_back(Item::Cluster { time_ns });
                }
                _ => {
                    let ts = c.timestamp.ok_or(Error::Invalid("bloque antes del Timestamp de su cluster"))?;
                    let found = if h.id == ID_SIMPLE_BLOCK {
                        Some((&body[..], true, BlockMeta { duration: None, keyframe: None, discard_padding: 0 }))
                    } else {
                        block_group(&body)?.map(|(b, m)| (b, false, m))
                    };
                    if let Some((b, simple, meta)) = found {
                        // Como Chrome: un bloque de una pista que la inicializacion no declaro
                        // es un error.
                        let (track, _) = read_size(b).ok_or(Error::Truncated)?;
                        if !init.tracks.iter().any(|t| Some(t.number) == track) {
                            return Err(Error::Invalid("bloque de una pista sin declarar"));
                        }
                        block_frames(b, simple, meta, &init.tracks, ts, init.timestamp_scale, &mut frames)?;
                    }
                }
            }
            self.out.extend(frames.into_iter().map(Item::Frame));
            return Ok(true);
        }
        match (self.level, h.id) {
            (_, ID_EBML) => {
                let size = h.size.ok_or(Error::Invalid("cabecera EBML de tamano desconocido"))?;
                let Some(body) = self.body(head, size, MAX_EBML_HEADER)? else { return Ok(false) };
                check_ebml(&body)?;
                self.level = Level::Ebml;
                (self.scale, self.duration) = (1_000_000, None);
            }
            (Level::Start, _) => return Err(Error::Invalid("no empieza por EBML")),
            (Level::Ebml, ID_SEGMENT) => {
                // Se entra sin esperar a su final: su tamano (si lo tiene) no cambia nada.
                self.consume(head);
                self.level = Level::Segment;
            }
            (Level::Ebml, ID_VOID | ID_CRC32) => return self.skip_element(head, h.size.ok_or(Error::Invalid("elemento sin tamano antes del segmento"))?),
            (Level::Ebml, _) => return Err(Error::Invalid("elemento antes del segmento")),
            (Level::Segment, ID_CLUSTER) => {
                if self.init.is_none() {
                    return Err(Error::Invalid("cluster sin inicializacion"));
                }
                self.consume(head);
                self.cluster = Some(Cluster { timestamp: None, end: h.size.map(|s| self.pos.saturating_add(s)) });
            }
            (Level::Segment, ID_INFO) => {
                let size = h.size.ok_or(Error::Unsupported("Info de tamano desconocido"))?;
                let Some(body) = self.body(head, size, MAX_HEADER_ELEMENT)? else { return Ok(false) };
                parse_info(&body, &mut self.scale, &mut self.duration)?;
                if !(1..=1_000_000_000).contains(&self.scale) {
                    return Err(Error::Invalid("TimestampScale"));
                }
            }
            (Level::Segment, ID_TRACKS) => {
                let size = h.size.ok_or(Error::Unsupported("Tracks de tamano desconocido"))?;
                let Some(body) = self.body(head, size, MAX_HEADER_ELEMENT)? else { return Ok(false) };
                let init = self.parse_init(&body)?;
                self.init = Some(init.clone());
                self.out.push_back(Item::Init(init));
            }
            (Level::Segment, ID_SEGMENT) => return Err(Error::Invalid("Segment dentro de un Segment")),
            // Como Chrome: lo que no cambia la reproduccion se salta; un ID desconocido es un error.
            (Level::Segment, id) if SKIPPED.contains(&id) => {
                return self.skip_element(head, h.size.ok_or(Error::Unsupported("elemento de tamano desconocido"))?);
            }
            (Level::Segment, _) => return Err(Error::Invalid("elemento desconocido en el segmento")),
        }
        Ok(true)
    }

    /// Cuerpo de un elemento que se lee entero, si ya llego (y entonces se consume).
    fn body(&mut self, head: usize, size: u64, max: u64) -> Res<Option<Vec<u8>>> {
        if size > max {
            return Err(Error::Unsupported("elemento demasiado grande"));
        }
        let total = head + size as usize;
        if self.avail().len() < total {
            return Ok(None);
        }
        let body = self.avail()[head..total].to_vec();
        self.consume(total);
        Ok(Some(body))
    }

    /// Salta un elemento entero segun vaya llegando, sin guardarlo.
    fn skip_element(&mut self, head: usize, size: u64) -> Res<bool> {
        self.consume(head);
        self.skip = size;
        Ok(true)
    }

    fn parse_init(&self, body: &[u8]) -> Res<Init> {
        let mut tracks = Vec::new();
        parse_tracks(body, &mut tracks)?;
        if tracks.is_empty() {
            return Err(Error::Invalid("sin pistas"));
        }
        // MSE no se finge: una pista de audio o video que no se sabe decodificar es un error.
        for t in &tracks {
            let known = match t.kind {
                TrackKind::Video => matches!(t.codec, Codec::Vp8 | Codec::Vp9 | Codec::Av1),
                TrackKind::Audio => matches!(t.codec, Codec::Opus | Codec::Vorbis),
                TrackKind::Other => true,
            };
            if !known {
                return Err(Error::Unsupported("codec"));
            }
            if t.encoded {
                return Err(Error::Unsupported("pista cifrada o comprimida"));
            }
        }
        let duration_ns = self.duration.filter(|v| v.is_finite() && *v > 0.0).map(|v| (v * self.scale as f64).min(9.0e18) as u64);
        Ok(Init { tracks, timestamp_scale: self.scale, duration_ns })
    }
}

#[cfg(test)]
mod tests;
