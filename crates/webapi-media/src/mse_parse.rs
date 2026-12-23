//! Lo que entra por un `SourceBuffer`, sea MP4 fragmentado ([`rsm_media::fmp4`]), WebM
//! ([`rsm_media::webm::stream`]) o MP3 y AAC sueltos ([`rsm_media::mpeg`]), en una sola forma:
//! segmentos de inicializacion con sus pistas y muestras con tiempos en la escala de su pista.
//! En MP3 y AAC sueltos no hay marcas de tiempo: las muestras salen con 0 y las pone quien las
//! recibe, una detras de otra.
//!
//! WebM no dice la duracion de cada bloque (`SimpleBlock`): como Chrome, la de una muestra es la
//! distancia a la siguiente de su pista, y la ultima de un cluster espera a que este acabe y se
//! estima con la mayor vista en la pista (o, sin ninguna, 63 ms en video y 23 ms en audio).

use rsm_media::fmp4;
use rsm_media::mpeg;
use rsm_media::webm::stream as webm;
use rsm_media::webm::{Codec as WebmCodec, TrackKind};
use rsm_webapi_host::host::MseCodec;

/// Escala de tiempo de MP3 y AAC sueltos: la menor en la que una muestra de cualquiera de sus
/// frecuencias dura un numero entero.
const MPEG_TIMESCALE: u32 = 28_224_000;
/// Escala de tiempo de las pistas de WebM: nanosegundos.
const WEBM_TIMESCALE: u32 = 1_000_000_000;
/// Duracion que se supone sin otra informacion, como Chrome (`kDefault*BufferDurationInMs`).
const DEFAULT_VIDEO_NS: i64 = 63_000_000;
const DEFAULT_AUDIO_NS: i64 = 23_000_000;
/// Muestras por segmento de medios que se entregan de una vez.
const BATCH: usize = 512;

/// Una pista de un segmento de inicializacion.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TrackDesc {
    /// Numero en el archivo.
    pub id: u32,
    pub video: bool,
    pub codec: MseCodec,
    /// Ancho y alto, o frecuencia y canales.
    pub a: u32,
    pub b: u32,
    pub config: Vec<u8>,
    /// Proporcion de los pixeles (video) segun el contenedor.
    pub par: (u32, u32),
    pub timescale: u32,
    pub language: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InitDesc {
    pub tracks: Vec<TrackDesc>,
    pub duration: Option<f64>,
}

pub(crate) enum Parsed {
    Init(InitDesc),
    /// Muestras; `offset` y `size` situan sus bytes en `data`.
    Media {
        frames: Vec<fmp4::Frame>,
        data: Vec<u8>,
    },
}

/// Contenedor de un tipo MIME que MSE admite aqui.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Mp4,
    WebM,
    /// `audio/mpeg`: tramas de capa III sueltas.
    Mp3,
    /// `audio/aac`: tramas ADTS sueltas.
    Adts,
}

impl Kind {
    pub fn of(mime: &str) -> Kind {
        match rsm_media::mime::essence(mime).as_str() {
            "audio/mpeg" => Kind::Mp3,
            "audio/aac" => Kind::Adts,
            e if e.ends_with("/webm") => Kind::WebM,
            _ => Kind::Mp4,
        }
    }

    /// El formato no lleva marcas de tiempo (la marca `generate timestamps` del registro de
    /// formatos de MSE): las muestras van una detras de otra, en modo `sequence`.
    pub fn generates_timestamps(self) -> bool {
        matches!(self, Kind::Mp3 | Kind::Adts)
    }
}

struct Held {
    track: u64,
    frame: rsm_media::webm::Frame,
}

/// El estado de WebM entre anadidos: la ultima muestra de cada pista (sin duracion aun) y la
/// mayor duracion vista en cada una.
#[derive(Default)]
struct WebmState {
    parser: webm::Parser,
    held: Vec<Held>,
    longest: Vec<(u64, i64)>,
    /// Pistas del ultimo segmento de inicializacion: numero, si es video y si es Opus.
    tracks: Vec<(u64, bool, bool)>,
    /// Segmento de inicializacion que llego detras de muestras aun sin entregar.
    init: Option<InitDesc>,
}

enum Inner {
    Mp4 {
        parser: fmp4::Parser,
        init: Option<fmp4::Init>,
    },
    WebM(Box<WebmState>),
    /// `init`: el formato que llego detras de muestras aun sin entregar.
    Mpeg {
        stream: mpeg::Stream,
        init: Option<InitDesc>,
    },
}

