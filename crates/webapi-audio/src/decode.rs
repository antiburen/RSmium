//! `decodeAudioData` de audio comprimido, por pasos: contenedor (WebM/Matroska, Ogg, MP3, FLAC,
//! MP4 o ADTS) y codec (Opus, Vorbis, MP3, FLAC o AAC-LC), con decodificadores propios.
//!
//! Como Chrome: se decodifica la primera pista de audio; se quitan las muestras de relleno del
//! principio (`CodecDelay` de WebM, `pre-skip` de `OpusHead`, LAME o `iTunSMPB` en MP3) y del
//! final (`DiscardPadding` de WebM, posicion de granulo de la pagina final de Ogg, LAME o
//! `iTunSMPB`); un paquete de Opus que no se puede decodificar acaba la decodificacion con lo que
//! haya (sin nada, es un error), y una trama de MP3 rota se salta. En Vorbis, un paquete que no se
//! puede decodificar se salta; en Ogg se quita del principio lo que diga la primera posicion de
//! granulo y del final lo que diga la ultima, y en WebM `CodecDelay` y `DiscardPadding`, a la
//! frecuencia del flujo. En FLAC no se recorta nada (ni
//! con el total de `STREAMINFO` ni con la posicion de granulo); en un archivo `.flac` una trama
//! rota se salta buscando la siguiente cabecera, y en Ogg y WebM, donde cada paquete es una trama,
//! un CRC-16 que no cuadra no impide usarla. Lo decodificado crece solo dentro del margen de
//! memoria que da quien llama, y cada paso hace un trabajo acotado.
//!
//! Lo decodificado va directamente a los bytes de los canales de la `AudioBuffer` (`f32` little
//! endian), reservados de una vez con la longitud que diga el contenedor; con otra frecuencia, se
//! remuestrea mientras llega y de la entrada solo se guarda lo que aun mira el nucleo.
use rsm_codecs::aac;
use rsm_codecs::flac::{self, StreamInfo};
use rsm_codecs::mp3;
use rsm_codecs::opus::{self, Head, MultiDecoder};
use rsm_codecs::vorbis;
use rsm_media::{adts, mp3 as mp3_file, mp4, ogg, webm};
#[cfg(test)]
use rsm_webaudio::AudioData;
use rsm_webaudio::Resampler;

/// Los bytes del archivo como fuente del demultiplexor WebM.
struct Mem<'a>(&'a [u8]);

impl webm::Source for Mem<'_> {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        webm::Source::read_at(self.0, pos, buf)
    }
}

/// El decodificador propio de AAC-LC. Apagado, un AAC da `EncodingError`.
pub const OWN_AAC: bool = true;
/// Trabajo de cada muestra de cada canal de AAC (como en MP3).
const AAC_SAMPLE_WORK: usize = 2;
/// Muestras de retraso o relleno de `iTunSMPB` que se creen en AAC (Chrome ignora de 16 384 en
/// adelante).
const MAX_AAC_PRIMING: u64 = 16_384;
/// Frecuencia de salida de Opus.
pub const OPUS_RATE: f32 = 48_000.0;
/// Tramas que se reservan de una vez al empezar (un segundo de Opus).
const FIRST_FRAMES: usize = 48_000;
/// Memoria de un decodificador de `head` recien empezado: el estado de cada flujo y las muestras
/// de un paquete.
fn start_cost(head: &Head) -> usize {
    opus::MAX_PACKET_SAMPLES * head.channels * 4 + MultiDecoder::bytes_for(head)
}

/// Orden de canales de la familia 1 de Opus (el de Vorbis) al de WAV, que es el de Web Audio
/// (L, R, C, LFE, traseros, laterales): `ORDER[n][i]` es el canal de Opus que va en el `i`.
const ORDER: [&[usize]; 9] =
    [&[], &[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 5, 3, 4], &[0, 2, 1, 7, 5, 6, 3, 4]];

/// Lo que da un paso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    More,
    Done,
    /// No se puede decodificar (o no cabe en la memoria).
    Failed,
}

/// Memoria de un decodificador de MP3: su estado (deposito de bits, lineas, solapamiento y
/// sintesis de dos canales) con margen, y las muestras de una trama.
const MP3_COST: usize = (32 << 10) + mp3::MAX_FRAME_SAMPLES * 2 * 4;
/// Trabajo de cada muestra de cada canal de MP3 (unas 75 ns, como dos de Opus).
const MP3_SAMPLE_WORK: usize = 2;
/// Bloques de metadatos de FLAC que se recorren como mucho.
const MAX_FLAC_BLOCKS: usize = 1024;
/// Bytes que se buscan como minimo en un paso al resincronizar un archivo FLAC.
const MIN_SCAN: usize = 4096;
/// Memoria del estado de un decodificador de FLAC aparte de sus muestras.
const FLAC_STATE: usize = 1 << 10;
/// Memoria de un decodificador de Vorbis aparte de sus bloques y su configuracion (sus muestras se
/// pasan a la salida desde el decodificador, sin copia intermedia).
const VORBIS_FIXED: usize = 4 << 10;
/// Bytes de configuracion de Vorbis que se crean por unidad de trabajo.
const SETUP_BYTES_PER_UNIT: usize = 16;
/// Productos del remuestreo por unidad de trabajo (los mismos que en un paso de `decodestep`).
const TAPS_PER_WORK: usize = crate::audio::DECODE_STEP_WORK / crate::audio::DECODE_PACKET_WORK;
/// Tramas que se creen del contenedor como mucho por byte del archivo (Opus a 6 kb/s da unas 64): una
/// longitud mayor no se reserva entera.
const MAX_HINT_FRAMES_PER_BYTE: u64 = 256;
/// Lo mismo con AAC, en muestras (tramas por canales): 32 tramas en estereo. Un archivo real no
/// llega a 10, y el silencio, que comprime mas, crece a pasos.
const AAC_HINT_SAMPLES_PER_BYTE: u64 = 64;
/// Bytes que se miran al final de un Ogg para ver su ultima posicion de granulo (una pagina).
const OGG_TAIL: usize = 1 << 16;

/// Lo decodificado, a la frecuencia de salida: las muestras de cada canal en `f32` little endian,
/// que pasan tal cual a los `Float32Array` de la `AudioBuffer`. Con otra frecuencia se remuestrea
/// mientras llega: de la entrada solo queda lo que aun mira alguna trama de salida.
#[derive(Default)]
struct Output {
    chans: Vec<Vec<u8>>,
    /// Tramas de salida que dice el contenedor (acotadas), para reservarlas de una vez.
    hint: Option<usize>,
    rs: Option<Stream>,
}

/// Remuestreo mientras llega la entrada.
struct Stream {
    r: Resampler,
    /// Entrada desde la trama `start`, por canal.
    win: Vec<Vec<f32>>,
    start: usize,
    /// Tramas de entrada recibidas.
    fed: usize,
    /// Ya no llega mas: la longitud es `fed`.
    ended: bool,
}

impl Output {
    /// `n` canales a `rate` Hz; remuestreados a `to` si es otra frecuencia valida.
    fn new(n: usize, rate: f32, to: Option<f32>) -> Output {
        let rs = to.filter(|&t| t.is_finite() && t > 0.0 && t != rate).and_then(|t| Resampler::streaming(rate, t)).map(|r| Stream {
            r,
            win: vec![Vec::new(); n],
            start: 0,
            fed: 0,
            ended: false,
        });
        Output { chans: vec![Vec::new(); n], hint: None, rs }
    }

    fn channels(&self) -> usize {
        self.chans.len()
    }

    fn frames_out(&self) -> usize {
        self.chans.first().map_or(0, |c| c.len() / 4)
    }

