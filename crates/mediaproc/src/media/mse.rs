//! Pistas de un reproductor de Media Source Extensions dentro del proceso de medios.
//!
//! El renderer ya demultiplexo lo que la pagina anadio y decidio que se queda (marcas de tiempo,
//! ventanas de anadido, sustituciones, expulsion por cuota); aqui solo se guardan las muestras
//! en orden de decodificacion y se entregan al reproductor desde donde toque tras cada salto.
//! Lo que llega se valida igual: el navegador lo reenvia, pero viene de una pagina.

use super::opus::{ADec, SoftFlac, SoftMp3, SoftOpus, SoftVorbis};
use rsm_media::fmp4;
use rsm_protocol::{MseFrame, MseOp, MseTrack};
use rsm_sys::media::{AudioDecoder, Demuxed, Packet, StreamKind, VideoDecoder};
use std::io;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Bytes de muestras guardados como mucho (la pagina tiene su cuota; esto es el tope duro).
const MAX_BYTES: usize = 512 << 20;
/// Bytes recibidos que aun no forman muestra.
const MAX_PENDING: usize = 64 << 20;
/// Muestras por pista.
const MAX_FRAMES: usize = 1 << 20;
/// Tras un salto, distancia maxima a la que se acepta empezar por una muestra posterior.
const SNAP: i64 = 5_000_000;
/// Espera por datos antes de devolver el control al reproductor.
const WAIT: Duration = Duration::from_millis(50);
/// Configuraciones guardadas por pista: la actual, la del decodificador y las que aun usa alguna
/// muestra (una por cada cambio de calidad que siga en el bufer).
const MAX_CONFIGS: usize = 32;
/// Opus tras un salto: se decodifica desde 80 ms antes (el `SeekPreRoll` de WebM que pone todo
/// codificador, RFC 7845) para que el decodificador converja; el reproductor descarta lo
/// anterior al punto pedido. Chrome hace lo mismo.
const OPUS_PREROLL: i64 = 800_000;

struct Stored {
    pts: i64,
    dts: i64,
    duration: i64,
    key: bool,
    /// Lo que sobra al final de la muestra decodificada (100 ns).
    discard: i64,
    /// Configuracion con la que se anadio (segmento de inicializacion vigente entonces).
    config: u32,
    data: Box<[u8]>,
}

/// Lo que dice un segmento de inicializacion de una pista.
struct Config {
    serial: u32,
    cfg: MseTrack,
    /// Longitud de las NAL y conjuntos de parametros: SPS/PPS (H.264) o VPS/SPS/PPS (HEVC).
    avc: Option<(usize, Vec<Vec<u8>>)>,
}

struct Track {
    id: u32,
    video: bool,
    /// Configuraciones que aun hacen falta, de la mas antigua a la mas nueva.
    configs: Vec<Config>,
    /// La de las muestras que se anaden ahora.
    current: u32,
    /// La del decodificador del reproductor: la de las ultimas muestras entregadas.
    given: u32,
    /// En orden de decodificacion.
    frames: Vec<Stored>,
    /// Siguiente muestra que se entrega.
    next: usize,
    pending: Vec<u8>,
    /// Salto pendiente de resolver cuando haya datos.
    seek: Option<i64>,
    /// Tras un salto ya resuelto: hasta este instante no se entregan las muestras H.264 que no son
    /// de referencia (el reproductor las decodificaria solo para tirarlas). Con las muestras ya
    /// entregadas desde el salto.
    skip: Option<(i64, u32)>,
    end_sent: bool,
}

impl Track {
    fn config(&self, serial: u32) -> Option<&Config> {
        self.configs.iter().find(|c| c.serial == serial)
    }

    /// Configuracion del decodificador.
    fn given(&self) -> Option<&Config> {
        self.config(self.given)
    }

    /// Longitud de las NAL de una muestra H.264 (`None` con HEVC, cuyas NAL son otras).
    fn nal_length(&self, f: &Stored) -> Option<usize> {
        self.config(f.config).filter(|c| c.cfg.codec != rsm_protocol::MSE_CODEC_HEVC)?.avc.as_ref().map(|a| a.0)
    }
}

#[derive(Default)]
struct State {
    tracks: Vec<Track>,
    ended: bool,
    closed: bool,
    bytes: usize,
    /// Tramos seguidos de imagen ([`video_runs`]); `None` si cambio algo desde que se calcularon.
    runs: Option<Vec<(i64, i64)>>,
}