pub(crate) struct StreamParser {
    inner: Inner,
}

impl StreamParser {
    pub fn new(kind: Kind) -> StreamParser {
        let inner = match kind {
            Kind::Mp4 => Inner::Mp4 { parser: fmp4::Parser::default(), init: None },
            Kind::WebM => Inner::WebM(Box::default()),
            Kind::Mp3 => Inner::Mpeg { stream: mpeg::Stream::new(mpeg::Kind::Mp3), init: None },
            Kind::Adts => Inner::Mpeg { stream: mpeg::Stream::new(mpeg::Kind::Adts), init: None },
        };
        StreamParser { inner }
    }

    pub fn kind(&self) -> Kind {
        match self.inner {
            Inner::Mp4 { .. } => Kind::Mp4,
            Inner::WebM(_) => Kind::WebM,
            Inner::Mpeg { ref stream, .. } if stream.kind() == mpeg::Kind::Mp3 => Kind::Mp3,
            Inner::Mpeg { .. } => Kind::Adts,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        match &mut self.inner {
            Inner::Mp4 { parser, .. } => parser.push(data),
            Inner::WebM(w) => w.parser.push(data),
            Inner::Mpeg { stream, .. } => stream.push(data),
        }
    }

    /// Hay un segmento de medios empezado y sin terminar.
    pub fn in_media_segment(&self) -> bool {
        match &self.inner {
            Inner::Mp4 { parser, .. } => parser.in_media_segment(),
            Inner::WebM(w) => w.parser.in_media_segment(),
            // Cada trama es un segmento entero.
            Inner::Mpeg { stream, .. } => stream.mid_frame(),
        }
    }

    /// Olvida lo que estuviera a medias (`abort()`, un error); los segmentos de inicializacion
    /// ya vistos siguen valiendo.
    pub fn reset(&mut self) {
        match &mut self.inner {
            Inner::Mp4 { parser, .. } => parser.reset(),
            Inner::WebM(w) => {
                w.parser.reset();
                w.held.clear();
            }
            Inner::Mpeg { stream, init } => {
                stream.reset();
                *init = None;
            }
        }
    }

    /// Siguiente segmento de inicializacion o tanda de muestras; `None` si faltan bytes.
    pub fn next(&mut self) -> Result<Option<Parsed>, &'static str> {
        match &mut self.inner {
            Inner::Mp4 { parser, init } => match parser.next(init.as_ref()).map_err(|e| e.message())? {
                None => Ok(None),
                Some(fmp4::Item::Init(i)) => {
                    let desc = from_mp4(&i);
                    *init = Some(i);
                    Ok(Some(Parsed::Init(desc)))
                }
                Some(fmp4::Item::Media { frames, data }) => Ok(Some(Parsed::Media { frames, data })),
            },
            Inner::WebM(w) => w.next(),
            Inner::Mpeg { stream, init } => Ok(mpeg_next(stream, init)),
        }
    }
}

/// Las tramas que haya de MP3 o AAC sueltos (o su formato, cuando empieza o cambia).
fn mpeg_next(stream: &mut mpeg::Stream, init: &mut Option<InitDesc>) -> Option<Parsed> {
    if let Some(i) = init.take() {
        return Some(Parsed::Init(i));
    }
    let codec = if stream.kind() == mpeg::Kind::Mp3 { MseCodec::Mp3 } else { MseCodec::Aac };
    let (mut frames, mut data): (Vec<fmp4::Frame>, Vec<u8>) = (Vec::new(), Vec::new());
    while frames.len() < BATCH {
        let rate = stream.rate();
        match stream.next() {
            None => break,
            Some(mpeg::Item::Format { rate, channels, config }) => {
                let track =
                    TrackDesc { id: 1, video: false, codec, a: rate, b: channels, config, par: (1, 1), timescale: MPEG_TIMESCALE, language: "und".into() };
                let desc = InitDesc { tracks: vec![track], duration: None };
                if frames.is_empty() {
                    return Some(Parsed::Init(desc));
                }
                // Las muestras de antes van primero.
                *init = Some(desc);
                break;
            }
            Some(mpeg::Item::Frame { data: frame, samples }) => {
                let duration = i64::from(samples) * i64::from(MPEG_TIMESCALE / rate.max(1));
                frames.push(fmp4::Frame { track: 1, dts: 0, pts: 0, duration, key: true, offset: data.len(), size: frame.len(), discard: 0 });
                data.extend_from_slice(&frame);
            }
        }
    }
    (!frames.is_empty()).then_some(Parsed::Media { frames, data })
}