    /// Tramas de entrada que quedan (tras las quitadas).
    fn frames_in(&self) -> usize {
        self.rs.as_ref().map_or_else(|| self.frames_out(), |s| s.fed)
    }

    /// Lo que dice el contenedor: `frames` tramas de entrada, como mucho `cap` de salida (ya
    /// remuestreadas: subir de frecuencia multiplica). Solo para reservar.
    fn set_hint(&mut self, frames: u64, cap: u64) {
        let frames = usize::try_from(frames.min(cap)).unwrap_or(usize::MAX);
        let out = self.rs.as_ref().map_or(frames, |s| s.r.ended(frames).out_len());
        self.hint = Some(out.min(usize::try_from(cap).unwrap_or(usize::MAX)));
    }

    /// Sitio para `add` tramas de salida mas; false si no caben en `room`.
    fn reserve(&mut self, add: usize, room: &mut usize) -> bool {
        let ch = self.chans.len();
        let len = self.frames_out();
        let need = len.saturating_add(add);
        let cap = self.chans.first().map_or(0, |c| c.capacity() / 4);
        if need <= cap {
            return true;
        }
        let cost = |c: usize| (c - cap).saturating_mul(4 * ch);
        if cost(need) > *room {
            return false;
        }
        // Lo que diga el contenedor, de una vez; sin eso (o si no basta), se dobla. Si eso no
        // cabe, la mitad del margen que quede (o lo justo, si es mas): crecer paquete a paquete
        // copiaria la salida entera en cada uno.
        let grown = match self.hint {
            Some(h) if need <= h => h,
            Some(_) => need.max(cap + cap / 4),
            None => need.max(cap.saturating_mul(2)).max(FIRST_FRAMES),
        };
        let target = if cost(grown) <= *room { grown } else { need.max(cap + *room / (4 * ch.max(1)) / 2) };
        *room -= cost(target);
        for c in &mut self.chans {
            c.reserve_exact(target * 4 - c.len());
        }
        true
    }

    /// Anade `n` tramas de entrada: `sample(c, i)` es la `i` del canal `c`. False si no caben.
    fn push(&mut self, n: usize, sample: impl Fn(usize, usize) -> f32, room: &mut usize) -> bool {
        if !self.make_room(n, room) {
            return false;
        }
        if let Some(s) = &mut self.rs {
            for (c, w) in s.win.iter_mut().enumerate() {
                w.extend((0..n).map(|i| sample(c, i)));
            }
            s.fed += n;
            return true;
        }
        for (c, o) in self.chans.iter_mut().enumerate() {
            let start = o.len();
            o.resize(start + n * 4, 0);
            for (i, d) in o[start..].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *d = sample(c, i).to_le_bytes();
            }
        }
        true
    }

    /// Como `push`, con las `n` tramas de cada canal seguidas: `chan(c)` (de al menos `n`).
    fn push_slices<'a>(&mut self, n: usize, chan: impl Fn(usize) -> &'a [f32], room: &mut usize) -> bool {
        if !self.make_room(n, room) {
            return false;
        }
        if let Some(s) = &mut self.rs {
            for (c, w) in s.win.iter_mut().enumerate() {
                w.extend_from_slice(&chan(c)[..n]);
            }
            s.fed += n;
            return true;
        }
        for (c, o) in self.chans.iter_mut().enumerate() {
            let start = o.len();
            o.resize(start + n * 4, 0);
            for (d, x) in o[start..].as_chunks_mut::<4>().0.iter_mut().zip(&chan(c)[..n]) {
                *d = x.to_le_bytes();
            }
        }
        true
    }

    /// Sitio para `n` tramas de entrada mas (en la ventana del remuestreo o en la salida); false
    /// si no cabe en `room`.
    fn make_room(&mut self, n: usize, room: &mut usize) -> bool {
        let ch = self.chans.len();
        let Some(s) = &mut self.rs else { return self.reserve(n, room) };
        let len = s.win.first().map_or(0, Vec::len);
        let cap = s.win.first().map_or(0, Vec::capacity);
        let need = len + n;
        if need > cap {
            let target = need.max(cap * 2).max(4096);
            let cost = (target - cap).saturating_mul(4 * ch);
            if cost > *room {
                return false;
            }
            *room -= cost;
            for w in &mut s.win {
                w.reserve_exact(target - w.len());
            }
        }
        true
    }

    /// Quita las primeras `n` tramas de entrada (con remuestreo, solo antes de calcular nada).
    fn drain_front(&mut self, n: usize) {
        match &mut self.rs {
            Some(s) => {
                let n = n.min(s.fed - s.start);
                for w in &mut s.win {
                    w.drain(..n);
                }
                s.fed -= n;
            }
            None => {
                let n = n.min(self.frames_out()) * 4;
                for c in &mut self.chans {
                    c.drain(..n);
                }
            }
        }
    }

    /// Deja `to` tramas de entrada (con remuestreo, de las que aun no mira nada calculado).
    fn truncate(&mut self, to: usize) {
        match &mut self.rs {
            Some(s) if to < s.fed => {
                let keep = to.max(s.start) - s.start;
                for w in &mut s.win {
                    w.truncate(keep);
                }
                s.fed = to.max(s.start);
            }
            Some(_) => {}
            None => {
                for c in &mut self.chans {
                    c.truncate(to.saturating_mul(4));
                }
            }
        }
    }

    /// El remuestreo que vale ahora (con la longitud, al acabar).
    fn resampler(s: &Stream) -> Resampler {
        if s.ended { s.r.ended(s.fed) } else { s.r.clone() }
    }

    /// Si hay tramas de salida que ya se pueden calcular: las que solo miran las `limit` primeras
    /// tramas de entrada (las que ya no se pueden quitar), o todas al acabar.
    fn pending(&self, limit: usize) -> bool {
        let Some(s) = &self.rs else { return false };
        let j = self.frames_out();
        if s.ended { j < Self::resampler(s).out_len() } else { s.r.span(j).1 < limit.min(s.fed) }
    }

    /// Calcula tramas de salida (como en `pending`) por unas `work` unidades: el trabajo que hizo,
    /// o None si no caben en `room`.
    fn emit(&mut self, limit: usize, work: usize, room: &mut usize) -> Option<usize> {
        let Some(s) = &self.rs else { return Some(0) };
        let r = Self::resampler(s);
        let ch = self.chans.len();
        let per = (r.taps() * ch).max(1);
        let most = (work.saturating_mul(TAPS_PER_WORK) / per).max(1);
        let first = self.frames_out();
        let mut j = first;
        if s.ended {
            j = r.out_len().min(first.saturating_add(most));
        } else {
            let limit = limit.min(s.fed);
            while j - first < most && r.span(j).1 < limit {
                j += 1;
            }
        }
        let n = j - first;
        if !self.reserve(n, room) {
            return None;
        }
        let Some(s) = &mut self.rs else { return Some(0) };
        let mut tmp = vec![0.0f32; n];
        for (w, o) in s.win.iter().zip(&mut self.chans) {
            r.fill_from(w, s.start, first, &mut tmp);
            for v in &tmp {
                o.extend_from_slice(&v.to_le_bytes());
            }
        }
        // Lo que ya no mira ninguna trama por calcular.
        let from = r.span(j).0.min(s.fed).max(s.start);
        for w in &mut s.win {
            w.drain(..from - s.start);
        }
        s.start = from;
        Some((n * per).div_ceil(TAPS_PER_WORK).max(1))
    }

    /// Ya no llega mas entrada.
    fn end(&mut self) {
        if let Some(s) = &mut self.rs {
            s.ended = true;
        }
    }

    fn bytes(&self) -> usize {
        // La ventana y los nucleos del remuestreo.
        let win = self.rs.as_ref().map_or(0, |s| s.win.iter().map(Vec::capacity).sum::<usize>() * 4 + s.r.bytes());
        self.chans.iter().map(Vec::capacity).sum::<usize>() + win
    }
}