/// Lo que la pagina anadio, compartido entre el hilo del canal y el del reproductor.
#[derive(Default)]
pub struct Store {
    st: Mutex<State>,
    cv: Condvar,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Frecuencia y canales de un AudioSpecificConfig (los de la caja `mp4a` suelen mentir con
/// HE-AAC).
fn aac_format(asc: &[u8]) -> Option<(u32, u32)> {
    const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
    let bits = (u32::from(*asc.first()?) << 8) | u32::from(*asc.get(1)?);
    let index = ((bits >> 7) & 0xF) as usize;
    let channels = (bits >> 3) & 0xF;
    Some((*RATES.get(index)?, channels)).filter(|f| f.1 > 0)
}

impl Store {
    pub fn close(&self) {
        lock(&self.st).closed = true;
        self.cv.notify_all();
    }

    /// Aplica lo que manda la pagina. Un error deja el reproductor en error de decodificacion.
    pub fn apply(&self, op: MseOp) -> Result<(), &'static str> {
        let mut g = lock(&self.st);
        let st = &mut *g;
        st.runs = None;
        match op {
            MseOp::Tracks { tracks } => {
                for t in tracks {
                    if t.codec == rsm_protocol::MSE_CODEC_VP9 && (t.a == 0 || t.b == 0 || t.a > rsm_media::vp9::MAX_SIDE || t.b > rsm_media::vp9::MAX_SIDE) {
                        return Err("tamano de VP9 invalido");
                    }
                    let avc = match (t.video, t.codec) {
                        (true, rsm_protocol::MSE_CODEC_H264) => Some(fmp4::avc_parameter_sets(&t.config.0).ok_or("avcC invalido")?),
                        (true, rsm_protocol::MSE_CODEC_HEVC) => Some(fmp4::hevc_parameter_sets(&t.config.0).ok_or("hvcC invalido")?),
                        (false, rsm_protocol::MSE_CODEC_HEVC) => return Err("audio HEVC"),
                        _ => None,
                    };
                    match st.tracks.iter_mut().find(|x| x.id == t.id) {
                        Some(x) if x.video != t.video => return Err("una pista cambio de clase"),
                        Some(x) => {
                            if x.config(x.current).is_none_or(|c| c.cfg != t) {
                                // Las muestras ya anadidas conservan la suya: el decodificador cambia
                                // justo antes de la primera muestra con esta.
                                let serial = x.current.wrapping_add(1);
                                x.configs.push(Config { serial, cfg: t, avc });
                                x.current = serial;
                                prune_configs(x);
                                if x.configs.len() > MAX_CONFIGS {
                                    return Err("demasiadas configuraciones");
                                }
                            }
                        }
                        None => {
                            if st.tracks.len() >= rsm_protocol::MAX_MSE_TRACKS {
                                return Err("demasiadas pistas");
                            }
                            let (id, video) = (t.id, t.video);
                            st.tracks.push(Track {
                                id,
                                video,
                                configs: vec![Config { serial: 0, cfg: t, avc }],
                                current: 0,
                                given: 0,
                                frames: Vec::new(),
                                next: 0,
                                pending: Vec::new(),
                                seek: None,
                                skip: None,
                                end_sent: false,
                            })
                        }
                    }
                }
            }
            MseOp::Data { track, data } => {
                let t = st.tracks.iter_mut().find(|x| x.id == track).ok_or("pista desconocida")?;
                if t.pending.len() + data.0.len() > MAX_PENDING {
                    return Err("demasiados datos sin muestra");
                }
                t.pending.extend_from_slice(&data.0);
            }
            MseOp::Frames { track, frames } => {
                let t = st.tracks.iter_mut().find(|x| x.id == track).ok_or("pista desconocida")?;
                // Los bytes consumidos se quitan de una vez al final: uno a uno, cada quite moveria
                // todo lo que queda.
                let mut added = 0usize;
                for MseFrame { pts, dts, duration, size, key, discard } in frames {
                    let size = size as usize;
                    if size > t.pending.len() - added {
                        return Err("muestra sin datos");
                    }
                    if t.frames.len() >= MAX_FRAMES {
                        return Err("demasiadas muestras");
                    }
                    let data: Box<[u8]> = t.pending[added..added + size].into();
                    added += size;
                    let at = t.frames.partition_point(|f| f.dts <= dts);
                    if at < t.next && t.seek.is_none() {
                        t.next += 1;
                    }
                    t.frames.insert(at, Stored { pts, dts, duration, key: key || !t.video, discard, config: t.current, data });
                    t.end_sent = false;
                }
                t.pending.drain(..added);
                st.bytes += added;
                if st.bytes > MAX_BYTES {
                    return Err("demasiados datos guardados");
                }
            }
            MseOp::Remove { track, start, end } => {
                let t = st.tracks.iter_mut().find(|x| x.id == track).ok_or("pista desconocida")?;
                let mut gone = vec![false; t.frames.len()];
                let mut last = None;
                for (i, f) in t.frames.iter().enumerate() {
                    if f.pts >= start && f.pts < end {
                        gone[i] = true;
                        last = Some(i);
                    }
                }
                // Lo que se decodifica a partir de lo quitado, hasta el siguiente fotograma clave.
                if let Some(l) = last {
                    for i in l + 1..t.frames.len() {
                        if t.frames[i].key {
                            break;
                        }
                        gone[i] = true;
                    }
                }
                let before = gone[..t.next.min(gone.len())].iter().filter(|g| **g).count();
                let mut i = 0;
                let mut freed = 0;
                t.frames.retain(|f| {
                    let keep = !gone[i];
                    i += 1;
                    if !keep {
                        freed += f.data.len();
                    }
                    keep
                });
                t.next -= before;
                prune_configs(t);
                st.bytes -= freed.min(st.bytes);
            }
            MseOp::End { ended } => {
                st.ended = ended;
                for t in &mut st.tracks {
                    t.end_sent = false;
                }
            }
        }
        drop(g);
        self.cv.notify_all();
        Ok(())
    }

    /// Fin del tramo de imagen en el que esta `at` mientras la pagina aun pueda anadir mas: el
    /// reloj no debe pasar de ahi ([`rsm_media::shared::Control::video_limit`]). `None` si ya no
    /// llegara nada, si no hay video o si `at` no cae en ningun tramo.
    pub fn video_limit(&self, at: i64) -> Option<i64> {
        let mut g = lock(&self.st);
        let State { tracks, ended, closed, runs, .. } = &mut *g;
        if *ended || *closed {
            return None;
        }
        let t = tracks.iter().find(|t| t.video)?;
        runs.get_or_insert_with(|| video_runs(t)).iter().find(|r| r.0 <= at + SNAP && at <= r.1).map(|r| r.1)
    }

    /// Espera a conocer las pistas (llegan justo detras de la apertura). `false` si se cerro.
    pub fn wait_tracks(&self) -> bool {
        let mut g = lock(&self.st);
        for _ in 0..200 {
            if g.closed {
                return false;
            }
            if !g.tracks.is_empty() {
                return true;
            }
            g = self.cv.wait_timeout(g, WAIT).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
        }
        false
    }

    /// Flujos: numero y clase.
    pub fn streams(&self) -> Vec<(u32, StreamKind)> {
        lock(&self.st).tracks.iter().map(|t| (t.id, if t.video { StreamKind::Video } else { StreamKind::Audio })).collect()
    }

    /// Decodificador por software: solo H.264 (HEVC solo en el proceso de GPU). Con baja latencia:
    /// lo que la pagina ha anadido sale entero sin esperar a mas entrada, y el reloj llega al final
    /// de la imagen como en Chrome (tambien en directo).
    pub fn video_decoder(&self, id: u32) -> io::Result<VideoDecoder> {
        match self.video_config(id).ok_or_else(|| invalid("pista de video sin configuracion"))? {
            (false, w, h, header) => VideoDecoder::h264(w, h, &header, true),
            (true, ..) => Err(io::Error::new(io::ErrorKind::Unsupported, "HEVC solo se decodifica por hardware")),
        }
    }

    /// Si es HEVC, tamano y conjuntos de parametros con codigos de inicio de una pista de video:
    /// los de las muestras que se entregan ahora (tras cada [`Demuxed::FormatChanged`], los de
    /// las siguientes).
    pub fn video_config(&self, id: u32) -> Option<(bool, u32, u32, Vec<u8>)> {
        let g = lock(&self.st);
        let c = g.tracks.iter().find(|t| t.id == id && t.video)?.given()?;
        if !matches!(c.cfg.codec, rsm_protocol::MSE_CODEC_H264 | rsm_protocol::MSE_CODEC_HEVC) {
            return None;
        }
        let mut header = Vec::new();
        if let Some((_, sets)) = &c.avc {
            fmp4::avc_to_annexb(&[], 4, sets, &mut header)?;
        }
        Some((c.cfg.codec == rsm_protocol::MSE_CODEC_HEVC, c.cfg.a, c.cfg.b, header))
    }

    /// Proporcion de los pixeles de una pista de video (la configuracion de las muestras que se
    /// entregan ahora).
    pub fn video_par(&self, id: u32) -> Option<(u32, u32)> {
        let g = lock(&self.st);
        let c = g.tracks.iter().find(|t| t.id == id && t.video)?.given()?;
        Some((c.cfg.par_h, c.cfg.par_v))
    }

    /// Tamano de una pista VP9 (la configuracion de las muestras que se entregan ahora); `None`
    /// si no es VP9.
    pub fn vp9_config(&self, id: u32) -> Option<(u32, u32)> {
        let g = lock(&self.st);
        let c = g.tracks.iter().find(|t| t.id == id && t.video)?.given()?;
        (c.cfg.codec == rsm_protocol::MSE_CODEC_VP9).then_some((c.cfg.a, c.cfg.b))
    }

    /// AAC con el decodificador del sistema; Opus y FLAC con los propios.
    pub fn audio_decoder(&self, id: u32) -> io::Result<ADec> {
        let (codec, rate, channels, config) = {
            let g = lock(&self.st);
            let c = g.tracks.iter().find(|t| t.id == id && !t.video).and_then(Track::given).ok_or_else(|| invalid("pista de audio inexistente"))?;
            let (rate, channels) = aac_format(&c.cfg.config.0).unwrap_or((c.cfg.a, c.cfg.b));
            (c.cfg.codec, rate, channels, c.cfg.config.0.clone())
        };
        if codec == rsm_protocol::MSE_CODEC_OPUS {
            return SoftOpus::new(&config).map(|d| ADec::Opus(Box::new(d)));
        }
        if codec == rsm_protocol::MSE_CODEC_VORBIS {
            return SoftVorbis::new(&config).map(|d| ADec::Vorbis(Box::new(d)));
        }
        if codec == rsm_protocol::MSE_CODEC_MP3 {
            return SoftMp3::new(rate, channels).map(|d| ADec::Mp3(Box::new(d)));
        }
        if codec == rsm_protocol::MSE_CODEC_FLAC {
            return SoftFlac::new(&config).map(|d| ADec::Flac(Box::new(d)));
        }
        AudioDecoder::aac(rate, channels, &config).map(ADec::System)
    }

    /// Desde donde seguir tras saltar a `ticks`; se resuelve cuando haya datos alli.
    pub fn seek(&self, ticks: i64) {
        let mut g = lock(&self.st);
        for t in &mut g.tracks {
            t.seek = Some(ticks);
            t.skip = None;
            t.end_sent = false;
        }
    }

    /// Como [`Self::seek`], solo para la pista `id`.
    pub fn seek_track(&self, id: u32, ticks: i64) {
        let mut g = lock(&self.st);
        if let Some(t) = g.tracks.iter_mut().find(|t| t.id == id) {
            (t.seek, t.skip, t.end_sent) = (Some(ticks), None, false);
        }
    }

    /// Siguiente muestra del flujo `id`, esperando un poco si aun no hay.
    ///
    /// No marca el reloj como bloqueado cuando no la hay: el reproductor pide por delante y puede
    /// tener aun fotogramas sin mostrar (en la GPU llegan despues), que con el reloj parado no
    /// tocarian nunca. El reloj para donde acaba la imagen ([`Self::video_limit`]) o al quedarse
    /// sin nada que mostrar; el sonido, al vaciarse su anillo.
    pub fn read(&self, id: u32) -> io::Result<Demuxed> {
        self.read_within(id, false)
    }

    /// Como [`Self::read`], sin esperar a que llegue lo que falta.
    pub fn try_read(&self, id: u32) -> io::Result<Demuxed> {
        self.read_within(id, true)
    }

    fn read_within(&self, id: u32, mut waited: bool) -> io::Result<Demuxed> {
        let mut g = lock(&self.st);
        loop {
            if g.closed {
                return Ok(Demuxed::Gap);
            }
            let ended = g.ended;
            let t = g.tracks.iter_mut().find(|t| t.id == id).ok_or_else(|| invalid("pista inexistente"))?;
            if let Some(next) = next(t, ended)? {
                return Ok(next);
            }
            if waited {
                return Ok(Demuxed::Gap);
            }
            waited = true;
            g = self.cv.wait_timeout(g, WAIT).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
        }
    }
}

/// Tramos seguidos de una pista en orden de presentacion. Un hueco de menos de [`SNAP`] no corta
/// el tramo: el reproductor lo cruza entregando la muestra siguiente, como antes de haber tope.
fn video_runs(t: &Track) -> Vec<(i64, i64)> {
    let mut spans: Vec<(i64, i64)> = t.frames.iter().map(|f| (f.pts, f.pts.saturating_add(f.duration.max(0)))).collect();
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (start, end) in spans {
        match out.last_mut() {
            Some(l) if start <= l.1.saturating_add(SNAP) => l.1 = l.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Lo siguiente de una pista, si ya lo hay: una muestra, el fin o un cambio de configuracion.
fn next(t: &mut Track, ended: bool) -> io::Result<Option<Demuxed>> {
    let id = t.id;
    if let Some(at) = t.seek
        && let Some(i) = resolve(t, at, ended)
    {
        t.next = preroll(t, i, at);
        t.seek = None;
        t.skip = t.video.then_some((at, 0));
    }
    if t.seek.is_some() {
        return Ok(None);
    }
    skip_disposable(t);
    if let Some(f) = t.frames.get(t.next) {
        // Otra calidad (u otro codec): el reproductor vacia el decodificador que tiene y crea
        // otro con la configuracion de esta muestra antes de pedirla de nuevo.
        if f.config != t.given {
            t.given = f.config;
            return Ok(Some(Demuxed::FormatChanged(id)));
        }
        t.next += 1;
        if let Some((_, n)) = &mut t.skip {
            *n += 1;
        }
        let config = t.config(f.config);
        // VP9 dice cuales son clave; el audio, todo.
        let vp9 = config.is_some_and(|c| c.cfg.codec == rsm_protocol::MSE_CODEC_VP9);
        let packet = match config.and_then(|c| c.avc.as_ref()) {
            Some((length, sets)) => {
                let mut out = Vec::with_capacity(f.data.len() + 64);
                let prefix: &[Vec<u8>] = if f.key { sets } else { &[] };
                fmp4::avc_to_annexb(&f.data, *length, prefix, &mut out).ok_or_else(|| invalid("NAL de H.264 mal formada"))?;
                Packet::new(id, &out, f.pts, f.duration, f.key)?
            }
            None => {
                let mut p = Packet::new(id, &f.data, f.pts, f.duration, f.key || !vp9)?;
                p.discard = f.discard;
                p
            }
        };
        return Ok(Some(Demuxed::Packet(packet)));
    }
    if ended && !t.end_sent {
        t.end_sent = true;
        return Ok(Some(Demuxed::StreamEnd(id)));
    }
    Ok(None)
}

/// Olvida las configuraciones que ya no usa nadie: ni las muestras guardadas, ni las que se
/// anaden ahora, ni el decodificador.
fn prune_configs(t: &mut Track) {
    let Track { configs, frames, current, given, .. } = t;
    configs.retain(|c| c.serial == *current || c.serial == *given || frames.iter().any(|f| f.config == c.serial));
}

/// Tras un salto, pasa de largo las muestras que no hace falta decodificar: H.264 que nadie usa
/// de referencia y que acaban antes del punto pedido. Nunca la primera tras el salto (el
/// decodificador necesita algo que sacar) ni nada que no se pueda analizar.
fn skip_disposable(t: &mut Track) {
    let Some((at, given)) = t.skip else { return };
    while let Some(f) = t.frames.get(t.next) {
        // En orden de decodificacion: desde aqui todo se muestra en el punto pedido o despues.
        if f.dts > at {
            t.skip = None;
            return;
        }
        if given == 0 || f.key || f.pts + f.duration.max(1) > at || !t.nal_length(f).is_some_and(|l| disposable_h264(&f.data, l)) {
            return;
        }
        t.next += 1;
    }
}

/// Muestra H.264 (NAL con prefijo de `length` bytes) cuyos cortes no son de referencia
/// (`nal_ref_idc` cero en todos): ningun otro fotograma la necesita para decodificarse. `false`
/// si no hay cortes o algo no se entiende.
fn disposable_h264(data: &[u8], length: usize) -> bool {
    if !(1..=4).contains(&length) {
        return false;
    }
    let mut at = 0usize;
    let mut slices = 0;
    while at < data.len() {
        let Some(head) = data.get(at..at + length) else { return false };
        let n = head.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b));
        at += length;
        let Some(&b) = data.get(at) else { return false };
        if n == 0 || at + n > data.len() {
            return false;
        }
        let (ref_idc, kind) = ((b >> 5) & 3, b & 0x1f);
        if (1..=5).contains(&kind) {
            if ref_idc != 0 || kind == 5 {
                return false;
            }
            slices += 1;
        }
        at += n;
    }
    slices > 0
}

/// Primera muestra que entregar tras resolver un salto a `at` en `i`: en Opus, Vorbis (cada paquete
/// se solapa con el anterior) y MP3 (que toma bits de las tramas anteriores), la que contiene el
/// punto 80 ms antes, sin pasar del principio de lo guardado ni de un cambio de configuracion.
/// Los huecos que hay por medio no cortan: dentro de 80 ms no cabe uno mayor que [`SNAP`], y
/// `resolve` ya decidio que el tramo llega seguido hasta `at`.
fn preroll(t: &Track, i: usize, at: i64) -> usize {
    let needs = [rsm_protocol::MSE_CODEC_OPUS, rsm_protocol::MSE_CODEC_MP3, rsm_protocol::MSE_CODEC_VORBIS];
    if !t.frames.get(i).and_then(|f| t.config(f.config)).is_some_and(|c| needs.contains(&c.cfg.codec)) {
        return i;
    }
    let mut j = i;
    while j > 0 {
        let (prev, cur) = (&t.frames[j - 1], &t.frames[j]);
        if prev.pts + prev.duration.max(0) <= at - OPUS_PREROLL || prev.config != cur.config {
            break;
        }
        j -= 1;
    }
    j
}

/// Muestra por la que empezar tras saltar a `at`: el ultimo fotograma clave que no pasa de
/// `at` (o la ultima muestra, en audio); si no lo hay, una que empiece poco despues. `None`:
/// aun no hay datos alli.
fn resolve(t: &Track, at: i64, ended: bool) -> Option<usize> {
    let before = t.frames.iter().enumerate().filter(|(_, f)| f.key && f.pts <= at).max_by_key(|(_, f)| f.pts);
    if let Some((i, f)) = before {
        // Que el tramo llegue de verdad hasta `at`, sin un hueco por medio.
        let reach = t.frames[i..].iter().filter(|g| g.pts >= f.pts).map(|g| g.pts + g.duration).max().unwrap_or(f.pts);
        if reach >= at || ended {
            return Some(i);
        }
    }
    let after = t.frames.iter().enumerate().filter(|(_, f)| f.key && f.pts > at && f.pts - at <= SNAP).min_by_key(|(_, f)| f.pts);
    if let Some((i, _)) = after {
        return Some(i);
    }
    // Al final del medio, sin nada mas que vaya a llegar.
    (ended && t.frames.last().is_none_or(|f| f.pts + f.duration <= at)).then_some(t.frames.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Muestra H.264 de un solo corte con prefijo de 4 bytes.
    fn slice(ref_idc: u8, kind: u8) -> Box<[u8]> {
        [0, 0, 0, 4, (ref_idc << 5) | kind, 0x88, 0x84, 0x21].into()
    }

    /// Lo que entrega `Store::read` tras resolver un salto a `at` desde la primera muestra.
    fn deliver(frames: &[(i64, i64, u8, u8)], at: Option<i64>) -> Vec<i64> {
        let cfg =
            MseTrack { id: 1, video: true, codec: rsm_protocol::MSE_CODEC_H264, a: 16, b: 16, config: rsm_protocol::Bytes(Vec::new()), par_h: 1, par_v: 1 };
        let frames = frames.iter().map(|&(pts, dts, r, k)| Stored { pts, dts, duration: 1, key: k == 5, discard: 0, config: 0, data: slice(r, k) }).collect();
        let configs = vec![Config { serial: 0, cfg, avc: Some((4, Vec::new())) }];
        let mut t = Track {
            id: 1,
            video: true,
            configs,
            current: 0,
            given: 0,
            frames,
            next: 0,
            pending: Vec::new(),
            seek: None,
            skip: at.map(|a| (a, 0)),
            end_sent: false,
        };
        let mut out = Vec::new();
        loop {
            skip_disposable(&mut t);
            let Some(f) = t.frames.get(t.next) else { return out };
            out.push(f.pts);
            t.next += 1;
            if let Some((_, n)) = &mut t.skip {
                *n += 1;
            }
        }
    }

    #[test]
    fn seek_skips_only_disposable_samples_before_the_target() {
        // Orden de decodificacion: I0 P3 b1 b2 P6 b4 b5 B7(referencia) b8. Se pasan los b
        // anteriores a 5; el que se muestra en 5, las referencias y lo posterior, no.
        let gop = [(0, 0, 3, 5), (3, 1, 2, 1), (1, 2, 0, 1), (2, 3, 0, 1), (6, 4, 2, 1), (4, 5, 0, 1), (5, 6, 0, 1), (7, 7, 1, 1), (8, 8, 0, 1)];
        assert_eq!(deliver(&gop, Some(5)), [0, 3, 6, 5, 7, 8]);
        assert_eq!(deliver(&gop, None), [0, 3, 1, 2, 6, 4, 5, 7, 8], "sin salto, todo");
        assert_eq!(deliver(&[(1, 0, 0, 1), (2, 1, 0, 1), (5, 2, 2, 1)], Some(4)), [1, 5], "la primera tras el salto, siempre");
        assert!(!disposable_h264(&slice(1, 1), 4) && !disposable_h264(&slice(0, 5), 4) && !disposable_h264(&slice(0, 6), 4), "referencia, IDR o sin cortes");
        assert!(!disposable_h264(&[0, 0, 0, 9, 1], 4) && !disposable_h264(&[], 4) && !disposable_h264(&slice(0, 1), 3), "lo que no se entiende se entrega");
        assert!(disposable_h264(&[0, 2, 0x01, 0x88], 2), "prefijo de 2 bytes");
        let two = [slice(0, 1).to_vec(), slice(2, 1).to_vec()].concat();
        assert!(!disposable_h264(&two, 4), "dos cortes, uno de referencia");
    }

    /// avcC con un SPS y un PPS que llevan `tag` (para reconocerlos en lo que se entrega).
    fn quality(tag: u8, width: u32) -> MseTrack {
        let avcc = vec![1, 0x42, 0, 0x1e, 0xff, 0xe1, 0, 2, 0x67, tag, 1, 0, 2, 0x68, tag];
        MseTrack { id: 1, video: true, codec: rsm_protocol::MSE_CODEC_H264, a: width, b: width / 2, config: rsm_protocol::Bytes(avcc), par_h: 1, par_v: 1 }
    }

    /// Anade muestras de un corte (IDR en `key`) en orden.
    fn append(store: &Store, pts: std::ops::Range<i64>, key: i64) {
        let mut data = Vec::new();
        let mut frames = Vec::new();
        for p in pts {
            let nal = if p == key { [0, 0, 0, 2, 0x65, 0x88] } else { [0, 0, 0, 2, 0x41, 0x9a] };
            data.extend_from_slice(&nal);
            frames.push(MseFrame { pts: p, dts: p, duration: 1, size: 6, key: p == key, discard: 0 });
        }
        store.apply(MseOp::Data { track: 1, data: rsm_protocol::Bytes(data) }).unwrap();
        store.apply(MseOp::Frames { track: 1, frames }).unwrap();
    }

    /// Lo que se entrega hasta agotar lo guardado: `pts` (con `k` y la marca del SPS si es un
    /// fotograma clave) o `cambio <ancho>` con el ancho de la configuracion nueva.
    fn delivered(store: &Store) -> Vec<String> {
        let mut g = lock(&store.st);
        let t = g.tracks.iter_mut().find(|t| t.id == 1).unwrap();
        let mut out = Vec::new();
        while let Some(d) = next(t, false).unwrap() {
            out.push(match d {
                Demuxed::FormatChanged(_) => format!("cambio {}", t.given().unwrap().cfg.a),
                Demuxed::Packet(p) => {
                    let data = p.to_vec().unwrap();
                    if p.keyframe { format!("{}k{}", p.time, data[5]) } else { p.time.to_string() }
                }
                _ => "?".into(),
            });
        }
        out
    }

    /// Un envio de bytes para muchas muestras, en varios mensajes de muestras: cada una se lleva
    /// los suyos, en orden, y no queda nada.
    #[test]
    fn frames_take_their_bytes_in_order() {
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![quality(1, 320)] }).unwrap();
        store.apply(MseOp::Data { track: 1, data: rsm_protocol::Bytes((0..10).collect()) }).unwrap();
        let frame = |p: i64, size: u32| MseFrame { pts: p, dts: p, duration: 1, size, key: p == 0, discard: 0 };
        store.apply(MseOp::Frames { track: 1, frames: vec![frame(0, 3), frame(1, 1)] }).unwrap();
        assert_eq!(lock(&store.st).tracks[0].pending, [4, 5, 6, 7, 8, 9]);
        store.apply(MseOp::Frames { track: 1, frames: vec![frame(2, 2), frame(3, 4)] }).unwrap();
        {
            let g = lock(&store.st);
            let t = &g.tracks[0];
            let data: Vec<&[u8]> = t.frames.iter().map(|f| &f.data[..]).collect();
            assert_eq!(data, [&[0, 1, 2][..], &[3], &[4, 5], &[6, 7, 8, 9]]);
            assert!(t.pending.is_empty());
            assert_eq!(g.bytes, 10);
        }
        assert_eq!(store.apply(MseOp::Frames { track: 1, frames: vec![frame(4, 1)] }), Err("muestra sin datos"));
    }

    /// YouTube anade por delante otra calidad con su segmento de inicializacion: lo ya anadido
    /// sigue con su SPS/PPS y el decodificador cambia justo antes de la primera muestra nueva,
    /// tambien al saltar de una calidad a otra.
    #[test]
    fn each_sample_keeps_the_configuration_it_was_added_with() {
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![quality(1, 320)] }).unwrap();
        append(&store, 0..4, 0);
        store.apply(MseOp::Tracks { tracks: vec![quality(2, 640)] }).unwrap();
        append(&store, 4..8, 4);
        assert_eq!(store.video_config(1).unwrap().1, 320, "el decodificador abierto sigue con la primera");
        assert_eq!(delivered(&store), ["0k1", "1", "2", "3", "cambio 640", "4k2", "5", "6", "7"]);
        assert_eq!(store.video_config(1).unwrap().1, 640);
        store.seek(1);
        assert_eq!(delivered(&store), ["cambio 320", "0k1", "1", "2", "3", "cambio 640", "4k2", "5", "6", "7"], "salto atras, a la otra calidad");
        store.seek(5);
        assert_eq!(delivered(&store), ["4k2", "5", "6", "7"], "salto en la misma calidad: sin cambio");
        // Sin muestras de la primera calidad, su configuracion se olvida.
        store.apply(MseOp::Remove { track: 1, start: 0, end: 4 }).unwrap();
        assert_eq!(lock(&store.st).tracks[0].configs.len(), 1);
        // La misma configuracion otra vez no es un cambio.
        store.apply(MseOp::Tracks { tracks: vec![quality(2, 640)] }).unwrap();
        append(&store, 8..10, 8);
        assert_eq!(delivered(&store), ["8k2", "9"]);
    }

    /// VP9: las muestras van tal cual con su marca de clave, sin avcC; el tamano de la pista es la
    /// configuracion del decodificador y uno imposible no se acepta.
    #[test]
    fn vp9_samples_pass_through() {
        let vp9 = |a, b| MseTrack { id: 1, video: true, codec: rsm_protocol::MSE_CODEC_VP9, a, b, config: rsm_protocol::Bytes(Vec::new()), par_h: 1, par_v: 1 };
        let store = Store::default();
        for (a, b) in [(0, 360), (640, 0), (rsm_media::vp9::MAX_SIDE + 1, 360)] {
            assert!(store.apply(MseOp::Tracks { tracks: vec![vp9(a, b)] }).is_err(), "{a}x{b}");
        }
        store.apply(MseOp::Tracks { tracks: vec![vp9(640, 360)] }).unwrap();
        // Mismos bytes que `append` (el sexto, 0x88 en la clave): aqui no se interpretan.
        append(&store, 0..3, 0);
        assert_eq!(store.vp9_config(1), Some((640, 360)));
        assert_eq!(store.video_config(1), None);
        assert_eq!(delivered(&store), ["0k136", "1", "2"]);
    }

    /// El tope del reloj es el final del tramo de imagen en el que esta: crece al anadir lo que
    /// sigue (o lo que tapa un hueco), un hueco pequeno no lo corta y desaparece al terminar.
    #[test]
    fn the_video_limit_is_the_end_of_the_run_the_clock_is_in() {
        const FRAME: i64 = 333_333;
        let add = |store: &Store, frames: std::ops::Range<i64>| {
            let list: Vec<MseFrame> =
                frames.clone().map(|i| MseFrame { pts: i * FRAME, dts: i * FRAME, duration: FRAME, size: 6, key: i % 30 == 0, discard: 0 }).collect();
            let data: Vec<u8> = frames.flat_map(|i| if i % 30 == 0 { [0, 0, 0, 2, 0x65, 0x88] } else { [0, 0, 0, 2, 0x41, 0x9a] }).collect();
            store.apply(MseOp::Data { track: 1, data: rsm_protocol::Bytes(data) }).unwrap();
            store.apply(MseOp::Frames { track: 1, frames: list }).unwrap();
        };
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![quality(1, 320)] }).unwrap();
        assert_eq!(store.video_limit(0), None, "sin imagen no hay tramo");
        add(&store, 0..60);
        assert_eq!(store.video_limit(0), Some(60 * FRAME));
        assert_eq!(store.video_limit(60 * FRAME), Some(60 * FRAME), "parado en el tope, sigue siendo el tope");
        // Lo de mas alla de un hueco de 2 s no cuenta hasta que se tapa el hueco.
        add(&store, 120..180);
        assert_eq!(store.video_limit(30 * FRAME), Some(60 * FRAME));
        assert_eq!(store.video_limit(90 * FRAME), None, "en el hueco no hay tope");
        add(&store, 60..120);
        assert_eq!(store.video_limit(30 * FRAME), Some(180 * FRAME));
        // Un hueco de menos de medio segundo (aqui, tres fotogramas) no corta el tramo.
        add(&store, 183..200);
        assert_eq!(store.video_limit(0), Some(200 * FRAME));
        store.apply(MseOp::End { ended: true }).unwrap();
        assert_eq!(store.video_limit(0), None, "terminado, no llegara mas: sin tope");
    }

    /// Opus tras un salto empieza 80 ms antes del punto pedido (sin cruzar un hueco ni el
    /// principio), como Chrome; el video y el AAC, no. El `DiscardPadding` llega al paquete.
    #[test]
    fn opus_seeks_start_80_ms_early_and_keep_their_discard_padding() {
        const MS20: i64 = 200_000;
        let audio = |codec| MseTrack { id: 1, video: false, codec, a: 48000, b: 2, config: rsm_protocol::Bytes(Vec::new()), par_h: 1, par_v: 1 };
        let add = |store: &Store, frames: std::ops::Range<i64>| {
            let list: Vec<MseFrame> = frames
                .clone()
                .map(|i| MseFrame { pts: i * MS20, dts: i * MS20, duration: MS20, size: 1, key: true, discard: if i == 9 { 50_000 } else { 0 } })
                .collect();
            store.apply(MseOp::Data { track: 1, data: rsm_protocol::Bytes(vec![0xFC; frames.count()]) }).unwrap();
            store.apply(MseOp::Frames { track: 1, frames: list }).unwrap();
        };
        let first = |store: &Store| {
            let mut g = lock(&store.st);
            let t = g.tracks.iter_mut().find(|t| t.id == 1).unwrap();
            let mut out = Vec::new();
            while let Some(d) = next(t, false).unwrap() {
                if let Demuxed::Packet(p) = d {
                    out.push((p.time / MS20, p.discard));
                }
            }
            out
        };
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![audio(rsm_protocol::MSE_CODEC_OPUS)] }).unwrap();
        add(&store, 0..10);
        // 130 ms esta en la muestra 6 (120..140); 80 ms antes, 50 ms, en la 2.
        store.seek(1_300_000);
        assert_eq!(first(&store).first(), Some(&(2, 0)));
        store.seek(600_000);
        assert_eq!(first(&store).first(), Some(&(0, 0)), "no antes del principio");
        store.seek(1_000_000);
        assert_eq!(first(&store).last(), Some(&(9, 50_000)), "el relleno del final llega al decodificador");
        // Lo de antes de un hueco mayor que el margen no cuenta.
        add(&store, 40..50);
        store.seek(40 * MS20 + 300_000);
        assert_eq!(first(&store).first(), Some(&(40, 0)));
        // Un hueco pequeno dentro del margen se cruza: a 250 ms (en la 12), desde 170 ms (la 8).
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![audio(rsm_protocol::MSE_CODEC_OPUS)] }).unwrap();
        add(&store, 0..10);
        add(&store, 11..20);
        store.seek(2_500_000);
        assert_eq!(first(&store).first(), Some(&(8, 0)), "cruza el hueco de 20 ms");
        // Un cambio de configuracion corta: a 130 ms (la 6, de la segunda), desde la 5.
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![audio(rsm_protocol::MSE_CODEC_OPUS)] }).unwrap();
        add(&store, 0..5);
        let mono = MseTrack { b: 1, ..audio(rsm_protocol::MSE_CODEC_OPUS) };
        store.apply(MseOp::Tracks { tracks: vec![mono] }).unwrap();
        add(&store, 5..10);
        store.seek(1_300_000);
        assert_eq!(first(&store).first(), Some(&(5, 0)), "no cruza el cambio de configuracion");
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![audio(rsm_protocol::MSE_CODEC_AAC)] }).unwrap();
        add(&store, 0..10);
        store.seek(1_300_000);
        assert_eq!(first(&store).first(), Some(&(6, 0)), "AAC, sin margen");
    }

    /// `hvcC` con VPS, SPS y PPS que llevan `tag`, NAL de 4 bytes.
    fn hevc(tag: u8) -> MseTrack {
        let mut c = vec![1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, 0x0F, 3];
        for kind in [32u8, 33, 34] {
            c.extend_from_slice(&[0x80 | kind, 0, 1, 0, 3, kind << 1, 1, tag]);
        }
        MseTrack { id: 1, video: true, codec: rsm_protocol::MSE_CODEC_HEVC, a: 640, b: 360, config: rsm_protocol::Bytes(c), par_h: 1, par_v: 1 }
    }

    /// HEVC: sus VPS/SPS/PPS con codigos de inicio van al proceso de GPU y delante de cada
    /// fotograma clave; nunca por software; y un salto no se salta muestras (lo de H.264 no vale).
    #[test]
    fn hevc_goes_to_the_gpu_with_its_parameter_sets() {
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![hevc(7)] }).unwrap();
        let (is_hevc, w, h, header) = store.video_config(1).unwrap();
        assert_eq!((is_hevc, w, h), (true, 640, 360));
        assert_eq!(header, [0, 0, 0, 1, 64, 1, 7, 0, 0, 0, 1, 66, 1, 7, 0, 0, 0, 1, 68, 1, 7]);
        assert_eq!(store.video_decoder(1).err().map(|e| e.kind()), Some(io::ErrorKind::Unsupported));
        // IDR_W_RADL (19) y dos TRAIL_N cuyos bytes, leidos como H.264, serian cortes que no
        // son de referencia.
        let trail = [0, 0, 0, 4, 0x01, 0x88, 0x84, 0x21];
        assert!(disposable_h264(&trail, 4));
        let data = [&[0, 0, 0, 4, 19 << 1, 1, 0xAF, 0x01][..], &trail, &trail].concat();
        let frames = (0..3).map(|p| MseFrame { pts: p, dts: p, duration: 1, size: 8, key: p == 0, discard: 0 }).collect();
        store.apply(MseOp::Data { track: 1, data: rsm_protocol::Bytes(data) }).unwrap();
        store.apply(MseOp::Frames { track: 1, frames }).unwrap();
        store.seek(2);
        let mut g = lock(&store.st);
        let t = g.tracks.iter_mut().find(|t| t.id == 1).unwrap();
        let mut got = Vec::new();
        while let Some(Demuxed::Packet(p)) = next(t, false).unwrap() {
            got.push(p.to_vec().unwrap());
        }
        drop(g);
        assert_eq!(got.len(), 3, "sin saltarse muestras");
        assert_eq!(got[0], [&header[..], &[0, 0, 0, 1, 19 << 1, 1, 0xAF, 0x01]].concat());
        assert_eq!(got[1], [0, 0, 0, 1, 0x01, 0x88, 0x84, 0x21]);
        // Un hvcC roto, o HEVC en una pista de audio, deja el reproductor en error.
        let mut bad = hevc(1);
        bad.config.0.truncate(30);
        assert!(Store::default().apply(MseOp::Tracks { tracks: vec![bad] }).is_err());
        let mut audio = hevc(1);
        audio.video = false;
        assert!(Store::default().apply(MseOp::Tracks { tracks: vec![audio] }).is_err());
    }

    /// Las configuraciones guardadas estan acotadas: las que nadie usa se olvidan y una pagina
    /// que deja muestras de demasiadas calidades a la vez se queda en error.
    #[test]
    fn stored_configurations_are_bounded() {
        let store = Store::default();
        store.apply(MseOp::Tracks { tracks: vec![quality(0, 320)] }).unwrap();
        for i in 0..200u32 {
            store.apply(MseOp::Tracks { tracks: vec![quality((i % 2) as u8 + 1, 320 + i)] }).unwrap();
        }
        assert!(lock(&store.st).tracks[0].configs.len() <= 2, "sin muestras, solo la actual y la del decodificador");
        let mut failed = false;
        for i in 0..MAX_CONFIGS as i64 + 4 {
            if store.apply(MseOp::Tracks { tracks: vec![quality(3, 1000 + i as u32)] }).is_err() {
                failed = true;
                break;
            }
            append(&store, i * 2..i * 2 + 2, i * 2);
        }
        assert!(failed && lock(&store.st).tracks[0].configs.len() <= MAX_CONFIGS + 1);
    }
}