fn from_mp4(i: &fmp4::Init) -> InitDesc {
    let tracks = i
        .tracks
        .iter()
        .map(|t| {
            let (video, codec, a, b, config, par) = match &t.codec {
                fmp4::Codec::Avc { config, width, height, par } => (true, MseCodec::H264, *width, *height, config.clone(), *par),
                fmp4::Codec::Hevc { config, width, height, par } => (true, MseCodec::Hevc, *width, *height, config.clone(), *par),
                fmp4::Codec::Aac { config, channels, rate } => (false, MseCodec::Aac, *rate, *channels, config.clone(), (1, 1)),
                fmp4::Codec::Vp9 { width, height, par } => (true, MseCodec::Vp9, *width, *height, Vec::new(), *par),
                fmp4::Codec::Opus { head, channels } => (false, MseCodec::Opus, 48_000, *channels, head.clone(), (1, 1)),
                fmp4::Codec::Flac { info, channels, rate } => (false, MseCodec::Flac, *rate, *channels, info.clone(), (1, 1)),
            };
            TrackDesc { id: t.id, video, codec, a, b, config, par, timescale: t.timescale, language: t.language.clone() }
        })
        .collect();
    InitDesc { tracks, duration: i.duration }
}

/// Pistas de WebM que se reproducen aqui: VP9, Opus y Vorbis. El resto es un error (MSE no se
/// finge).
fn from_webm(i: &webm::Init) -> Result<InitDesc, &'static str> {
    let mut tracks = Vec::new();
    for t in &i.tracks {
        let id = u32::try_from(t.number).map_err(|_| "numero de pista")?;
        let (video, codec, a, b) = match (t.kind, t.codec) {
            (TrackKind::Video, WebmCodec::Vp9) => {
                if t.width == 0 || t.height == 0 {
                    return Err("pista de video sin tamano");
                }
                (true, MseCodec::Vp9, t.width, t.height)
            }
            (TrackKind::Audio, WebmCodec::Opus) => {
                // La cabecera la valida el proceso de medios; aqui, que lo parezca.
                if !t.codec_private.starts_with(b"OpusHead") || t.channels == 0 {
                    return Err("pista Opus sin OpusHead");
                }
                (false, MseCodec::Opus, 48_000, t.channels)
            }
            (TrackKind::Audio, WebmCodec::Vorbis) => {
                // Las cabeceras dicen la frecuencia y los canales de verdad, como en Chrome.
                let head = rsm_media::webm::xiph_headers(&t.codec_private).and_then(|h| {
                    let h = h[0].strip_prefix(b"\x01vorbis")?.get(4..9)?;
                    Some((u32::from_le_bytes(h[1..5].try_into().ok()?), u32::from(h[0])))
                });
                let Some((rate, channels)) = head.filter(|h| h.0 > 0 && h.1 > 0) else {
                    return Err("pista Vorbis sin sus cabeceras");
                };
                (false, MseCodec::Vorbis, rate, channels)
            }
            (TrackKind::Other, _) => continue,
            _ => return Err("codec de WebM no admitido en MediaSource"),
        };
        // `DisplayWidth`/`DisplayHeight` dan la forma con la que se ve (como en Chrome).
        let or = |shown: u32, coded: u32| if shown == 0 { coded } else { shown };
        let par = if video { rsm_media::pixel_aspect_for_display(a, b, or(t.display_width, a), or(t.display_height, b)) } else { (1, 1) };
        tracks.push(TrackDesc { id, video, codec, a, b, config: t.codec_private.clone(), par, timescale: WEBM_TIMESCALE, language: "und".into() });
    }
    if tracks.is_empty() {
        return Err("WebM sin pistas que reproducir");
    }
    Ok(InitDesc { tracks, duration: i.duration_ns.map(|d| d as f64 / 1e9) })
}