/// Lo decodificado, ya a la frecuencia de salida.
pub struct Decoded {
    pub rate: f32,
    pub frames: usize,
    /// Muestras `f32` little endian de cada canal.
    pub channels: Vec<Vec<u8>>,
}

impl Decoded {
    pub fn bytes(&self) -> usize {
        self.channels.iter().map(Vec::capacity).sum()
    }
}

/// Posicion de granulo de la ultima pagina de un Ogg, si se ve en sus ultimos `OGG_TAIL` bytes
/// (solo para reservar: puede ser de otro flujo, o mentira).
fn last_granule(b: &[u8]) -> Option<u64> {
    let tail = &b[b.len().saturating_sub(OGG_TAIL)..];
    let mut i = tail.len().checked_sub(27)?;
    loop {
        if tail[i..].starts_with(b"OggS") && tail[i + 4] == 0 {
            let g = i64::from_le_bytes(tail[i + 6..i + 14].try_into().ok()?);
            // -1: ningun paquete acaba en la pagina.
            if let Ok(g) = u64::try_from(g) {
                return Some(g);
            }
        }
        i = i.checked_sub(1)?;
    }
}

enum Container {
    WebM {
        demux: webm::Demuxer,
        track: u64,
    },
    /// `last`: la posicion de granulo de la ultima pagina, si se ve.
    Ogg {
        reader: ogg::Reader,
        headers: usize,
        last: Option<u64>,
    },
    /// `keep`: muestras que se quedan (tras las quitadas al principio), si se sabe; `end_trim`:
    /// las que se quitan al final.
    Mp3 {
        demux: mp3_file::Demuxer,
        keep: Option<u64>,
        end_trim: u64,
    },
    /// Archivo `.flac`: posicion de la siguiente trama.
    Flac {
        pos: usize,
    },
    /// MP4 con Opus: `keep`, las muestras que deja la lista de edicion (tras el pre-skip);
    /// `expect`, las que se esperan (para reservar).
    Mp4 {
        demux: mp4::Demuxer,
        keep: Option<u64>,
        expect: u64,
    },
    /// AAC en MP4 o ADTS: `keep`, las muestras que se quedan tras las quitadas al principio, si
    /// algo las limita.
    Aac {
        source: AacSource,
        keep: Option<u64>,
    },
}

/// De donde salen las tramas de AAC.
enum AacSource {
    Mp4(Box<mp4::Demuxer>),
    Adts(adts::Demuxer),
}

enum Codec {
    Opus(MultiDecoder),
    Vorbis(Box<vorbis::Decoder>),
    Mp3(Box<mp3::Decoder>),
    Aac(Box<aac::Decoder>),
    /// `scale`: de enteros a [-1, 1], para los negativos y para los positivos.
    Flac {
        dec: Box<flac::Decoder>,
        scale: [f64; 2],
    },
}

/// Un decodificador que se crea en el primer paso, donde se cuenta su memoria.
enum Pending {
    /// Con las muestras que quitar al principio.
    Opus(Head, u64),
    /// Canales, frecuencia y muestras que quitar al principio.
    Mp3(usize, f32, u64),
    Flac(StreamInfo),
    /// Configuracion y muestras que quitar al principio. En ADTS con la disposicion en un PCE, la
    /// primera trama.
    Aac(aac::Config, u64, Option<std::ops::Range<usize>>),
    /// Las tres cabeceras (de `CodecPrivate`) y `CodecDelay` y la escala de tiempo de WebM.
    Vorbis(Box<[Vec<u8>; 3]>, u64),
}

/// Memoria de un decodificador de FLAC recien empezado.
/// De muestras de FLAC a `[-1, 1]` como Chrome: hasta 16 bits se llevan a 16 y, como en un WAV,
/// los negativos van entre 32 768 y los positivos entre 32 767 (el mayor da 1 exacto); con mas, entre
/// `2^(bits - 1)` los dos (en `f32` no se distingue de hacerlo como en 32 bits). Multiplicar por el
/// inverso en `f64` da el mismo `f32` que dividir: el cociente no puede caer tan cerca de un punto
/// medio entre dos `f32`.
fn flac_scale(bits: u32) -> [f64; 2] {
    if bits <= 16 {
        let up = f64::from(1u32 << (16 - bits));
        [up / 32_768.0, up / 32_767.0]
    } else {
        let s = 1.0 / (1u64 << (bits - 1)) as f64;
        [s, s]
    }
}

fn flac_cost(info: &StreamInfo) -> usize {
    flac::Decoder::bytes_for(info) + FLAC_STATE
}

/// `STREAMINFO` y fin de los metadatos de un flujo FLAC que empieza (`fLaC`) en `b`.
fn flac_stream(b: &[u8]) -> Option<(StreamInfo, usize)> {
    let (info, len) = flac::parse_metadata(b.strip_prefix(b"fLaC")?, MAX_FLAC_BLOCKS)?;
    Some((info, len + 4))
}

/// `STREAMINFO` del primer paquete de FLAC en Ogg, desde `fLaC`.
fn flac_first(b: &[u8]) -> Option<StreamInfo> {
    let b = b.strip_prefix(b"fLaC")?;
    // Un bloque `STREAMINFO` de 34 bytes.
    if b.get(..4)? != [b[0] & 0x80, 0, 0, 34] {
        return None;
    }
    StreamInfo::parse(&b[4..])
}

/// Bytes de una etiqueta ID3v2 al principio de `b` (0 si no hay).
fn id3_len(b: &[u8]) -> usize {
    match b.get(..10) {
        Some(h) if h.starts_with(b"ID3") && h[6..10].iter().all(|&x| x < 0x80) => {
            let size = h[6..10].iter().fold(0usize, |a, &x| (a << 7) | usize::from(x));
            // Con pie, 10 bytes mas.
            10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 }
        }
        _ => 0,
    }
}

/// Una decodificacion a medias.
pub struct Compressed {
    container: Container,
    /// Sin cabecera leida todavia, `None`.
    dec: Option<Codec>,
    /// Frecuencia de lo decodificado.
    rate: f32,
    pending: Option<Pending>,
    /// Canal de Opus de cada canal de salida.
    order: Vec<usize>,
    /// Muestras entrelazadas de un paquete.
    pcm: Vec<f32>,
    /// Memoria del estado del decodificador.
    dec_bytes: usize,
    /// Canales que decodifica cada paquete (los de todos los flujos), para contar el trabajo.
    coded: usize,
    out: Output,
    /// Frecuencia de la `AudioBuffer`, si se pide otra.
    target: Option<f32>,
    /// Bytes del archivo (para acotar la longitud que diga el contenedor).
    file_len: u64,
    /// Acabado lo decodificado, queda por remuestrear lo ultimo.
    ending: bool,
    /// Muestras que quedan por quitar al principio.
    skip: usize,
    /// Muestras decodificadas, con las quitadas (la cuenta de la posicion de granulo de Ogg).
    raw: u64,
    /// Vorbis en Ogg: la cabecera de identificacion (hasta crear el decodificador).
    ident: Option<vorbis::Ident>,
    /// Vorbis en Ogg: diferencia entre la primera posicion de granulo y las muestras decodificadas
    /// hasta ella (`None` hasta verla).
    granule_offset: Option<i64>,
    done: bool,
}

