//! `decodeAudioData` de audio comprimido, por pasos: contenedor (WebM/Matroska, Ogg, MP3 o FLAC)
//! y codec (Opus, Vorbis, MP3 o FLAC), con decodificadores propios.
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
use rsm_codecs::flac::{self, StreamInfo};
use rsm_codecs::mp3;
use rsm_codecs::opus::{self, Head, MultiDecoder};
use rsm_codecs::vorbis;
use rsm_media::{mp3 as mp3_file, ogg, webm};
use rsm_webaudio::AudioData;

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
/// Memoria de un decodificador de Vorbis aparte de sus bloques y su configuracion (y las
/// muestras de un paquete en `pcm`).
const VORBIS_STATE: usize = (4 << 10) + vorbis::MAX_PACKET_SAMPLES * vorbis::MAX_CHANNELS * 4;
/// Bytes de configuracion de Vorbis que se crean por unidad de trabajo.
const SETUP_BYTES_PER_UNIT: usize = 16;

enum Container {
    WebM {
        demux: webm::Demuxer,
        track: u64,
    },
    Ogg {
        reader: ogg::Reader,
        headers: usize,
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
}

enum Codec {
    Opus(MultiDecoder),
    Vorbis(Box<vorbis::Decoder>),
    Mp3(Box<mp3::Decoder>),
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
    out: Vec<Vec<f32>>,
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

impl Compressed {
    /// Empieza a decodificar `bytes` si es un contenedor y un codec que se admiten: lee las
    /// cabeceras (acotadas por los demultiplexores).
    pub fn open(bytes: &[u8]) -> Option<Compressed> {
        let (container, pending) = if bytes.starts_with(b"OggS") {
            let reader = ogg::Reader::open(bytes, |p| p.starts_with(b"OpusHead") || p.starts_with(b"\x7fFLAC") || p.starts_with(b"\x01vorbis"))?;
            // La cabecera es el primer paquete: se lee en el primer paso.
            (Container::Ogg { reader, headers: 0 }, None)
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
            out: Vec::new(),
            skip: 0,
            raw: 0,
            ident: None,
            granule_offset: None,
            done: false,
        })
    }