impl WebmState {
    fn next(&mut self) -> Result<Option<Parsed>, &'static str> {
        if let Some(i) = self.init.take() {
            return Ok(Some(Parsed::Init(i)));
        }
        let mut out: Vec<rsm_media::webm::Frame> = Vec::new();
        loop {
            if out.len() >= BATCH {
                break;
            }
            match self.parser.next().map_err(|e| webm_message(&e))? {
                None => break,
                Some(webm::Item::Init(i)) => {
                    let desc = from_webm(&i)?;
                    // Lo retenido era del segmento anterior: sale con su duracion estimada.
                    self.flush_held(&mut out);
                    self.tracks = i.tracks.iter().map(|t| (t.number, t.kind == TrackKind::Video, t.codec == WebmCodec::Opus)).collect();
                    // Solo las pistas de este segmento: con segmentos que cambian de numero de
                    // pista la lista no crece (ni buscar en ella).
                    let tracks = &self.tracks;
                    self.longest.retain(|l| tracks.iter().any(|t| t.0 == l.0));
                    if out.is_empty() {
                        return Ok(Some(Parsed::Init(desc)));
                    }
                    // Las muestras de antes van primero.
                    self.init = Some(desc);
                    break;
                }
                Some(webm::Item::Cluster { .. }) => {}
                Some(webm::Item::ClusterEnd) => self.flush_held(&mut out),
                Some(webm::Item::Frame(f)) => self.frame(f, &mut out),
            }
        }
        if out.is_empty() {
            return Ok(None);
        }
        let mut data = Vec::with_capacity(out.iter().map(|f| f.data.len()).sum());
        let mut frames = Vec::with_capacity(out.len());
        for f in out {
            let time = f.time_ns;
            frames.push(fmp4::Frame {
                track: f.track as u32,
                dts: time,
                pts: time,
                duration: f.duration_ns.map_or(0, |d| i64::try_from(d).unwrap_or(i64::MAX)),
                key: f.keyframe,
                offset: data.len(),
                size: f.data.len(),
                // Solo lo que sobra al final (positivo), como Chrome.
                discard: f.discard_padding_ns.max(0),
            });
            data.extend_from_slice(&f.data);
        }
        Ok(Some(Parsed::Media { frames, data }))
    }

    fn is_video(&self, track: u64) -> Option<bool> {
        self.tracks.iter().find(|t| t.0 == track).map(|t| t.1)
    }

    fn note(&mut self, track: u64, d: i64) {
        match self.longest.iter_mut().find(|l| l.0 == track) {
            Some(l) => l.1 = l.1.max(d),
            None => self.longest.push((track, d)),
        }
    }

    /// Una muestra: si no trae duracion, espera a la siguiente de su pista. Opus la dice en el
    /// propio paquete, y como Chrome se usa esa.
    fn frame(&mut self, mut f: rsm_media::webm::Frame, out: &mut Vec<rsm_media::webm::Frame>) {
        let track = f.track;
        if self.is_video(track).is_none() || u32::try_from(track).is_err() {
            return;
        }
        if f.duration_ns.is_none_or(|d| d == 0) && self.tracks.iter().any(|t| t.0 == track && t.2) {
            f.duration_ns = rsm_media::webm::opus_packet_duration_ns(&f.data);
        }
        if let Some(i) = self.held.iter().position(|h| h.track == track) {
            let mut prev = self.held.swap_remove(i).frame;
            let gap = f.time_ns.saturating_sub(prev.time_ns);
            if gap > 0 {
                prev.duration_ns = Some(gap as u64);
                self.note(track, gap);
            }
            out.push(prev);
        }
        match f.duration_ns {
            Some(d) if d > 0 => {
                self.note(track, i64::try_from(d).unwrap_or(i64::MAX));
                out.push(f);
            }
            _ => self.held.push(Held { track, frame: f }),
        }
    }

    /// Fin de cluster: lo retenido sale con la duracion estimada.
    fn flush_held(&mut self, out: &mut Vec<rsm_media::webm::Frame>) {
        for h in std::mem::take(&mut self.held) {
            let mut f = h.frame;
            if f.duration_ns.is_none_or(|d| d == 0) {
                let seen = self.longest.iter().find(|l| l.0 == h.track).map(|l| l.1);
                let fallback = if self.is_video(h.track) == Some(true) { DEFAULT_VIDEO_NS } else { DEFAULT_AUDIO_NS };
                f.duration_ns = Some(seen.unwrap_or(fallback) as u64);
            }
            out.push(f);
        }
        out.sort_by_key(|f| f.time_ns);
    }
}

fn webm_message(e: &rsm_media::webm::Error) -> &'static str {
    match e {
        rsm_media::webm::Error::Invalid(m) | rsm_media::webm::Error::Unsupported(m) => m,
        rsm_media::webm::Error::Truncated => "WebM truncado",
        rsm_media::webm::Error::Io(_) => "lectura",
    }
}

#[cfg(test)]
mod tests;