/// Cabecera de una pista Opus sin `CodecPrivate`: uno o dos canales, familia 0.
fn plain_head(channels: usize) -> Option<Head> {
    (1..=2).contains(&channels).then(|| Head {
        channels,
        pre_skip: 0,
        output_gain_q8: 0,
        family: 0,
        streams: 1,
        coupled: channels - 1,
        mapping: (0..channels as u8).collect(),
    })
}

/// Muestras que se quitan al principio de una pista WebM, como Chrome: `CodecDelay` redondeado a
/// la unidad de tiempo del archivo (6,5 ms con la de 1 ms son 7 ms, 336 muestras) o el `pre-skip`
/// de `OpusHead`, lo que sea mayor.
fn webm_skip(delay_ns: u64, scale_ns: u64, pre_skip: usize) -> u64 {
    let scale = u128::from(scale_ns.max(1));
    let rounded = (u128::from(delay_ns) + scale / 2) / scale * scale;
    let delay = (rounded * 48_000 + 500_000_000) / 1_000_000_000;
    (delay.min(u128::from(u64::MAX)) as u64).max(pre_skip as u64)
}

/// Muestras a `rate` Hz de `ns` nanosegundos, redondeadas.
fn ns_to_samples(ns: u64, rate: u32) -> u64 {
    ((u128::from(ns) * u128::from(rate) + 500_000_000) / 1_000_000_000).min(u128::from(u64::MAX)) as u64
}