    /// Crea el decodificador si su memoria cabe en `room` (y la descuenta).
    fn start(&mut self, pending: Pending, room: &mut usize) -> bool {
        match pending {
            Pending::Opus(head, skip) => self.start_opus(head, skip, room),
            Pending::Mp3(channels, rate, skip) => self.start_mp3(channels, rate, skip, room),
            Pending::Flac(info) => self.start_flac(info, room),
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
        let state = vorbis::Decoder::bytes_for(&ident) + VORBIS_STATE;
        let Some(left) = room.checked_sub(state) else { return false };
        let Ok(s) = vorbis::Setup::parse_within(&ident, setup, left) else { return false };
        let Some(rest) = left.checked_sub(s.bytes()) else { return false };
        *room = rest;
        self.dec_bytes = state + s.bytes();
        self.coded = 0;
        let n = ident.channels;
        self.order = ORDER[n].to_vec();
        self.pcm = Vec::with_capacity(vorbis::MAX_PACKET_SAMPLES * n);
        self.out = vec![Vec::new(); n];
        self.skip = 0;
        self.rate = ident.sample_rate as f32;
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
        self.out = vec![Vec::new(); n];
        self.skip = usize::try_from(pre_skip).unwrap_or(usize::MAX);
        self.rate = OPUS_RATE;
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
        self.out = vec![Vec::new(); info.channels];
        self.skip = 0;
        self.rate = info.sample_rate as f32;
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
        self.out = vec![Vec::new(); channels];
        self.skip = usize::try_from(skip).unwrap_or(usize::MAX);
        self.rate = rate;
        self.dec = Some(Codec::Mp3(Box::new(mp3::Decoder::new())));
        true
    }

    /// Memoria que ocupa (la que se cuenta en el tope de la pagina).
    pub fn bytes(&self) -> usize {
        let started = if self.dec.is_some() { self.dec_bytes } else { 0 };
        (self.pcm.capacity() + self.out.iter().map(Vec::capacity).sum::<usize>()) * 4 + started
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
            if !self.start(p, &mut room) {
                return self.fail();
            }
            if matches!(self.dec, Some(Codec::Vorbis(_))) {
                // Crear la configuracion de Vorbis cuesta como lo que ocupa.
                let Some(used) = before.checked_sub(room) else { return self.fail() };
                spent = used / SETUP_BYTES_PER_UNIT;
            }
        }
        while spent < work {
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
                Container::Ogg { reader, headers } => {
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
                        let Some(Codec::Mp3(dec)) = &mut self.dec else { return self.fail() };
                        if after_gap {
                            // Lo que la trama pida de las anteriores ya no vale.
                            dec.forget_reservoir();
                        }
                        let frame = &bytes[range];
                        spent += frame.len();
                        // Cambiar de canales a mitad no lo hace ningun archivo real: se acaba ahi.
                        match mp3::Header::parse(frame) {
                            Some(h) if h.channels() == self.out.len() => {}
                            _ => return self.end_mp3(),
                        }
                        // Una trama que no se puede decodificar se salta.
                        let Ok(n) = dec.decode(frame, &mut self.pcm) else { continue };
                        spent += n * self.out.len() * MP3_SAMPLE_WORK;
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

    /// Reserva sitio para `add` tramas mas; false si no caben en `room`.
    fn reserve(&mut self, add: usize, room: &mut usize) -> bool {
        let ch = self.out.len();
        let len = self.out[0].len();
        let need = len + add;
        let cap = self.out[0].capacity();
        if need > cap {
            // Se dobla (con un minimo), y si eso no cabe, lo justo.
            let grown = need.max(cap.saturating_mul(2)).max(FIRST_FRAMES);
            let cost = |c: usize| (c - cap).saturating_mul(4 * ch);
            let target = if cost(grown) <= *room { grown } else { need };
            if cost(target) > *room {
                return false;
            }
            *room -= cost(target);
            for o in &mut self.out {
                o.reserve_exact(target - o.len());
            }
        }
        true
    }

    /// Anade las muestras `from..to` del paquete; false si no caben en `room`.
    fn push(&mut self, from: usize, to: usize, room: &mut usize) -> bool {
        if !self.reserve(to - from, room) {
            return false;
        }
        let ch = self.out.len();
        for (i, o) in self.out.iter_mut().enumerate() {
            let c = self.order[i];
            o.extend((from..to).map(|s| self.pcm[s * ch + c]));
        }
        true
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
        let ch = self.out.len();
        if n > 0 {
            // Al orden de Chrome (el de Opus), entrelazado en `pcm`.
            self.pcm.clear();
            self.pcm.extend((0..n).flat_map(|i| (0..ch).map(move |c| (i, c))).map(|(i, c)| dec.channel(c)[i]));
        }
        self.raw = self.raw.saturating_add(n as u64);
        let raw = i64::try_from(self.raw).unwrap_or(i64::MAX);
        let mut keep = n;
        if let Some(g) = granule {
            if self.granule_offset.is_none() {
                let offset = g.saturating_sub(raw);
                self.granule_offset = Some(offset);
                // Si la pagina dice menos de lo decodificado, sobra lo del principio.
                let extra = usize::try_from(offset.saturating_neg()).unwrap_or(0);
                let have = self.out.first().map_or(0, Vec::len);
                let now = extra.min(have);
                for o in &mut self.out {
                    o.drain(..now);
                }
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
        from >= keep || self.push(from, keep, room)
    }

    /// Anade las `n` muestras de la ultima trama de FLAC; false si no caben en `room`.
    fn push_flac(&mut self, n: usize, scale: [f64; 2], room: &mut usize) -> bool {
        if n == 0 {
            return true;
        }
        if !self.reserve(n, room) {
            return false;
        }
        let Some(Codec::Flac { dec, .. }) = &self.dec else { return false };
        for (c, o) in self.out.iter_mut().enumerate() {
            o.extend(dec.channel(c)[..n].iter().map(|&v| (v as f64 * scale[usize::from(v >= 0)]) as f32));
        }
        true
    }

    /// Fin de un MP3: se quitan las muestras del final que digan LAME o `iTunSMPB`.
    fn end_mp3(&mut self) -> Step {
        if let Container::Mp3 { keep, end_trim, .. } = &self.container {
            let len = self.out.first().map_or(0, Vec::len) as u64;
            let mut to = len.saturating_sub(*end_trim);
            if let Some(k) = keep {
                to = to.min(*k);
            }
            for o in &mut self.out {
                o.truncate(to as usize);
            }
        }
        self.end()
    }

    fn end(&mut self) -> Step {
        self.done = true;
        if self.out.first().is_some_and(|o| !o.is_empty()) { Step::Done } else { Step::Failed }
    }

    fn fail(&mut self) -> Step {
        self.done = true;
        self.out.clear();
        Step::Failed
    }

    /// Lo decodificado.
    pub fn finish(mut self) -> AudioData {
        // Lo que se reservo de mas no se cuenta en `AudioData::bytes`: se devuelve.
        for o in &mut self.out {
            o.shrink_to_fit();
        }
        AudioData { sample_rate: self.rate, channels: self.out }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    /// Trama CELT de banda completa de 20 ms (960 muestras) con contenido al azar: el decodificador
    /// de rango acepta cualquier byte, asi que suena a algo.
    fn frame(r: &mut Rng, stereo: bool) -> Vec<u8> {
        let mut p = vec![(31 << 3) | (u8::from(stereo) << 2)];
        p.extend((0..80).map(|_| r.next() as u8));
        p
    }

    /// Paquete de varios flujos: todos menos el ultimo con su longitud delante (autodelimitados).
    fn multistream(r: &mut Rng, streams: usize, coupled: usize) -> Vec<u8> {
        let mut p = Vec::new();
        for s in 0..streams {
            let f = frame(r, s < coupled);
            p.push(f[0]);
            if s + 1 < streams {
                p.push((f.len() - 1) as u8);
            }
            p.extend_from_slice(&f[1..]);
        }
        p
    }

    fn opus_head(channels: u8, pre_skip: u16, family: u8, streams: u8, coupled: u8, mapping: &[u8]) -> Vec<u8> {
        let mut h = b"OpusHead".to_vec();
        h.push(1);
        h.push(channels);
        h.extend_from_slice(&pre_skip.to_le_bytes());
        h.extend_from_slice(&48_000u32.to_le_bytes());
        h.extend_from_slice(&0i16.to_le_bytes());
        h.push(family);
        if family != 0 {
            h.push(streams);
            h.push(coupled);
            h.extend_from_slice(mapping);
        }
        h
    }

    /// Decodifica `packets` directamente: canales en el orden de Opus.
    fn direct(head: &[u8], packets: &[Vec<u8>]) -> Vec<Vec<f32>> {
        let head = Head::parse(head).unwrap();
        let ch = head.channels;
        let mut d = MultiDecoder::new(head);
        let mut pcm = vec![0.0; opus::MAX_PACKET_SAMPLES * ch];
        let mut out = vec![Vec::new(); ch];
        for p in packets {
            let n = d.decode(p, &mut pcm).unwrap();
            for (c, o) in out.iter_mut().enumerate() {
                o.extend((0..n).map(|i| pcm[i * ch + c]));
            }
        }
        out
    }

    fn vint(n: usize) -> Vec<u8> {
        assert!(n < (1 << 56) - 1);
        let mut b = (n as u64 | 1 << 56).to_be_bytes().to_vec();
        b[0] = 1;
        b
    }

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        v.extend(vint(body.len()));
        v.extend_from_slice(body);
        v
    }

    fn uel(id: u32, n: u64) -> Vec<u8> {
        el(id, &n.to_be_bytes())
    }

    /// WebM con una pista Opus (o del codec `codec`), un bloque por paquete y `DiscardPadding` en
    /// el ultimo.
    fn webm(codec: &str, private: &[u8], delay_ns: u64, channels: u64, packets: &[Vec<u8>], padding_ns: i64) -> Vec<u8> {
        let mut track = [uel(0xD7, 1), uel(0x83, 2), el(0x86, codec.as_bytes()), el(0x63A2, private)].concat();
        if delay_ns > 0 {
            track.extend(uel(0x56AA, delay_ns));
        }
        track.extend(el(0xE1, &[el(0xB5, &48_000f64.to_be_bytes()), uel(0x9F, channels)].concat()));
        let mut cluster = uel(0xE7, 0);
        for (i, p) in packets.iter().enumerate() {
            let mut block = vec![0x81];
            block.extend_from_slice(&((i * 20) as i16).to_be_bytes());
            if i + 1 == packets.len() && padding_ns != 0 {
                block.push(0);
                block.extend_from_slice(p);
                cluster.extend(el(0xA0, &[el(0xA1, &block), el(0x75A2, &padding_ns.to_be_bytes())].concat()));
            } else {
                block.push(0x80);
                block.extend_from_slice(p);
                cluster.extend(el(0xA3, &block));
            }
        }
        let segment = [el(0x1549_A966, &uel(0x2A_D7B1, 1_000_000)), el(0x1654_AE6B, &el(0xAE, &track)), el(0x1F43_B675, &cluster)].concat();
        [el(0x1A45_DFA3, &[el(0x4282, b"webm"), uel(0x4285, 2)].concat()), el(0x1853_8067, &segment)].concat()
    }

    fn ogg_file(head: &[u8], packets: &[Vec<u8>], final_granule: i64) -> Vec<u8> {
        let mut f = Vec::new();
        ogg::write_page(&mut f, 5, 0, ogg::BOS, 0, head);
        ogg::write_page(&mut f, 5, 1, 0, 0, b"OpusTags\0\0\0\0\0\0\0\0");
        for (i, p) in packets.iter().enumerate() {
            let last = i + 1 == packets.len();
            let g = if last { final_granule } else { (i as i64 + 1) * 960 };
            ogg::write_page(&mut f, 5, i as u32 + 2, if last { ogg::EOS } else { 0 }, g, p);
        }
        f
    }

    fn decode_all(bytes: &[u8], work: usize) -> Option<(AudioData, usize)> {
        let mut c = Compressed::open(bytes)?;
        for steps in 1..1_000_000 {
            match c.step(bytes, work, usize::MAX) {
                Step::More => {}
                Step::Done => return Some((c.finish(), steps)),
                Step::Failed => return None,
            }
        }
        panic!("no acaba");
    }

    /// Trama MPEG-1 de capa III a 44,1 kHz y 128 kb/s (`mono` o estereo) con una linea de
    /// frecuencia en cada granulo y canal (la `line`-esima, de valor 1, con la tabla 1), o con la
    /// tabla 4, que no existe (`broken`).
    fn mp3_frame(mono: bool, line: usize, broken: bool) -> Vec<u8> {
        let mut bits: Vec<u8> = Vec::new();
        let put = |bits: &mut Vec<u8>, v: u32, n: u32| bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
        put(&mut bits, 0xFFFB_9000 | if mono { 0xC0 } else { 0 }, 32);
        let ch = if mono { 1 } else { 2 };
        // Datos de un granulo: pares (0, 0) con codigo «1» hasta el de la linea, que es (1, 0)
        // («01») o (0, 1) («001»), y su signo.
        let pairs = line / 2 + 1;
        let main_bits = (pairs - 1) + if line.is_multiple_of(2) { 3 } else { 4 };
        put(&mut bits, 0, 9);
        put(&mut bits, 0, if mono { 5 } else { 3 });
        put(&mut bits, 0, 4 * ch);
        for _ in 0..2 * ch {
            put(&mut bits, main_bits as u32, 12);
            put(&mut bits, pairs as u32, 9);
            put(&mut bits, 160, 8);
            put(&mut bits, 0, 4);
            put(&mut bits, 0, 1);
            let t = if broken { 4 } else { 1 };
            put(&mut bits, t, 5);
            put(&mut bits, t, 5);
            put(&mut bits, t, 5);
            put(&mut bits, 15, 4);
            put(&mut bits, 7, 3);
            put(&mut bits, 0, 3);
        }
        for _ in 0..2 * ch {
            for _ in 0..pairs - 1 {
                put(&mut bits, 1, 1);
            }
            if line.is_multiple_of(2) {
                put(&mut bits, 0b010, 3);
            } else {
                put(&mut bits, 0b0010, 4);
            }
        }
        let mut f: Vec<u8> = bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | b << (7 - i))).collect();
        f.resize(417, 0);
        f
    }

    /// Trama Xing con la etiqueta de LAME: `delay` y `padding` de su codificador.
    fn lame_frame(mono: bool, delay: u32, padding: u32) -> Vec<u8> {
        let mut f = mp3_frame(mono, 0, false);
        let at = 4 + if mono { 17 } else { 32 };
        // Con el numero de tramas (sin el, Chrome la toma por audio y no quita nada al final).
        f[at..at + 12].copy_from_slice(b"Xing\0\0\0\x01\0\0\0\x08");
        let mut lame = *b"LAME3.100\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        let v = (delay << 12 | padding).to_be_bytes();
        lame[21..24].copy_from_slice(&v[1..]);
        f[at + 12..at + 36].copy_from_slice(&lame);
        f
    }

    #[test]
    fn mp3_reservoir_is_not_taken_across_junk() {
        // La trama `b` toma sus 20 primeros bytes de datos del final de `a` (deposito de bits).
        let k = 20;
        let a = mp3_frame(false, 7, false);
        let b = mp3_frame(false, 11, false);
        let c = mp3_frame(false, 15, false);
        let mut a_res = a.clone();
        a_res[417 - k..].copy_from_slice(&b[36..36 + k]);
        let mut b_res = b[..36].to_vec();
        b_res[4] = (k >> 1) as u8;
        b_res[5] |= ((k & 1) << 7) as u8;
        b_res.extend(&b[36 + k..]);
        b_res.resize(417, 0);
        // Seguidas, `b` sale como si no usara el deposito.
        let file = [a_res.clone(), b_res.clone(), c.clone()].concat();
        let want = mp3_direct(&[a.clone(), b.clone(), c.clone()]);
        assert_eq!(decode_all(&file, 1 << 17).unwrap().0.channels, want);
        // Con basura entre `a` y `b`, `b` no puede tomar los bytes de antes del salto: sus
        // granulos salen en silencio (y `c` sigue bien), como al olvidar el deposito. Delante va
        // otra trama: la primera tiene que tener otra detras para reconocer el archivo.
        let z = mp3_frame(false, 3, false);
        let junked = [z.clone(), a_res.clone(), vec![0x33; 50], b_res.clone(), c.clone()].concat();
        let got = decode_all(&junked, 1 << 17).unwrap().0.channels;
        let mut d = mp3::Decoder::new();
        let mut pcm = vec![0.0; mp3::MAX_FRAME_SAMPLES * 2];
        let mut expect = vec![Vec::new(); 2];
        for (i, f) in [&z, &a_res, &b_res, &c].into_iter().enumerate() {
            if i == 2 {
                d.forget_reservoir();
            }
            let n = d.decode(f, &mut pcm).unwrap();
            for (ch, o) in expect.iter_mut().enumerate() {
                o.extend((0..n).map(|j| pcm[j * 2 + ch]));
            }
        }
        assert_eq!(got, expect);
        assert_ne!(got, mp3_direct(&[z, a, b, c]));
    }

    #[test]
    fn mp3_id3v1_is_left_out() {
        let frames: Vec<Vec<u8>> = (0..5).map(|i| mp3_frame(false, 2 + i, false)).collect();
        let mut file = frames.concat();
        file.extend(b"TAG");
        file.resize(file.len() + 125, 0xFF);
        assert_eq!(decode_all(&file, 1 << 17).unwrap().0.channels, mp3_direct(&frames));
    }

    #[test]
    fn mp3_delay_beyond_the_end_is_an_error() {
        // Como Chrome (medido con 3 tramas, 3456 muestras): un retraso de LAME de 4000, o uno que
        // con los 529 del decodificador llega justo al final, no deja nada: `EncodingError`.
        let frames: Vec<Vec<u8>> = (0..3).map(|i| mp3_frame(false, 2 + i, false)).collect();
        for delay in [4000, 3456 - 529] {
            assert!(decode_all(&[lame_frame(false, delay, 0), frames.concat()].concat(), 1 << 17).is_none(), "{delay}");
        }
        // Retraso y relleno que juntos pasan del total, tambien.
        assert!(decode_all(&[lame_frame(false, 2000, 2000), frames.concat()].concat(), 1 << 17).is_none());
        let (d, _) = decode_all(&[lame_frame(false, 100, 0), frames.concat()].concat(), 1 << 17).unwrap();
        assert_eq!(d.channels[0].len(), 3456 - 629);
    }

    /// Lo que da `mp3::Decoder` con las tramas una tras otra: canales separados.
    fn mp3_direct(frames: &[Vec<u8>]) -> Vec<Vec<f32>> {
        let mut d = mp3::Decoder::new();
        let mut pcm = vec![0.0; mp3::MAX_FRAME_SAMPLES * 2];
        let mut out: Vec<Vec<f32>> = Vec::new();
        for f in frames {
            let ch = mp3::Header::parse(f).unwrap().channels();
            out.resize(ch, Vec::new());
            let n = d.decode(f, &mut pcm).unwrap();
            for (c, o) in out.iter_mut().enumerate() {
                o.extend((0..n).map(|i| pcm[i * ch + c]));
            }
        }
        out
    }

    #[test]
    fn mp3_matches_direct_decoding_and_lame_trims_both_ends() {
        for mono in [false, true] {
            let frames: Vec<Vec<u8>> = (0..8).map(|i| mp3_frame(mono, 3 + 7 * i, false)).collect();
            let file = [lame_frame(mono, 576, 1000), frames.concat()].concat();
            let (d, _) = decode_all(&file, 1 << 17).unwrap();
            assert_eq!((d.sample_rate, d.channels.len()), (44_100.0, if mono { 1 } else { 2 }));
            // Chrome: quita `retraso + 529` al principio y `relleno - 529` al final.
            let want = mp3_direct(&frames);
            assert!(want[0].iter().any(|v| v.abs() > 1e-6));
            for (got, all) in d.channels.iter().zip(&want) {
                assert_eq!(got.as_slice(), &all[576 + 529..all.len() - (1000 - 529)]);
            }
            // Sin etiqueta no se quita nada.
            let (d, _) = decode_all(&frames.concat(), 1 << 17).unwrap();
            assert_eq!(d.channels, want);
        }
    }

    #[test]
    fn mp3_broken_frames_are_skipped_and_a_channel_change_ends_it() {
        let good: Vec<Vec<u8>> = (0..6).map(|i| mp3_frame(false, 5 + i, false)).collect();
        let mut file = good[..3].concat();
        file.extend(mp3_frame(false, 9, true));
        file.extend(good[3..].concat());
        let (d, _) = decode_all(&file, 1 << 17).unwrap();
        assert_eq!(d.channels, mp3_direct(&good));
        // A mitad pasa a mono: se acaba con lo que haya.
        let mut file = good[..4].concat();
        file.extend(mp3_frame(true, 9, false));
        file.extend(good[4..].concat());
        let (d, _) = decode_all(&file, 1 << 17).unwrap();
        assert_eq!(d.channels, mp3_direct(&good[..4]));
    }

    #[test]
    fn mp3_work_is_counted_per_frame() {
        let frames: Vec<Vec<u8>> = (0..40).map(|i| mp3_frame(false, i, false)).collect();
        // Cada trama cuesta sus bytes y dos unidades por muestra y canal: con un paso de una
        // trama, 40 pasos (y uno mas para ver el final).
        let per_frame = 417 + 1152 * 2 * MP3_SAMPLE_WORK;
        let (_, steps) = decode_all(&frames.concat(), per_frame).unwrap();
        assert_eq!(steps, 41);
        // Y la memoria del decodificador se cuenta al empezar.
        let mut c = Compressed::open(&frames.concat()).unwrap();
        assert_eq!(c.step(&frames.concat(), 1, MP3_COST - 1), Step::Failed);
    }

    #[test]
    fn webm_opus_matches_direct_decoding_and_trims_both_ends() {
        let mut r = Rng(7);
        let packets: Vec<Vec<u8>> = (0..10).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        let want = direct(&head, &packets);
        assert!(want[0].iter().any(|&v| v.abs() > 1e-3), "las tramas al azar suenan");
        // CodecDelay de 6,5 ms, que con la unidad de 1 ms del archivo son 7 ms (336 muestras, como
        // Chrome), y 100 de relleno al final.
        let f = webm("A_OPUS", &head, 6_500_000, 2, &packets, 100 * 1_000_000_000 / 48_000 + 1);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.sample_rate, 48_000.0);
        assert_eq!(d.channels.len(), 2);
        for c in 0..2 {
            assert_eq!(d.channels[c], want[c][336..9600 - 100]);
        }
        // Sin CodecDelay vale el pre-skip de OpusHead.
        let head = opus_head(2, 500, 0, 1, 1, &[]);
        let (d, _) = decode_all(&webm("A_OPUS", &head, 0, 2, &packets, 0), usize::MAX).unwrap();
        assert_eq!(d.channels[1], want[1][500..]);
        // Sin CodecPrivate: uno o dos canales, como dice la pista.
        let mono: Vec<Vec<u8>> = (0..3).map(|_| frame(&mut r, false)).collect();
        let (d, _) = decode_all(&webm("A_OPUS", &[], 0, 1, &mono, 0), usize::MAX).unwrap();
        assert_eq!(d.channels, direct(&opus_head(1, 0, 0, 1, 0, &[]), &mono));
        assert!(decode_all(&webm("A_OPUS", &[], 0, 3, &mono, 0), usize::MAX).is_none());
    }

    #[test]
    fn ogg_opus_trims_pre_skip_and_the_final_granule() {
        let mut r = Rng(11);
        let packets: Vec<Vec<u8>> = (0..6).map(|_| frame(&mut r, false)).collect();
        let head = opus_head(1, 312, 0, 1, 0, &[]);
        let want = direct(&head, &packets);
        // El flujo dice 5000 muestras con las del pre-skip: quedan 4688.
        let (d, _) = decode_all(&ogg_file(&head, &packets, 5000), usize::MAX).unwrap();
        assert_eq!(d.channels[0], want[0][312..5000]);
        // Sin pagina final que recorte: todo menos el pre-skip.
        let mut f = ogg_file(&head, &packets, 6 * 960);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 6 * 960 - 312);
        // Sin OpusTags no es un flujo Opus valido.
        let mut bad = Vec::new();
        ogg::write_page(&mut bad, 5, 0, ogg::BOS, 0, &head);
        ogg::write_page(&mut bad, 5, 1, 0, 0, &packets[0]);
        assert!(decode_all(&bad, usize::MAX).is_none());
        // Truncado: lo que haya entero.
        f.truncate(f.len() - 30);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 5 * 960 - 312);
    }