/// Las tres cabeceras de Vorbis de un `CodecPrivate` de Matroska (encaje de Xiph).
fn xiph_headers(b: &[u8]) -> Option<[Vec<u8>; 3]> {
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

/// `OpusHead` (de Ogg) a partir de un `dOps` de MP4 (los mismos campos, en big endian).
fn dops_head(d: &[u8]) -> Option<Head> {
    if d.len() < 11 || d[0] != 0 {
        return None;
    }
    let mut h = b"OpusHead".to_vec();
    h.extend_from_slice(&[1, d[1], d[3], d[2], d[7], d[6], d[5], d[4], d[9], d[8], d[10]]);
    h.extend_from_slice(&d[11..]);
    Head::parse(&h)
}

/// `t` de una escala de `scale` a 48 kHz (hacia abajo); `None` con la escala a cero.
fn to_48k(t: u64, scale: u32) -> Option<u64> {
    if scale == 0 {
        return None;
    }
    let v = u128::from(t) * 48_000 / u128::from(scale);
    Some(u64::try_from(v).unwrap_or(u64::MAX))
}

/// `t` de una escala de `scale` a muestras a `rate` Hz (hacia abajo).
fn to_rate(t: u64, scale: u32, rate: u32) -> u64 {
    u64::try_from(u128::from(t) * u128::from(rate) / u128::from(scale.max(1))).unwrap_or(u64::MAX)
}

/// MP4 con AAC-LC. Como Chrome (medido con `decodeAudioData`): de lo decodificado queda lo que
/// cubre la primera edicion con contenido de la lista de edicion; `iTunSMPB` quita al principio su
/// retraso (si es mayor que el comienzo de la edicion) y al final su relleno (si su longitud no
/// llega a la de la pista); y no se pasa de la duracion que suman las tablas.
fn open_mp4_aac(demux: mp4::Demuxer) -> Option<(Container, Option<Pending>)> {
    let t = &demux.track;
    let mp4::Codec::Aac(asc) = &t.codec else { return None };
    // HE-AAC y lo que no se admite: nada (lo tendra que decodificar otro).
    let config = aac::Config::parse(asc).ok()?;
    let rate = config.sample_rate();
    let total = if t.duration > 0 { to_rate(t.duration, t.timescale, rate) } else { u64::MAX };
    let (mut start, mut end) = (0u64, total);
    if let Some(s) = demux.smpb {
        if s.delay < MAX_AAC_PRIMING {
            start = s.delay;
        }
        if s.padding > 0 && s.padding < MAX_AAC_PRIMING && s.length < total && total != u64::MAX {
            end = end.min(total.saturating_sub(s.padding));
        }
    }
    if let Some(e) = t.edit {
        let from = to_rate(u64::try_from(e.media_time).unwrap_or(0), t.timescale, rate);
        start = start.max(from);
        // Duracion cero: hasta el final.
        if e.duration > 0 && t.movie_timescale > 0 {
            end = end.min(from.saturating_add(to_rate(e.duration, t.movie_timescale, rate)));
        }
    }
    let keep = (end != u64::MAX).then(|| end.saturating_sub(start));
    Some((Container::Aac { source: AacSource::Mp4(Box::new(demux)), keep }, Some(Pending::Aac(config, start, None))))
}

/// ADTS con AAC-LC: se decodifican todas las tramas, sin recortar (como Chrome).
fn open_adts(bytes: &[u8]) -> Option<(Container, Option<Pending>)> {
    let demux = adts::Demuxer::open(bytes)?;
    let h = demux.first;
    let config = aac::Config::from_adts(h.object, h.rate_index, h.channels).ok()?;
    // La primera trama, para la disposicion de un PCE.
    let mut peek = adts::Demuxer::open(bytes)?;
    let first = match peek.next(bytes) {
        adts::Event::Frame(r, _) => Some(r),
        _ => None,
    };
    Some((Container::Aac { source: AacSource::Adts(demux), keep: None }, Some(Pending::Aac(config, 0, first))))
}

/// MP4 con Opus: el decodificador pendiente y el contenedor. Como Chrome, de lo decodificado
/// queda la ventana de la lista de edicion (`media_time` y su duracion) y de ella se quita el
/// pre-skip del principio; sin lista, todo menos el pre-skip. Las ediciones vacias no cuentan.
fn open_mp4(demux: mp4::Demuxer) -> Option<(Container, Option<Pending>)> {
    let t = &demux.track;
    let mp4::Codec::Opus(dops) = &t.codec else { return None };
    let head = dops_head(dops)?;
    let pre = head.pre_skip as u64;
    let total = to_48k(t.duration, t.timescale)?;
    let (start, keep) = match t.edit {
        Some(e) => {
            let start = to_48k(u64::try_from(e.media_time).unwrap_or(0), t.timescale)?;
            // Duracion cero: hasta el final.
            let len = (e.duration > 0).then(|| to_48k(e.duration, t.movie_timescale)).flatten();
            (start, len.map(|l| l.saturating_sub(pre)))
        }
        None => (0, None),
    };
    let skip = start.saturating_add(pre);
    let expect = keep.unwrap_or(u64::MAX).min(total.saturating_sub(skip));
    Some((Container::Mp4 { demux, keep, expect }, Some(Pending::Opus(head, skip))))
}

impl Compressed {
    /// Empieza a decodificar `bytes` si es un contenedor y un codec que se admiten: lee las
    /// cabeceras (acotadas por los demultiplexores).
    pub fn open(bytes: &[u8]) -> Option<Compressed> {
        Self::open_with(bytes, OWN_AAC)
    }

    /// Como [`Self::open`], diciendo si se usa el decodificador propio de AAC.
    fn open_with(bytes: &[u8], own_aac: bool) -> Option<Compressed> {
        let (container, pending) = if bytes.starts_with(b"OggS") {
            let reader = ogg::Reader::open(bytes, |p| p.starts_with(b"OpusHead") || p.starts_with(b"\x7fFLAC") || p.starts_with(b"\x01vorbis"))?;
            // La cabecera es el primer paquete: se lee en el primer paso.
            (Container::Ogg { reader, headers: 0, last: last_granule(bytes) }, None)
        } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            let demux = webm::Demuxer::open(&Mem(bytes)).ok()?;
            let t = demux.tracks.iter().find(|t| t.kind == webm::TrackKind::Audio)?;
            if t.encoded {
                return None;
            }
            let pending = if t.codec == webm::Codec::Opus {
                let head = if t.codec_private.is_empty() { plain_head(t.channels as usize)? } else { Head::parse(&t.codec_private)? };
                let pre_skip = webm_skip(t.codec_delay_ns, demux.timestamp_scale, head.pre_skip);
                Pending::Opus(head, pre_skip)
            } else if t.codec_id == "A_FLAC" {
                // `CodecPrivate`: `fLaC` y los bloques de metadatos.
                Pending::Flac(flac_stream(&t.codec_private)?.0)
            } else if t.codec == webm::Codec::Vorbis {
                // Las cabeceras se comprueban al crear el decodificador. Como Chrome, los canales y
                // la frecuencia son los de la cabecera, no los de la pista.
                Pending::Vorbis(Box::new(xiph_headers(&t.codec_private)?), t.codec_delay_ns)
            } else {
                return None;
            };
            let track = t.number;
            (Container::WebM { demux, track }, Some(pending))
        } else if let Some(demux) = mp4::Demuxer::open(bytes) {
            // Un MP4 con otro codec no se toma por MP3.
            if own_aac && matches!(demux.track.codec, mp4::Codec::Aac(_)) { open_mp4_aac(demux)? } else { open_mp4(demux)? }
        } else if own_aac && adts::Demuxer::open(bytes).is_some() {
            open_adts(bytes)?
        } else if let Some((info, len)) = bytes.get(id3_len(bytes)..).and_then(flac_stream) {
            // Un archivo FLAC, quiza tras una etiqueta ID3v2 (otra basura delante no vale).
            (Container::Flac { pos: id3_len(bytes) + len }, Some(Pending::Flac(info)))
        } else {
            let demux = mp3_file::Demuxer::open(bytes)?;
            let g = demux.gapless;
            let pending = Pending::Mp3(demux.channels as usize, demux.sample_rate as f32, g.skip);
            (Container::Mp3 { demux, keep: g.keep, end_trim: g.end_trim }, Some(pending))
        };
        // El decodificador se crea en el primer paso (en Ogg, al leer la cabecera).
        Some(Compressed {
            container,
            dec: None,
            rate: OPUS_RATE,
            pending,
            order: Vec::new(),
            pcm: Vec::new(),
            dec_bytes: 0,
            coded: 0,
            out: Output::default(),
            target: None,
            file_len: bytes.len() as u64,
            ending: false,
            skip: 0,
            raw: 0,
            ident: None,
            granule_offset: None,
            done: false,
        })
    }

    /// Crea el decodificador si su memoria cabe en `room` (y la descuenta).
    fn start(&mut self, pending: Pending, bytes: &[u8], room: &mut usize) -> bool {
        match pending {
            Pending::Opus(head, skip) => self.start_opus(head, skip, room),
            Pending::Mp3(channels, rate, skip) => self.start_mp3(channels, rate, skip, room),
            Pending::Flac(info) => self.start_flac(info, room),
            Pending::Aac(config, skip, first) => self.start_aac(config, skip, first.and_then(|r| bytes.get(r)), room),
            Pending::Vorbis(h, delay_ns) => {
                let Some(ident) = vorbis::Ident::parse(&h[0]) else { return false };
                if !vorbis::is_comment(&h[1]) || !self.start_vorbis(ident, &h[2], room) {
                    return false;
                }
                self.skip = usize::try_from(ns_to_samples(delay_ns, ident.sample_rate)).unwrap_or(usize::MAX);
                true
            }
        }
    }

    /// Crea el decodificador de Vorbis si su configuracion y su estado caben en `room`.
    fn start_vorbis(&mut self, ident: vorbis::Ident, setup: &[u8], room: &mut usize) -> bool {
        let state = vorbis::Decoder::bytes_for(&ident) + VORBIS_FIXED;
        let Some(left) = room.checked_sub(state) else { return false };
        let Ok(s) = vorbis::Setup::parse_within(&ident, setup, left) else { return false };
        let Some(rest) = left.checked_sub(s.bytes()) else { return false };
        *room = rest;
        self.dec_bytes = vorbis::Decoder::bytes_for(&ident) + VORBIS_FIXED + s.bytes();
        self.coded = 0;
        let n = ident.channels;
        self.order = ORDER[n].to_vec();
        // Las muestras se toman del decodificador: `pcm` no hace falta.
        self.pcm = Vec::new();
        self.skip = 0;
        self.rate = ident.sample_rate as f32;
        if !self.open_output(n, room) {
            return false;
        }
        if let Some(f) = self.container_frames(ident.sample_rate) {
            self.hint(f);
        }
        self.dec = Some(Codec::Vorbis(Box::new(vorbis::Decoder::new(ident, s))));
        true
    }

    /// Crea el decodificador de Opus si cabe en `room`.
    fn start_opus(&mut self, head: Head, pre_skip: u64, room: &mut usize) -> bool {
        let n = head.channels;
        // Mas flujos que canales no tiene ningun archivo real, y cada flujo cuesta su estado.
        if head.streams > n {
            return false;
        }
        let cost = start_cost(&head);
        if cost > *room {
            return false;
        }
        *room -= cost;
        self.dec_bytes = MultiDecoder::bytes_for(&head);
        self.coded = head.streams + head.coupled;
        self.order = if head.family == 1 && n < ORDER.len() { ORDER[n].to_vec() } else { (0..n).collect() };
        self.pcm = vec![0.0; opus::MAX_PACKET_SAMPLES * n];
        self.skip = usize::try_from(pre_skip).unwrap_or(usize::MAX);
        self.rate = OPUS_RATE;
        if !self.open_output(n, room) {
            return false;
        }
        if let Container::Mp4 { expect, .. } = self.container {
            self.hint(expect);
        } else if let Some(f) = self.container_frames(48_000) {
            self.hint(f.saturating_sub(pre_skip));
        }
        self.dec = Some(Codec::Opus(MultiDecoder::new(head)));
        true
    }

    /// Crea el decodificador de FLAC si cabe en `room`. Sus muestras quedan en el decodificador
    /// (`pcm` no se usa).
    fn start_flac(&mut self, info: StreamInfo, room: &mut usize) -> bool {
        let cost = flac_cost(&info);
        if cost > *room {
            return false;
        }
        *room -= cost;
        self.dec_bytes = cost;
        self.coded = 0;
        self.order = (0..info.channels).collect();
        self.skip = 0;
        self.rate = info.sample_rate as f32;
        if !self.open_output(info.channels, room) {
            return false;
        }
        if let Some(f) = Some(info.total_samples).filter(|&t| t > 0).or_else(|| self.container_frames(info.sample_rate)) {
            self.hint(f);
        }
        self.dec = Some(Codec::Flac { dec: Box::new(flac::Decoder::new(info)), scale: flac_scale(info.bits_per_sample) });
        true
    }

    /// Lee un paquete de cabecera de Ogg (el `n`, desde 0): false si el flujo no vale.
    fn ogg_header(&mut self, n: usize, p: &[u8], room: &mut usize) -> bool {
        match (n, &self.dec) {
            (0, _) if p.starts_with(b"\x01vorbis") => {
                self.ident = vorbis::Ident::parse(p);
                self.ident.is_some()
            }
            (1, _) if self.ident.is_some() => vorbis::is_comment(p),
            (2, _) => self.ident.take().is_some_and(|i| self.start_vorbis(i, p, room)),
            (0, _) if p.starts_with(b"OpusHead") => Head::parse(p).is_some_and(|h| {
                let skip = h.pre_skip as u64;
                self.start_opus(h, skip, room)
            }),
            // Correspondencia de FLAC: `\x7fFLAC`, version 1.x, numero de cabeceras, `fLaC` y
            // `STREAMINFO`.
            (0, _) => p.get(5) == Some(&1) && p.get(9..).and_then(flac_first).is_some_and(|i| self.start_flac(i, room)),
            (_, Some(Codec::Opus(_))) => p.starts_with(b"OpusTags"),
            // Como Chrome, tras la primera va `VORBIS_COMMENT`.
            (_, _) => p.first().is_some_and(|b| b & 0x7F == 4),
        }
    }

    /// Crea el decodificador de MP3 si cabe en `room`.
    fn start_mp3(&mut self, channels: usize, rate: f32, skip: u64, room: &mut usize) -> bool {
        if MP3_COST > *room {
            return false;
        }
        *room -= MP3_COST;
        self.dec_bytes = MP3_COST - mp3::MAX_FRAME_SAMPLES * 2 * 4;
        self.coded = 0;
        self.order = (0..channels).collect();
        self.pcm = vec![0.0; mp3::MAX_FRAME_SAMPLES * 2];
        self.skip = usize::try_from(skip).unwrap_or(usize::MAX);
        self.rate = rate;
        if !self.open_output(channels, room) {
            return false;
        }
        // Sin LAME ni Xing, se calcula con la primera trama.
        if let Container::Mp3 { keep: Some(k), .. } = self.container {
            self.hint(k);
        }
        self.dec = Some(Codec::Mp3(Box::new(mp3::Decoder::new())));
        true
    }

    /// Crea el decodificador de AAC si cabe en `room`. Sus muestras quedan en el decodificador.
    fn start_aac(&mut self, config: aac::Config, skip: u64, first: Option<&[u8]>, room: &mut usize) -> bool {
        let rate = config.sample_rate();
        let mut dec = aac::Decoder::new(config);
        if first.is_some_and(|f| dec.learn_layout(f).is_err()) {
            return false;
        }
        let channels = dec.channels();
        let cost = aac::Decoder::bytes_for(channels);
        if channels == 0 || cost > *room {
            return false;
        }
        *room -= cost;
        self.dec_bytes = cost;
        self.coded = 0;
        self.order = (0..channels).collect();
        self.skip = usize::try_from(skip).unwrap_or(usize::MAX);
        self.rate = rate as f32;
        if !self.open_output(channels, room) {
            return false;
        }
        let frames = match &self.container {
            Container::Aac { keep: Some(k), source: AacSource::Mp4(d) } => Some((*k).min(u64::from(d.track.samples) * aac::FRAME as u64)),
            // En ADTS, como si todas las tramas fueran como la primera.
            Container::Aac { source: AacSource::Adts(d), .. } => Some(self.file_len / d.first.len.max(1) as u64 * aac::FRAME as u64),
            _ => None,
        };
        if let Some(f) = frames {
            // Las cuentas del contenedor pueden ser cualesquiera: se reserva poco por byte.
            let cap = self.file_len.saturating_mul(AAC_HINT_SAMPLES_PER_BYTE) / self.out.channels().max(1) as u64;
            self.out.set_hint(f, cap);
        }
        self.dec = Some(Codec::Aac(Box::new(dec)));
        true
    }

    /// Decodifica una trama (o bloque) de AAC y anade sus muestras. `Ok`: los bytes que ocupa.
    /// Como Chrome, una trama rota acaba con lo que haya; lo que no se admite (HE-AAC) hace fallar
    /// toda la decodificacion.
    fn push_aac(&mut self, block: &[u8], spent: &mut usize, room: &mut usize) -> Result<usize, Step> {
        let Some(Codec::Aac(dec)) = &mut self.dec else { return Err(self.fail()) };
        *spent += block.len() + 1;
        let used = match dec.decode(block) {
            Ok(used) => used,
            Err(aac::Error::Invalid) => return Err(self.end_aac()),
            Err(aac::Error::Unsupported | aac::Error::HighEfficiency) => return Err(self.fail()),
        };
        // Un PCE que cambie los canales a mitad no cambia la salida.
        if dec.channels() != self.out.channels() {
            return Err(self.end_aac());
        }
        let n = dec.samples();
        *spent += n * dec.channels() * AAC_SAMPLE_WORK;
        let from = self.skip.min(n);
        self.skip -= from;
        if from < n && !self.out.push(n - from, |c, i| dec.channel(c)[from + i], room) {
            return Err(self.fail());
        }
        Ok(used)
    }

    /// Fin de un AAC: lo que dejan la lista de edicion y `iTunSMPB`.
    fn end_aac(&mut self) -> Step {
        if let Container::Aac { keep: Some(k), .. } = self.container {
            let to = usize::try_from(k).unwrap_or(usize::MAX).min(self.out.frames_in());
            self.out.truncate(to);
        }
        self.end()
    }

    /// La salida, con los nucleos del remuestreo (si hace falta) descontados de `room`; false si
    /// no caben.
    fn open_output(&mut self, channels: usize, room: &mut usize) -> bool {
        let out = Output::new(channels, self.rate, self.target);
        let kernels = out.rs.as_ref().map_or(0, |s| s.r.bytes());
        let Some(rest) = room.checked_sub(kernels) else { return false };
        *room = rest;
        self.out = out;
        true
    }

    /// Remuestrea lo decodificado a `rate` (si es otra frecuencia valida), como la `AudioBuffer` de
    /// un contexto a esa frecuencia.
    pub fn resample_to(mut self, rate: f32) -> Compressed {
        self.target = Some(rate);
        self
    }

    /// Tramas (a `rate` Hz) que dice el contenedor: la duracion de WebM o la ultima posicion de
    /// granulo de Ogg.
    fn container_frames(&self, rate: u32) -> Option<u64> {
        match &self.container {
            Container::WebM { demux, .. } => demux.duration_ns.map(|ns| ns_to_samples(ns, rate)),
            Container::Ogg { last, .. } => *last,
            _ => None,
        }
    }

    /// Reserva de una vez lo que dice el contenedor, acotado por el tamano del archivo (en tramas
    /// de entrada y de salida) y al reservar, por la memoria que haya.
    fn hint(&mut self, frames: u64) {
        self.out.set_hint(frames, self.file_len.saturating_mul(MAX_HINT_FRAMES_PER_BYTE));
    }

    /// Tramas de entrada que ya no se pueden quitar: en MP3, las que no quitaria el final; en
    /// Vorbis en Ogg, ninguna hasta ver la primera posicion de granulo (que quita del principio).
    fn known_final(&self) -> usize {
        let fed = self.out.frames_in();
        match &self.container {
            Container::Mp3 { keep, end_trim, .. } => {
                let keep = keep.map_or(usize::MAX, |k| usize::try_from(k).unwrap_or(usize::MAX));
                fed.saturating_sub(usize::try_from(*end_trim).unwrap_or(usize::MAX)).min(keep)
            }
            Container::Ogg { .. } if matches!(self.dec, Some(Codec::Vorbis(_))) && self.granule_offset.is_none() => 0,
            Container::Mp4 { keep: Some(k), .. } | Container::Aac { keep: Some(k), .. } => fed.min(usize::try_from(*k).unwrap_or(usize::MAX)),
            _ => fed,
        }
    }

    /// Memoria que ocupa (la que se cuenta en el tope de la pagina).
    pub fn bytes(&self) -> usize {
        let started = if self.dec.is_some() { self.dec_bytes } else { 0 };
        self.pcm.capacity() * 4 + self.out.bytes() + started
    }

    /// Un paso de unas `work` unidades (muestras decodificadas y bytes leidos), creciendo como
    /// mucho `room` bytes.
    pub fn step(&mut self, bytes: &[u8], work: usize, mut room: usize) -> Step {
        if self.done {
            return Step::Done;
        }
        let mut spent = 0usize;
        if let Some(p) = self.pending.take() {
            let before = room;
            if !self.start(p, bytes, &mut room) {
                return self.fail();
            }
            if matches!(self.dec, Some(Codec::Vorbis(_))) {
                // Crear la configuracion de Vorbis cuesta como lo que ocupa.
                let Some(used) = before.checked_sub(room) else { return self.fail() };
                spent = used / SETUP_BYTES_PER_UNIT;
            }
        }
        while spent < work {
            // Primero lo que ya se puede remuestrear.
            let limit = self.known_final();
            if self.out.pending(limit) {
                let Some(w) = self.out.emit(limit, work - spent, &mut room) else { return self.fail() };
                spent += w;
                continue;
            }
            if self.ending {
                self.done = true;
                return Step::Done;
            }
            // Siguiente paquete: datos, muestras de relleno al final y posicion de granulo final.
            let (data, padding, end_granule) = match &mut self.container {
                Container::WebM { demux, track } => {
                    let (r, w) = demux.next_within(&Mem(bytes), work - spent);
                    spent += w;
                    match r {
                        Ok(webm::Next::Frame(f)) if f.track == *track => {
                            let rate = if matches!(self.dec, Some(Codec::Vorbis(_))) { self.rate as u32 } else { 48_000 };
                            let pad = u64::try_from(f.discard_padding_ns).map_or(0, |ns| ns_to_samples(ns, rate));
                            (f.data, pad, None)
                        }
                        Ok(webm::Next::Frame(_) | webm::Next::Pending) => continue,
                        // Un error del contenedor acaba con lo que haya, como uno del codec.
                        Ok(webm::Next::End) | Err(_) => return self.end(),
                    }
                }
                Container::Ogg { reader, headers, .. } => {
                    let before = reader.work();
                    match reader.next(bytes) {
                        ogg::Event::Packet(p) => {
                            spent += (reader.work() - before).max(1);
                            // Vorbis lleva tres cabeceras; Opus y FLAC, dos.
                            let count = if self.ident.is_some() { 3 } else { 2 };
                            if *headers < count {
                                let n = *headers;
                                *headers += 1;
                                let before = room;
                                if !self.ogg_header(n, &p.data, &mut room) {
                                    return self.fail();
                                }
                                // Crear la configuracion de Vorbis cuesta como lo que ocupa.
                                let Some(used) = before.checked_sub(room) else { return self.fail() };
                                spent += used / SETUP_BYTES_PER_UNIT;
                                continue;
                            }
                            if matches!(self.dec, Some(Codec::Vorbis(_))) {
                                let (granule, eos) = (p.granule, p.eos);
                                if !self.push_vorbis(&p.data, granule, eos, 0, &mut spent, &mut room) {
                                    return self.fail();
                                }
                                if eos {
                                    return self.end();
                                }
                                continue;
                            }
                            (p.data, 0, p.eos.then_some(p.granule).flatten())
                        }
                        ogg::Event::Progress => {
                            spent += (reader.work() - before).max(1);
                            continue;
                        }
                        ogg::Event::End => return self.end(),
                        ogg::Event::TooLarge => return self.end(),
                    }
                }
                Container::Mp3 { demux, .. } => match demux.next(bytes) {
                    mp3_file::Event::Frame { range, after_gap } => {
                        let range_start = range.start;
                        let Some(Codec::Mp3(dec)) = &mut self.dec else { return self.fail() };
                        if after_gap {
                            // Lo que la trama pida de las anteriores ya no vale.
                            dec.forget_reservoir();
                        }
                        let frame = &bytes[range];
                        spent += frame.len();
                        // Cambiar de canales a mitad no lo hace ningun archivo real: se acaba ahi.
                        match mp3::Header::parse(frame) {
                            Some(h) if h.channels() == self.out.channels() => {}
                            _ => return self.end_mp3(),
                        }
                        // Una trama que no se puede decodificar se salta.
                        let Ok(n) = dec.decode(frame, &mut self.pcm) else { continue };
                        spent += n * self.out.channels() * MP3_SAMPLE_WORK;
                        if self.out.hint.is_none() {
                            // Sin LAME ni Xing: como si todas fueran como la primera.
                            let frames = (bytes.len() - range_start) / frame.len().max(1);
                            self.hint((frames as u64 * n as u64).saturating_sub(self.skip as u64));
                        }
                        let from = self.skip.min(n);
                        self.skip -= from;
                        if from < n && !self.push(from, n, &mut room) {
                            return self.fail();
                        }
                        continue;
                    }
                    mp3_file::Event::Progress => {
                        spent += mp3_file::MAX_RESYNC_STEP;
                        continue;
                    }
                    mp3_file::Event::End => return self.end_mp3(),
                },
                Container::Mp4 { demux, keep, .. } => {
                    // Lo que deja la lista de edicion ya esta: no se decodifica el resto.
                    if keep.is_some_and(|k| self.out.frames_in() as u64 >= k) {
                        return self.end_mp4();
                    }
                    let before = demux.work();
                    let r = demux.next(bytes);
                    spent += (demux.work() - before).max(1);
                    let Some(range) = r else { return self.end_mp4() };
                    let data = &bytes[range];
                    let ch = self.order.len();
                    let Some(Codec::Opus(dec)) = &mut self.dec else { return self.fail() };
                    let Ok(n) = dec.decode(data, &mut self.pcm) else { return self.end_mp4() };
                    spent += n * (ch + self.coded) + data.len();
                    let from = self.skip.min(n);
                    self.skip -= from;
                    if from < n && !self.push(from, n, &mut room) {
                        return self.fail();
                    }
                    continue;
                }
                Container::Aac { source, keep } => {
                    // Lo que se va a quedar ya esta: no se decodifica el resto.
                    if keep.is_some_and(|k| self.out.frames_in() as u64 >= k) {
                        return self.end_aac();
                    }
                    let (range, blocks) = match source {
                        AacSource::Mp4(demux) => {
                            let before = demux.work();
                            let r = demux.next(bytes);
                            spent += (demux.work() - before).max(1);
                            let Some(range) = r else { return self.end_aac() };
                            (range, 1)
                        }
                        AacSource::Adts(demux) => match demux.next(bytes) {
                            adts::Event::Frame(range, h) => {
                                let first = demux.first;
                                // Cambiar de formato a mitad, o varios bloques con CRC (cada uno
                                // lleva el suyo), acaba ahi.
                                let same = (h.object, h.rate_index, h.channels) == (first.object, first.rate_index, first.channels);
                                if !same || (h.blocks > 1 && h.header_len > 7) {
                                    return self.end_aac();
                                }
                                (range, h.blocks)
                            }
                            adts::Event::Progress => {
                                spent += adts::MAX_RESYNC_STEP;
                                continue;
                            }
                            adts::Event::End => return self.end_aac(),
                        },
                    };
                    let mut block = &bytes[range];
                    for _ in 0..blocks {
                        match self.push_aac(block, &mut spent, &mut room) {
                            Ok(used) => block = block.get(used..).unwrap_or_default(),
                            Err(step) => return step,
                        }
                    }
                    continue;
                }
                Container::Flac { pos } => {
                    let Some(Codec::Flac { dec, scale }) = &mut self.dec else { return self.fail() };
                    let rest = bytes.get(*pos..).unwrap_or_default();
                    if rest.is_empty() {
                        return self.end();
                    }
                    let res = dec.decode(rest, true);
                    spent += dec.work();
                    match res {
                        Ok((len, n)) => {
                            *pos += len;
                            spent += len;
                            let scale = *scale;
                            if !self.push_flac(n, scale, &mut room) {
                                return self.fail();
                            }
                        }
                        Err(_) => {
                            // Una trama rota se salta: se busca la siguiente cabecera valida (lo
                            // que costo hasta fallar ya esta contado).
                            let limit = work.saturating_sub(spent).max(MIN_SCAN).min(rest.len());
                            let found = (1..limit).find(|&i| rest[i] == 0xFF && flac::FrameHeader::parse(&rest[i..]).is_some());
                            *pos += found.unwrap_or(limit);
                            spent += found.unwrap_or(limit);
                        }
                    }
                    continue;
                }
            };
            if matches!(self.dec, Some(Codec::Vorbis(_))) {
                if !self.push_vorbis(&data, None, false, padding, &mut spent, &mut room) {
                    return self.fail();
                }
                continue;
            }
            if let Some(Codec::Flac { dec, scale }) = &mut self.dec {
                // Cada paquete es una trama; con el CRC mal se usa igual, como Chrome.
                let res = dec.decode(&data, false);
                spent += dec.work() + data.len();
                if let Ok((_, n)) = res {
                    let scale = *scale;
                    if !self.push_flac(n, scale, &mut room) {
                        return self.fail();
                    }
                }
                continue;
            }
            let ch = self.order.len();
            let Some(Codec::Opus(dec)) = &mut self.dec else { return self.fail() };
            let Ok(n) = dec.decode(&data, &mut self.pcm) else { return self.end() };
            // Cada flujo decodifica sus canales, se usen o no.
            spent += n * (ch + self.coded) + data.len();
            self.raw = self.raw.saturating_add(n as u64);
            let mut keep = n;
            if let Some(g) = end_granule {
                // La pagina final dice cuantas muestras tiene el flujo (con las del principio).
                let excess = self.raw.saturating_sub(u64::try_from(g).unwrap_or(0));
                keep = keep.saturating_sub(usize::try_from(excess).unwrap_or(usize::MAX));
            }
            keep = keep.saturating_sub(usize::try_from(padding).unwrap_or(usize::MAX));
            let from = self.skip.min(keep);
            self.skip -= self.skip.min(n);
            if from < keep && !self.push(from, keep, &mut room) {
                return self.fail();
            }
            if end_granule.is_some() {
                return self.end();
            }
        }
        Step::More
    }

    /// Anade las muestras `from..to` del paquete; false si no caben en `room`.
    fn push(&mut self, from: usize, to: usize, room: &mut usize) -> bool {
        let ch = self.order.len();
        let (pcm, order) = (&self.pcm, &self.order);
        self.out.push(to - from, |c, i| pcm[(from + i) * ch + order[c]], room)
    }

    /// Decodifica un paquete de Vorbis y anade sus muestras: en Ogg con la posicion de granulo de
    /// su pagina (`granule`, si acaba en el) y si es el ultimo (`eos`); en WebM con las muestras
    /// de `DiscardPadding`. Como Chrome, la primera posicion de granulo quita del principio lo
    /// decodificado de mas, y la ultima del final, como mucho el ultimo paquete. Un paquete que no
    /// se puede decodificar se salta. False si no cabe en `room`.
    fn push_vorbis(&mut self, data: &[u8], granule: Option<i64>, eos: bool, padding: u64, spent: &mut usize, room: &mut usize) -> bool {
        let Some(Codec::Vorbis(dec)) = &mut self.dec else { return false };
        let res = dec.decode(data);
        *spent += dec.work();
        let n = res.unwrap_or(0);
        self.raw = self.raw.saturating_add(n as u64);
        let raw = i64::try_from(self.raw).unwrap_or(i64::MAX);
        let mut keep = n;
        if let Some(g) = granule {
            if self.granule_offset.is_none() {
                let offset = g.saturating_sub(raw);
                self.granule_offset = Some(offset);
                // Si la pagina dice menos de lo decodificado, sobra lo del principio.
                let extra = usize::try_from(offset.saturating_neg()).unwrap_or(0);
                let now = extra.min(self.out.frames_in());
                self.out.drain_front(now);
                let later = extra - now;
                // Del paquete de ahora, y de los siguientes si no basta.
                self.skip = self.skip.saturating_add(later);
            }
            if eos {
                let excess = raw.saturating_add(self.granule_offset.unwrap_or(0)).saturating_sub(g);
                keep = keep.saturating_sub(usize::try_from(excess).unwrap_or(0));
            }
        }
        keep = keep.saturating_sub(usize::try_from(padding).unwrap_or(usize::MAX));
        let from = self.skip.min(keep);
        self.skip -= self.skip.min(n);
        if from >= keep {
            return true;
        }
        // Del decodificador, al orden de Chrome (el de Opus).
        let (Some(Codec::Vorbis(dec)), order) = (&self.dec, &self.order) else { return false };
        self.out.push_slices(keep - from, |c| &dec.channel(order[c])[from..], room)
    }

    /// Anade las `n` muestras de la ultima trama de FLAC; false si no caben en `room`.
    fn push_flac(&mut self, n: usize, scale: [f64; 2], room: &mut usize) -> bool {
        if n == 0 {
            return true;
        }
        let Some(Codec::Flac { dec, .. }) = &self.dec else { return false };
        self.out.push(
            n,
            |c, i| {
                let v = dec.channel(c)[i];
                (v as f64 * scale[usize::from(v >= 0)]) as f32
            },
            room,
        )
    }

    /// Fin de un MP3: se quitan las muestras del final que digan LAME o `iTunSMPB`.
    fn end_mp3(&mut self) -> Step {
        if let Container::Mp3 { keep, end_trim, .. } = &self.container {
            let len = self.out.frames_in() as u64;
            let mut to = len.saturating_sub(*end_trim);
            if let Some(k) = keep {
                to = to.min(*k);
            }
            self.out.truncate(to as usize);
        }
        self.end()
    }

    /// Fin de un MP4: lo que deja la lista de edicion.
    fn end_mp4(&mut self) -> Step {
        if let Container::Mp4 { keep: Some(k), .. } = self.container {
            let to = usize::try_from(k).unwrap_or(usize::MAX).min(self.out.frames_in());
            self.out.truncate(to);
        }
        self.end()
    }

    /// Fin de lo decodificado: con remuestreo, queda calcular lo ultimo en los pasos siguientes.
    fn end(&mut self) -> Step {
        if self.out.frames_in() == 0 {
            return self.fail();
        }
        if self.out.rs.is_some() {
            self.out.end();
            self.ending = true;
            return Step::More;
        }
        self.done = true;
        Step::Done
    }

    fn fail(&mut self) -> Step {
        self.done = true;
        self.out = Output::default();
        Step::Failed
    }

    /// Lo decodificado (tras `Step::Done`).
    pub fn into_decoded(self) -> Decoded {
        let rate = if self.out.rs.is_some() { self.target.unwrap_or(self.rate) } else { self.rate };
        let frames = self.out.frames_out();
        // Lo que se reservo de mas se devuelve.
        let channels = self
            .out
            .chans
            .into_iter()
            .map(|mut c| {
                c.shrink_to_fit();
                c
            })
            .collect();
        Decoded { rate, frames, channels }
    }

    /// Lo decodificado, en `f32`.
    #[cfg(test)]
    fn finish(self) -> AudioData {
        let d = self.into_decoded();
        let channels = d.channels.iter().map(|c| c.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()).collect();
        AudioData { sample_rate: d.rate, channels }
    }
}

#[cfg(test)]
#[path = "decode_tests.rs"]
mod tests;