    #[test]
    fn surround_comes_out_in_web_audio_order() {
        let mut r = Rng(3);
        // 5.1 de la familia 1: cuatro flujos, dos acoplados (L/R y Ls/Rs), C y LFE sueltos.
        let mapping = [0, 4, 1, 2, 3, 5];
        let head = opus_head(6, 0, 1, 4, 2, &mapping);
        let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 4, 2)).collect();
        let want = direct(&head, &packets);
        let (d, _) = decode_all(&ogg_file(&head, &packets, 3 * 960), usize::MAX).unwrap();
        // Opus (Vorbis): L C R Ls Rs LFE; Web Audio: L R C LFE Ls Rs.
        for (i, &from) in [0, 2, 1, 5, 3, 4].iter().enumerate() {
            assert_eq!(d.channels[i], want[from], "canal {i}");
        }
    }

    #[test]
    fn a_bad_packet_ends_the_decoding_with_what_there_is() {
        let mut r = Rng(5);
        let mut packets: Vec<Vec<u8>> = (0..4).map(|_| frame(&mut r, false)).collect();
        // Codigo 3 con 0 tramas: no es un paquete Opus.
        packets[2] = vec![0xFB, 0];
        let head = opus_head(1, 0, 0, 1, 0, &[]);
        let (d, _) = decode_all(&ogg_file(&head, &packets, 4 * 960), usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 2 * 960);
        // Si es el primero, no hay nada: error.
        assert!(decode_all(&ogg_file(&head, &packets[2..], 2 * 960), usize::MAX).is_none());
    }

    #[test]
    fn other_formats_are_not_taken() {
        let mut r = Rng(9);
        let p: Vec<Vec<u8>> = (0..2).map(|_| frame(&mut r, false)).collect();
        assert!(Compressed::open(&webm("A_VORBIS", b"x", 0, 1, &p, 0)).is_none());
        // Una cabecera de Vorbis que no vale se ve en el primer paso.
        let mut f = Vec::new();
        ogg::write_page(&mut f, 1, 0, ogg::BOS, 0, b"\x01vorbis");
        assert!(decode_all(&f, usize::MAX).is_none());
        assert!(Compressed::open(b"ID3\x04 no es nada").is_none());
        assert!(Compressed::open(b"fLaC").is_none());
        assert!(Compressed::open(&[]).is_none());
    }

    #[test]
    fn each_step_does_bounded_work() {
        let mut r = Rng(13);
        let packets: Vec<Vec<u8>> = (0..50).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        for f in [webm("A_OPUS", &head, 0, 2, &packets, 0), ogg_file(&head, &packets, 50 * 960)] {
            // Cada paquete son 1920 muestras: con un trabajo de 4000, dos paquetes por paso como mucho.
            let (d, steps) = decode_all(&f, 4000).unwrap();
            assert_eq!(d.channels[0].len(), 50 * 960);
            assert!(steps >= 25, "{steps} pasos");
            let (_, one) = decode_all(&f, usize::MAX).unwrap();
            assert_eq!(one, 1);
        }
    }

    #[test]
    fn growth_stays_within_the_room() {
        let mut r = Rng(17);
        let packets: Vec<Vec<u8>> = (0..200).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        // 192 000 tramas de 2 canales: 1,5 MB. Con menos sitio falla; con el justo, cabe.
        let need = 200 * 960 * 2 * 4;
        for f in [ogg_file(&head, &packets, 200 * 960), webm("A_OPUS", &head, 0, 2, &packets, 0)] {
            let run = |room: usize| {
                let mut c = Compressed::open(&f).unwrap();
                // Abrir no reserva nada: todo se cuenta en los pasos.
                assert_eq!(c.bytes(), 0);
                loop {
                    let left = room.saturating_sub(c.bytes());
                    match c.step(&f, 1, left) {
                        Step::More => assert!(c.bytes() <= room, "{} > {room}", c.bytes()),
                        Step::Done => return Some(c.finish().bytes()),
                        Step::Failed => return None,
                    }
                }
            };
            // El decodificador tambien cuenta.
            let start = start_cost(&Head::parse(&head).unwrap());
            assert_eq!(run(need + start), Some(need));
            assert_eq!(run(need + start - 8), None);
            assert_eq!(run(start - 1), None);
            assert_eq!(run(usize::MAX), Some(need));
        }
    }

    #[test]
    fn webm_start_trim_matches_chrome() {
        // Medido en Chrome: (CodecDelay, unidad de tiempo, pre-skip) y muestras quitadas.
        for (delay, scale, pre, want) in [
            (6_500_000, 1_000_000, 312, 336),
            (6_400_000, 1_000_000, 312, 312),
            (6_600_000, 1_000_000, 312, 336),
            (6_500_000, 100_000, 312, 312),
            (6_550_000, 100_000, 312, 317),
            (6_500_000, 1_000_000, 0, 336),
            (0, 1_000_000, 312, 312),
            (1_000_000, 1_000_000, 312, 312),
            (20_000_000, 1_000_000, 312, 960),
        ] {
            assert_eq!(webm_skip(delay, scale, pre), want, "{delay} {scale} {pre}");
        }
        // Una unidad hostil no desborda.
        assert_eq!(webm_skip(u64::MAX, u64::MAX, 0), webm_skip(u64::MAX, u64::MAX, 0));
        assert_eq!(webm_skip(5, 0, 0), 0);
    }

    #[test]
    fn more_streams_than_channels_are_refused_and_streams_are_counted() {
        let mut r = Rng(41);
        let ok = opus_head(2, 0, 1, 2, 0, &[0, 1]);
        let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 2, 0)).collect();
        assert!(decode_all(&ogg_file(&ok, &packets, 3 * 960), usize::MAX).is_some());
        // Tres flujos para dos canales: ningun archivo real lo hace, y cada flujo cuesta su estado.
        let many = opus_head(2, 0, 1, 3, 0, &[0, 1]);
        let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 3, 0)).collect();
        assert!(decode_all(&ogg_file(&many, &packets, 3 * 960), usize::MAX).is_none());
        assert!(decode_all(&webm("A_OPUS", &many, 0, 2, &packets, 0), usize::MAX).is_none());
        // El estado de 8 flujos cuenta 8 veces el de uno.
        let one = Head::parse(&opus_head(8, 0, 1, 1, 0, &[0; 8])).unwrap();
        let eight = Head::parse(&opus_head(8, 0, 1, 8, 0, &[0, 1, 2, 3, 4, 5, 6, 7])).unwrap();
        assert!(start_cost(&eight) - start_cost(&one) >= 7 * (MultiDecoder::bytes_for(&one) - MultiDecoder::bytes_for(&Head { streams: 0, ..one.clone() })));
        let mut c = Compressed::open(&webm("A_OPUS", &opus_head(8, 0, 1, 8, 0, &[0, 1, 2, 3, 4, 5, 6, 7]), 0, 8, &[], 0)).unwrap();
        let _ = c.step(&[], 1, usize::MAX);
        assert!(c.bytes() >= MultiDecoder::bytes_for(&eight));
    }

    #[test]
    fn work_counts_every_decoded_stream() {
        let mut r = Rng(43);
        // Dos canales: de un flujo acoplado, o de dos acoplados (cuatro canales decodificados).
        let one = opus_head(2, 0, 1, 1, 1, &[0, 1]);
        let two = opus_head(2, 0, 1, 2, 2, &[0, 1]);
        let p1: Vec<Vec<u8>> = (0..30).map(|_| multistream(&mut r, 1, 1)).collect();
        let p2: Vec<Vec<u8>> = (0..30).map(|_| multistream(&mut r, 2, 2)).collect();
        let (_, s1) = decode_all(&ogg_file(&one, &p1, 30 * 960), 10_000).unwrap();
        let (_, s2) = decode_all(&ogg_file(&two, &p2, 30 * 960), 10_000).unwrap();
        assert!(s2 > s1 + s1 / 4, "{s1} {s2}");
    }

    #[test]
    fn a_second_packet_that_is_not_opus_tags_is_refused() {
        let mut r = Rng(47);
        let head = opus_head(1, 0, 0, 1, 0, &[]);
        let packets: Vec<Vec<u8>> = (0..5).map(|_| frame(&mut r, false)).collect();
        let mut f = Vec::new();
        ogg::write_page(&mut f, 5, 0, ogg::BOS, 0, &head);
        for (i, p) in packets.iter().enumerate() {
            ogg::write_page(&mut f, 5, i as u32 + 1, 0, (i as i64 + 1) * 960, p);
        }
        assert!(decode_all(&f, usize::MAX).is_none());
    }

    #[test]
    fn container_work_is_counted_too() {
        let mut r = Rng(53);
        let head = opus_head(1, 0, 0, 1, 0, &[]);
        let packets: Vec<Vec<u8>> = (0..3).map(|_| frame(&mut r, false)).collect();
        // Ogg: capturas falsas que dicen tener casi 64 KiB, cada una comprobada con su CRC.
        let good = ogg_file(&head, &packets, 3 * 960);
        let fake = [b"OggS\0".as_slice(), &[0u8; 21], &[255u8; 256]].concat();
        let mut f = good[..good.len() / 2].to_vec();
        let cut = f.len();
        for _ in 0..600 {
            f.extend_from_slice(&fake);
        }
        f.extend_from_slice(&good[cut..]);
        let (_, steps) = decode_all(&f, 1 << 17).unwrap();
        assert!(steps >= 100, "{steps} pasos");
        // WebM: miles de `Void` vacios en el cluster, antes del primer bloque.
        let w = webm("A_OPUS", &head, 0, 1, &packets, 0);
        let at = w.windows(4).position(|x| x == [0x1F, 0x43, 0xB6, 0x75]).unwrap() + 4 + 8 + uel(0xE7, 0).len();
        let voids: Vec<u8> = (0..100_000).flat_map(|_| [0xEC, 0x80]).collect();
        let fix = |v: &mut Vec<u8>, pos: usize, add: usize| {
            let n = u64::from_be_bytes(v[pos + 1..pos + 9].try_into().unwrap()) & ((1 << 56) - 1);
            v[pos + 1..pos + 9].copy_from_slice(&((n + add as u64) | (1 << 56)).to_be_bytes());
            v[pos + 1] = 1;
        };
        let mut w2 = w.clone();
        w2.splice(at..at, voids.iter().copied());
        // Tallas del segmento y del cluster.
        let seg = w2.windows(4).position(|x| x == [0x18, 0x53, 0x80, 0x67]).unwrap() + 3;
        fix(&mut w2, seg, voids.len());
        let cl = w2.windows(4).position(|x| x == [0x1F, 0x43, 0xB6, 0x75]).unwrap() + 3;
        fix(&mut w2, cl, voids.len());
        let (d, steps) = decode_all(&w2, 1 << 17).unwrap();
        assert_eq!(d.channels[0].len(), 3 * 960);
        assert!(steps >= 100_000 * 16 / (1 << 17), "{steps} pasos");
    }

    /// Bloque `STREAMINFO` (con su cabecera) de un flujo FLAC de 16 bits.
    fn streaminfo(rate: u64, channels: u64, max_block: u16, total: u64, last: bool) -> Vec<u8> {
        let mut b = vec![if last { 0x80 } else { 0 }, 0, 0, 34];
        b.extend(16u16.to_be_bytes());
        b.extend(max_block.to_be_bytes());
        b.extend([0; 6]);
        b.extend(((rate << 44) | ((channels - 1) << 41) | (15 << 36) | total).to_be_bytes());
        b.extend([0; 16]);
        b
    }

    /// Trama FLAC de 16 bits con subtramas literales (`num` < 128).
    fn flac_frame(num: u8, chans: &[Vec<i16>]) -> Vec<u8> {
        let n = chans[0].len();
        let mut f = vec![0xFF, 0xF8, 0x70, ((chans.len() as u8 - 1) << 4) | 0x08, num];
        f.extend(((n - 1) as u16).to_be_bytes());
        f.push(flac::crc8(&f));
        for c in chans {
            // Cabecera de subtrama (literal) y las muestras, alineadas a byte.
            f.push(0x02);
            for v in c {
                f.extend(v.to_be_bytes());
            }
        }
        let crc = flac::crc16(&f);
        f.extend(crc.to_be_bytes());
        f
    }

    /// `frames` tramas de `n` muestras y `ch` canales al azar.
    fn flac_frames(r: &mut Rng, frames: usize, n: usize, ch: usize) -> Vec<Vec<Vec<i16>>> {
        (0..frames).map(|_| (0..ch).map(|_| (0..n).map(|_| r.next() as i16).collect()).collect()).collect()
    }

    fn flac_file(frames: &[Vec<Vec<i16>>], total: u64) -> Vec<u8> {
        let ch = frames[0].len() as u64;
        let mut f = b"fLaC".to_vec();
        f.extend(streaminfo(44_100, ch, 1024, total, false));
        // Un bloque de relleno al final de los metadatos.
        f.extend([0x81, 0, 0, 5, 0, 0, 0, 0, 0]);
        for (i, fr) in frames.iter().enumerate() {
            f.extend(flac_frame(i as u8, fr));
        }
        f
    }

    fn flac_ogg(frames: &[Vec<u8>], ch: u64, comment: bool, final_granule: i64) -> Vec<u8> {
        let mut first = b"\x7fFLAC\x01\x00\x00\x01fLaC".to_vec();
        first.extend(streaminfo(44_100, ch, 1024, 0, false));
        let mut f = Vec::new();
        ogg::write_page(&mut f, 9, 0, ogg::BOS, 0, &first);
        let mut seq = 1;
        if comment {
            ogg::write_page(&mut f, 9, 1, 0, 0, &[0x04, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
            // Otro bloque de metadatos, que se salta.
            ogg::write_page(&mut f, 9, 2, 0, 0, &[0x81, 0, 0, 2, 0, 0]);
            seq = 3;
        }
        for (i, p) in frames.iter().enumerate() {
            let last = i + 1 == frames.len();
            ogg::write_page(&mut f, 9, seq, if last { ogg::EOS } else { 0 }, if last { final_granule } else { 0 }, p);
            seq += 1;
        }
        f
    }

    /// Lo que deberia salir de unas tramas FLAC de 16 bits.
    fn flac_want(frames: &[Vec<Vec<i16>>]) -> Vec<Vec<f32>> {
        (0..frames[0].len())
            .map(|c| frames.iter().flat_map(|f| f[c].iter().map(|&v| (f64::from(v) / if v < 0 { 32_768.0 } else { 32_767.0 }) as f32)).collect())
            .collect()
    }

    #[test]
    fn flac_samples_scale_like_chrome() {
        // Medido en Chrome (`getChannelData` de archivos de 8, 12, 16 y 20 bits): hasta 16 bits,
        // positivos entre 32 767 y negativos entre 32 768 tras llevarlos a 16; con mas, simetrico.
        let f = |v: i64, bits| (v as f64 * flac_scale(bits)[usize::from(v >= 0)]) as f32;
        assert_eq!(f(3, 8), 0.023_438_215_3_f64 as f32);
        assert_eq!(f(-50, 8), -0.390_625);
        assert_eq!(f(51, 12), 0.024_903_103_7_f64 as f32);
        assert_eq!(f(7795, 16), 0.237_891_778_f64 as f32);
        assert_eq!((f(32_767, 16), f(-32_768, 16), f(0, 16)), (1.0, -1.0, 0.0));
        assert_eq!(f(13_138, 20), 0.025_058_746_3_f64 as f32);
        // Igual que el WAV de 16 bits con todos los valores.
        let all: Vec<u8> = (i16::MIN..=i16::MAX).flat_map(|v| v.to_le_bytes()).collect();
        let mut w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data".to_vec();
        w.extend((all.len() as u32).to_le_bytes());
        w.extend(&all);
        let wav = rsm_webaudio::wav::decode(&w).unwrap();
        let ours: Vec<f32> = (i16::MIN..=i16::MAX).map(|v| f(i64::from(v), 16)).collect();
        assert_eq!(wav.channels[0], ours);
    }

    #[test]
    fn flac_files_decode_exactly_and_skip_broken_frames() {
        let mut r = Rng(29);
        let frames = flac_frames(&mut r, 6, 1000, 3);
        let want = flac_want(&frames);
        // El total de `STREAMINFO` no recorta nada, como en Chrome.
        let f = flac_file(&frames, 2500);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.sample_rate, 44_100.0);
        assert_eq!(d.channels, want);
        // Tras una etiqueta ID3v2 vale; tras otra basura, no.
        let mut id3 = b"ID3\x04\x00\x00\x00\x00\x00\x05abcde".to_vec();
        id3.extend(&f);
        assert_eq!(decode_all(&id3, usize::MAX).unwrap().0.channels, want);
        let mut junk = vec![0u8; 7];
        junk.extend(&f);
        assert!(Compressed::open(&junk).is_none());
        // Una trama rota se salta, con basura entre tramas; la ultima cortada no sale.
        let mut g = flac_file(&frames[..2], 0);
        let mut broken = flac_frame(2, &frames[2]);
        broken[100] ^= 0x40;
        g.extend(broken);
        g.extend([0xFF, 0xF8, 0x12, 0x34, 0, 0, 0]);
        for (i, fr) in frames.iter().enumerate().skip(3) {
            g.extend(flac_frame(i as u8, fr));
        }
        g.truncate(g.len() - 3);
        let (d, _) = decode_all(&g, usize::MAX).unwrap();
        let kept = [&frames[..2], &frames[3..5]].concat();
        assert_eq!(d.channels, flac_want(&kept));
        // Tramas que no cuadran con el flujo (otros canales): nada que dar.
        let mut h = flac_file(&frames[..1], 0);
        h.truncate(h.len() - flac_frame(0, &frames[0]).len());
        h.extend(flac_frame(0, &frames[0][..2]));
        assert!(decode_all(&h, usize::MAX).is_none());
        // Solo cabeceras, o metadatos que no acaban.
        assert!(decode_all(&flac_file(&frames, 0)[..4 + 38 + 9], usize::MAX).is_none());
        let mut open_meta = b"fLaC".to_vec();
        open_meta.extend(streaminfo(44_100, 3, 1024, 0, false));
        open_meta.extend(flac_frame(0, &frames[0]));
        assert!(Compressed::open(&open_meta).is_none());
    }

    #[test]
    fn flac_in_ogg_and_webm_uses_every_frame() {
        let mut r = Rng(31);
        let frames = flac_frames(&mut r, 5, 700, 2);
        let want = flac_want(&frames);
        let mut packets: Vec<Vec<u8>> = frames.iter().enumerate().map(|(i, f)| flac_frame(i as u8, f)).collect();
        // Un CRC-16 mal no impide usar la trama, como en Chrome.
        *packets[1].last_mut().unwrap() ^= 0xFF;
        // La posicion de granulo final no recorta.
        let (d, _) = decode_all(&flac_ogg(&packets, 2, true, 100), usize::MAX).unwrap();
        assert_eq!((d.sample_rate, &d.channels), (44_100.0, &want));
        // Sin `VORBIS_COMMENT` tras la primera cabecera no vale (como en Chrome).
        assert!(decode_all(&flac_ogg(&packets, 2, false, 0), usize::MAX).is_none());
        let mut private = b"fLaC".to_vec();
        private.extend(streaminfo(44_100, 2, 1024, 0, true));
        let (d, _) = decode_all(&webm("A_FLAC", &private, 0, 2, &packets, 0), usize::MAX).unwrap();
        assert_eq!((d.sample_rate, &d.channels), (44_100.0, &want));
        // Sin `fLaC` en `CodecPrivate`, no.
        assert!(Compressed::open(&webm("A_FLAC", &private[4..], 0, 2, &packets, 0)).is_none());
        // Una trama que no se puede leer se salta.
        packets[2].truncate(20);
        let (d, _) = decode_all(&flac_ogg(&packets, 2, true, 0), usize::MAX).unwrap();
        assert_eq!(d.channels, flac_want(&[&frames[..2], &frames[3..]].concat()));
    }

    /// Trama FLAC de 16 bits de `ch` canales constantes `v` y `n` muestras: pocos bytes y
    /// muchas muestras.
    fn flac_constant(num: u8, n: usize, ch: usize, v: i16) -> Vec<u8> {
        let mut f = vec![0xFF, 0xF8, 0x70, ((ch as u8 - 1) << 4) | 0x08, num];
        f.extend(((n - 1) as u16).to_be_bytes());
        f.push(flac::crc8(&f));
        for _ in 0..ch {
            f.push(0x00);
            f.extend(v.to_be_bytes());
        }
        let crc = flac::crc16(&f);
        f.extend(crc.to_be_bytes());
        f
    }

    #[test]
    fn flac_headers_are_checked() {
        let mut r = Rng(41);
        let frames = flac_frames(&mut r, 3, 500, 2);
        let want = flac_want(&frames);
        let f = flac_file(&frames, 0);
        // ID3v2 con pie: 10 bytes mas; un tamano que no es «syncsafe» no es una etiqueta.
        let mut id3 = b"ID3\x04\x00\x10\x00\x00\x00\x05abcde3DI\x04\x00\x10\x00\x00\x00\x05".to_vec();
        id3.extend(&f);
        assert_eq!(decode_all(&id3, usize::MAX).unwrap().0.channels, want);
        let mut bad = b"ID3\x04\x00\x00\x00\x00\x00\x85".to_vec();
        bad.resize(10 + 0x85, 0);
        bad.extend(&f);
        assert!(Compressed::open(&bad).is_none());
        let packets: Vec<Vec<u8>> = frames.iter().enumerate().map(|(i, fr)| flac_frame(i as u8, fr)).collect();
        let good = flac_ogg(&packets, 2, true, 0);
        assert_eq!(decode_all(&good, usize::MAX).unwrap().0.channels, want);
        // En Ogg, solo la version 1 de la correspondencia y un primer bloque `STREAMINFO`.
        for (off, v) in [(5, 2u8), (13, 0x01)] {
            let mut first = b"\x7fFLAC\x01\x00\x00\x01fLaC".to_vec();
            first.extend(streaminfo(44_100, 2, 1024, 0, false));
            first[off] = v;
            let mut g = Vec::new();
            ogg::write_page(&mut g, 9, 0, ogg::BOS, 0, &first);
            ogg::write_page(&mut g, 9, 1, 0, 0, &[0x84, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
            for (i, p) in packets.iter().enumerate() {
                ogg::write_page(&mut g, 9, 2 + i as u32, 0, 0, p);
            }
            assert!(decode_all(&g, usize::MAX).is_none(), "{off}");
        }
        // En WebM, solo `A_FLAC`.
        let mut private = b"fLaC".to_vec();
        private.extend(streaminfo(44_100, 2, 1024, 0, true));
        assert!(Compressed::open(&webm("A_ALAC", &private, 0, 2, &packets, 0)).is_none());
    }

    #[test]
    fn flac_work_counts_samples_and_broken_frames() {
        // Tramas de pocos bytes y 2 x 1024 muestras: el trabajo son las muestras.
        let mut f = flac_file(&flac_frames(&mut Rng(43), 1, 1024, 2), 0);
        for i in 1..40 {
            f.extend(flac_constant(i, 1024, 2, 100));
        }
        let (d, steps) = decode_all(&f, 5000).unwrap();
        assert_eq!(d.channels[0].len(), 40 * 1024);
        assert!(steps >= 12, "{steps} pasos");
        // Una trama rota cuesta como una entera aunque sea corta.
        let mut g = flac_file(&flac_frames(&mut Rng(47), 1, 1024, 2), 0);
        for i in 1..40 {
            let mut b = flac_constant(i, 1024, 2, 100);
            *b.last_mut().unwrap() ^= 1;
            g.extend(b);
        }
        let (d, steps) = decode_all(&g, 5000).unwrap();
        assert_eq!(d.channels[0].len(), 1024);
        assert!(steps >= 12, "{steps} pasos");
    }

    /// Trama FLAC mono de 16 bits y 1024 muestras con una subtrama LPC de orden 32 (todo a cero).
    fn flac_lpc32(num: u8) -> Vec<u8> {
        let mut f = vec![0xFF, 0xF8, 0x70, 0x08, num];
        f.extend(1023u16.to_be_bytes());
        f.push(flac::crc8(&f));
        let mut bits: Vec<u8> = Vec::new();
        let put = |bits: &mut Vec<u8>, v: u64, n: u32| bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
        put(&mut bits, 0, 1);
        put(&mut bits, 63, 6);
        put(&mut bits, 0, 1);
        // 32 muestras iniciales de 16 bits, precision 15, desplazamiento 0, 32 coeficientes.
        bits.extend(std::iter::repeat_n(0, 16 * 32));
        put(&mut bits, 14, 4);
        put(&mut bits, 0, 5);
        bits.extend(std::iter::repeat_n(0, 15 * 32));
        // Rice, orden de particion 0, parametro 0: un «1» por residuo 0.
        put(&mut bits, 0, 2);
        put(&mut bits, 0, 4);
        put(&mut bits, 0, 4);
        bits.extend(std::iter::repeat_n(1, 1024 - 32));
        f.extend(bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | b << (7 - i))));
        let crc = flac::crc16(&f);
        f.extend(crc.to_be_bytes());
        f
    }

    #[test]
    fn flac_lpc_work_counts_its_order() {
        // Cada muestra de una subtrama LPC de orden 32 cuesta 3 (1 + 32 / 16): 20 tramas de 1024
        // muestras y unos 260 bytes, con pasos de 5000, van de dos en dos (contando 1 por
        // muestra irian de cuatro en cuatro).
        let mut file = b"fLaC".to_vec();
        file.extend(streaminfo(44_100, 1, 1024, 0, true));
        for i in 0..20 {
            file.extend(flac_lpc32(i));
        }
        let (d, steps) = decode_all(&file, 5000).unwrap();
        assert_eq!(d.channels[0].len(), 20 * 1024);
        assert!(d.channels[0].iter().all(|&v| v == 0.0));
        assert!(steps >= 9, "{steps} pasos");
    }

    #[test]
    fn flac_steps_are_bounded_and_grow_within_the_room() {
        let mut r = Rng(37);
        let frames = flac_frames(&mut r, 40, 1024, 2);
        let f = flac_file(&frames, 0);
        // 2048 muestras por trama: con un trabajo de 5000, dos tramas por paso como mucho.
        let (d, steps) = decode_all(&f, 5000).unwrap();
        assert_eq!(d.channels, flac_want(&frames));
        assert!(steps >= 20, "{steps} pasos");
        // Basura larga: la busqueda de la siguiente trama tambien va por pasos.
        let mut g = flac_file(&frames[..1], 0);
        g.extend(vec![0x55; 1 << 20]);
        g.extend(flac_frame(1, &frames[1]));
        let (d, steps) = decode_all(&g, 5000).unwrap();
        assert_eq!(d.channels[0].len(), 2048);
        assert!(steps >= (1 << 20) / 5000, "{steps} pasos");
        let need = 40 * 1024 * 2 * 4;
        let start = flac_cost(&flac::parse_metadata(&f[4..], 8).unwrap().0);
        let run = |room: usize| {
            let mut c = Compressed::open(&f).unwrap();
            assert_eq!(c.bytes(), 0);
            loop {
                let left = room.saturating_sub(c.bytes());
                match c.step(&f, 1, left) {
                    Step::More => assert!(c.bytes() <= room, "{} > {room}", c.bytes()),
                    Step::Done => return Some(c.finish().bytes()),
                    Step::Failed => return None,
                }
            }
        };
        assert_eq!(run(need + start), Some(need));
        assert_eq!(run(need + start - 8), None);
        assert_eq!(run(start - 1), None);
    }

    #[test]
    fn hostile_files_never_panic_and_always_end() {
        let mut r = Rng(23);
        let packets: Vec<Vec<u8>> = (0..12).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 100, 0, 1, 1, &[]);
        let surround = opus_head(6, 0, 1, 4, 2, &[0, 4, 1, 2, 3, 5]);
        let ms: Vec<Vec<u8>> = (0..4).map(|_| multistream(&mut r, 4, 2)).collect();
        let bases = [
            webm("A_OPUS", &head, 3_000_000, 2, &packets, 5_000_000),
            ogg_file(&head, &packets, 11_000),
            ogg_file(&surround, &ms, 4000),
            webm("A_OPUS", &surround, 0, 6, &ms, 0),
            flac_file(&flac_frames(&mut r, 4, 300, 2), 0),
            flac_ogg(&flac_frames(&mut r, 4, 300, 1).iter().enumerate().map(|(i, f)| flac_frame(i as u8, f)).collect::<Vec<_>>(), 1, true, 0),
            [lame_frame(false, 100, 900), (0..10).map(|i| mp3_frame(i % 4 == 3, i, i % 5 == 4)).collect::<Vec<_>>().concat()].concat(),
            vorbis_ogg(&vorbis_headers(2, 44_100), &vorbis_packets(&mut r, 2, 12), 0, 0),
            webm("A_VORBIS", &xiph(&vorbis_headers(3, 22_050)), 1_000_000, 3, &vorbis_packets(&mut r, 3, 8), 300_000),
        ];
        for (b, base) in bases.iter().enumerate() {
            // Vorbis, como Chrome, puede dar valores no finitos (libros con valores enormes).
            let vorbis = b >= bases.len() - 2;
            for _ in 0..1500 {
                let mut f = base.clone();
                for _ in 0..(r.next() % 6 + 1) {
                    let at = r.next() as usize % f.len();
                    f[at] = r.next() as u8;
                }
                if r.next().is_multiple_of(3) {
                    f.truncate(r.next() as usize % f.len());
                }
                let Some(mut c) = Compressed::open(&f) else { continue };
                let mut steps = 0;
                while c.step(&f, 1 + r.next() as usize % 5000, 64 << 20) == Step::More {
                    steps += 1;
                    assert!(steps < 100_000);
                }
                let d = c.finish();
                assert!(vorbis || d.channels.iter().all(|ch| ch.iter().all(|v| v.is_finite())));
            }
        }
    }

    /// Escritor de bits de Vorbis (del menos significativo al mas).
    #[derive(Default)]
    struct Lsb {
        out: Vec<u8>,
        bit: usize,
    }

    impl Lsb {
        fn put(&mut self, v: u64, n: u32) {
            for i in 0..n {
                if self.bit.is_multiple_of(8) {
                    self.out.push(0);
                }
                if (v >> i) & 1 == 1 {
                    *self.out.last_mut().unwrap() |= 1 << (self.bit % 8);
                }
                self.bit += 1;
            }
        }
    }

    /// Cabeceras de un Vorbis sencillo con bloques de 64: un libro escalar de dos entradas (valores
    /// -1 y 1), suelo 1 de dos puntos, residuo 1 de una particion de 32 y un modo.
    fn vorbis_headers(channels: usize, rate: u32) -> [Vec<u8>; 3] {
        let mut id = b"\x01vorbis\0\0\0\0".to_vec();
        id.push(channels as u8);
        id.extend(rate.to_le_bytes());
        id.extend([0; 12]);
        id.extend([0x66, 1]);
        let comment = b"\x03vorbis\0\0\0\0\0\0\0\0\x01".to_vec();
        let mut w = Lsb::default();
        for &b in b"\x05vorbis" {
            w.put(u64::from(b), 8);
        }
        w.put(0, 8);
        // Libro: dimension 1, dos entradas de longitud 1, valores -1 + 2 * (0 o 1).
        w.put(0x56_4342, 24);
        w.put(1, 16);
        w.put(2, 24);
        w.put(0, 1);
        w.put(0, 1);
        w.put(0, 5);
        w.put(0, 5);
        w.put(1, 4);
        w.put(0x8000_0000 | 788 << 21 | 1, 32);
        w.put(789 << 21 | 1, 32);
        w.put(0, 4);
        w.put(0, 1);
        w.put(0, 1);
        w.put(1, 1);
        // Transformadas de tiempo: una, a cero.
        w.put(0, 6);
        w.put(0, 16);
        // Suelo 1 sin particiones, multiplicador 1, X de 6 bits.
        w.put(0, 6);
        w.put(1, 16);
        w.put(0, 5);
        w.put(0, 2);
        w.put(6, 4);
        // Residuo 1: de 0 a 32, particion de 32, una clase, libro de clases 0, pasada 0 con el 0.
        w.put(0, 6);
        w.put(1, 16);
        w.put(0, 24);
        w.put(32, 24);
        w.put(31, 24);
        w.put(0, 6);
        w.put(0, 8);
        w.put(1, 3);
        w.put(0, 1);
        w.put(0, 8);
        // Un mapeo sin acoplar, un submapa; un modo corto.
        w.put(0, 6);
        w.put(0, 16);
        w.put(0, 1);
        w.put(0, 1);
        w.put(0, 2);
        w.put(0, 8);
        w.put(0, 8);
        w.put(0, 8);
        w.put(0, 6);
        w.put(0, 1);
        w.put(0, 16);
        w.put(0, 16);
        w.put(0, 8);
        w.put(1, 1);
        [id, comment, w.out]
    }

    /// Paquetes de audio al azar para [`vorbis_headers`]: 32 muestras cada uno (el primero, ninguna).
    fn vorbis_packets(r: &mut Rng, channels: usize, n: usize) -> Vec<Vec<u8>> {
        (0..n)
            .map(|_| {
                let mut w = Lsb::default();
                w.put(0, 1);
                for _ in 0..channels {
                    w.put(1, 1);
                    w.put(u64::from(150 + r.next() % 100), 8);
                    w.put(u64::from(150 + r.next() % 100), 8);
                }
                for _ in 0..channels {
                    w.put(0, 1);
                    w.put(u64::from(r.next()), 32);
                }
                w.out
            })
            .collect()
    }

    /// Lo que da `vorbis::Decoder` con los paquetes uno tras otro: canales en el orden de Vorbis.
    fn vorbis_direct(h: &[Vec<u8>; 3], packets: &[Vec<u8>]) -> Vec<Vec<f32>> {
        let id = vorbis::Ident::parse(&h[0]).unwrap();
        let mut d = vorbis::Decoder::new(id, vorbis::Setup::parse(&id, &h[2]).unwrap());
        let mut out = vec![Vec::new(); id.channels];
        for p in packets {
            let n = d.decode(p).unwrap_or(0);
            for (c, o) in out.iter_mut().enumerate() {
                o.extend_from_slice(&d.channel(c)[..n]);
            }
        }
        out
    }

    /// Ogg Vorbis con una pagina por paquete: granulos con las muestras de cada uno mas `offset`, y
    /// `end` mas en la ultima.
    fn vorbis_ogg(h: &[Vec<u8>; 3], packets: &[Vec<u8>], offset: i64, end: i64) -> Vec<u8> {
        let mut f = Vec::new();
        for (i, x) in h.iter().enumerate() {
            ogg::write_page(&mut f, 3, i as u32, if i == 0 { ogg::BOS } else { 0 }, 0, x);
        }
        for (i, p) in packets.iter().enumerate() {
            let last = i + 1 == packets.len();
            let g = 32 * i as i64 + offset + if last { end } else { 0 };
            ogg::write_page(&mut f, 3, 3 + i as u32, if last { ogg::EOS } else { 0 }, g, p);
        }
        f
    }

    /// `CodecPrivate` de Matroska con las tres cabeceras (encaje de Xiph).
    fn xiph(h: &[Vec<u8>; 3]) -> Vec<u8> {
        let mut v = vec![2u8];
        for x in &h[..2] {
            v.extend(std::iter::repeat_n(255, x.len() / 255));
            v.push((x.len() % 255) as u8);
        }
        for x in h {
            v.extend(x);
        }
        v
    }

    #[test]
    fn vorbis_in_ogg_matches_direct_decoding_and_granules_trim_like_chrome() {
        let mut r = Rng(31);
        let h = vorbis_headers(2, 44_100);
        let packets = vorbis_packets(&mut r, 2, 20);
        let all = vorbis_direct(&h, &packets);
        assert_eq!(all[0].len(), 19 * 32);
        assert!(all[0].iter().any(|v| v.abs() > 1e-3));
        let got = |offset, end| decode_all(&vorbis_ogg(&h, &packets, offset, end), usize::MAX).map(|(d, _)| d);
        let d = got(0, 0).unwrap();
        assert_eq!((d.sample_rate, &d.channels), (44_100.0, &all));
        // Medido en Chrome: la ultima posicion de granulo quita del final, como mucho el ultimo
        // paquete; una mayor no anade nada.
        assert_eq!(got(0, -20).unwrap().channels[0], all[0][..all[0].len() - 20]);
        assert_eq!(got(0, -1000).unwrap().channels[0], all[0][..all[0].len() - 32]);
        assert_eq!(got(0, 700).unwrap().channels, all);
        // La primera, si es menor que lo decodificado, quita del principio (aunque pase del primer
        // paquete con muestras); si es mayor no cambia nada.
        assert_eq!(got(-40, 0).unwrap().channels[1], all[1][40..]);
        assert_eq!(got(-300, 0).unwrap().channels[1], all[1][300..]);
        assert_eq!(got(1000, 0).unwrap().channels, all);
        assert!(got(-10_000, 0).is_none());
    }

    #[test]
    fn vorbis_in_webm_trims_codec_delay_and_discard_padding_at_its_rate() {
        let mut r = Rng(37);
        let h = vorbis_headers(1, 22_050);
        let packets = vorbis_packets(&mut r, 1, 30);
        let all = vorbis_direct(&h, &packets);
        let got = |delay, pad| decode_all(&webm("A_VORBIS", &xiph(&h), delay, 1, &packets, pad), usize::MAX).unwrap().0;
        let d = got(0, 0);
        assert_eq!((d.sample_rate, &d.channels), (22_050.0, &all));
        // Medido en Chrome: redondeado a la muestra mas cercana a la frecuencia del flujo (sin
        // pasar por la escala de tiempo del archivo, al contrario que Opus).
        let ns = |n: f64| (n * 1e9 / 22_050.0) as u64;
        assert_eq!(got(ns(10.4), 0).channels[0], all[0][10..]);
        assert_eq!(got(ns(10.6), 0).channels[0], all[0][11..]);
        assert_eq!(got(0, ns(7.0) as i64 + 1).channels[0], all[0][..all[0].len() - 7]);
        // Los canales y la frecuencia son los de la cabecera, no los de la pista.
        let w = webm("A_VORBIS", &xiph(&h), 0, 2, &packets, 0);
        assert_eq!(decode_all(&w, usize::MAX).unwrap().0.channels, all);
    }

    #[test]
    fn vorbis_channels_go_in_chrome_order() {
        let mut r = Rng(41);
        for ch in 1..=8 {
            let h = vorbis_headers(ch, 48_000);
            let packets = vorbis_packets(&mut r, ch, 6);
            let all = vorbis_direct(&h, &packets);
            let d = decode_all(&vorbis_ogg(&h, &packets, 0, 0), usize::MAX).unwrap().0;
            for (i, o) in d.channels.iter().enumerate() {
                assert_eq!(o, &all[ORDER[ch][i]], "{ch} {i}");
            }
        }
        // Seis: L, C, R, traseros y LFE de Vorbis pasan a L, R, C, LFE y traseros.
        assert_eq!(ORDER[6], [0, 2, 1, 5, 3, 4]);
    }

    #[test]
    fn vorbis_headers_and_broken_packets() {
        let mut r = Rng(43);
        let h = vorbis_headers(2, 44_100);
        let mut packets = vorbis_packets(&mut r, 2, 10);
        let all = vorbis_direct(&h, &packets);
        // Un paquete vacio, uno que no es de audio y uno cortado: los dos primeros se saltan sin
        // cambiar el estado y el ultimo da lo que se pueda leer (como Chrome).
        packets.insert(4, Vec::new());
        packets.insert(6, vec![1, 2, 3]);
        let d = decode_all(&vorbis_ogg(&h, &packets, 0, 0), usize::MAX).unwrap().0;
        assert_eq!(d.channels, all);
        // Comentario o configuracion que no valen, configuracion que no cabe y encaje roto.
        let mut bad = h.clone();
        bad[1][0] = 4;
        assert!(decode_all(&vorbis_ogg(&bad, &packets, 0, 0), usize::MAX).is_none());
        let mut bad = h.clone();
        bad[2].truncate(20);
        assert!(decode_all(&vorbis_ogg(&bad, &packets, 0, 0), usize::MAX).is_none());
        let f = vorbis_ogg(&h, &packets, 0, 0);
        let mut c = Compressed::open(&f).unwrap();
        while c.step(&f, usize::MAX, 64 << 10) == Step::More {}
        assert!(c.finish().channels.is_empty());
        let mut x = xiph(&h);
        x[1] = 200;
        assert!(decode_all(&webm("A_VORBIS", &x, 0, 2, &packets, 0), usize::MAX).is_none());
        assert!(Compressed::open(&webm("A_VORBIS", &x[..3], 0, 2, &packets, 0)).is_none());
    }

    #[test]
    fn vorbis_work_counts_blocks_and_setup() {
        let mut r = Rng(47);
        let h = vorbis_headers(8, 44_100);
        let packets = vorbis_packets(&mut r, 8, 40);
        let f = vorbis_ogg(&h, &packets, 0, 0);
        // Cada paquete, al menos 8 canales por 32 muestras: con 1000 de trabajo, como mucho cuatro
        // por paso.
        let (d, steps) = decode_all(&f, 1000).unwrap();
        assert_eq!(d.channels[0].len(), 39 * 32);
        assert!(steps >= 10, "{steps} pasos");
        // Su memoria se cuenta al crearlo: bloques, configuracion y las muestras de un paquete; y
        // crearlo es trabajo (el paso acaba ahi, sin decodificar).
        let mut c = Compressed::open(&f).unwrap();
        while c.bytes() == 0 {
            assert_eq!(c.step(&f, 1000, usize::MAX), Step::More);
        }
        assert!(c.out[0].is_empty());
        let id = vorbis::Ident::parse(&h[0]).unwrap();
        let setup = vorbis::Setup::parse(&id, &h[2]).unwrap().bytes();
        assert!(c.bytes() >= vorbis::Decoder::bytes_for(&id) + setup + vorbis::MAX_PACKET_SAMPLES * 8 * 4);
        // En WebM tambien: la configuracion va en `CodecPrivate` y se crea en el primer paso.
        let w = webm("A_VORBIS", &xiph(&h), 0, 8, &packets, 0);
        let mut c = Compressed::open(&w).unwrap();
        assert_eq!(c.step(&w, 1000, usize::MAX), Step::More);
        assert!(c.bytes() > 0);
        assert!(c.out[0].is_empty());
    }

    #[test]
    fn vorbis_needs_exactly_the_room_it_counts() {
        let mut r = Rng(53);
        let h = vorbis_headers(2, 44_100);
        let packets = vorbis_packets(&mut r, 2, 4);
        for f in [vorbis_ogg(&h, &packets, 0, 0), webm("A_VORBIS", &xiph(&h), 0, 2, &packets, 0)] {
            // Con `room`, si el decodificador cabe o no (sin desbordar nunca la resta).
            let starts = |room: usize| {
                let mut c = Compressed::open(&f).unwrap();
                while c.bytes() == 0 {
                    if c.step(&f, 1, room) != Step::More || c.bytes() > 0 {
                        break;
                    }
                }
                c.bytes()
            };
            assert!(starts(usize::MAX) > 0);
            // El menor sitio con el que empieza; alrededor, ni un byte de mas ni restas que se pasen.
            let (mut lo, mut hi) = (0, 64 << 20);
            while hi - lo > 1 {
                let mid = (lo + hi) / 2;
                if starts(mid) > 0 { hi = mid } else { lo = mid }
            }
            let id = vorbis::Ident::parse(&h[0]).unwrap();
            let setup = vorbis::Setup::parse(&id, &h[2]).unwrap().bytes();
            assert_eq!(hi, vorbis::Decoder::bytes_for(&id) + VORBIS_STATE + setup);
            for room in hi - 3000..hi + 3000 {
                assert_eq!(starts(room) > 0, room >= hi, "{room}");
            }
        }
    }
}
