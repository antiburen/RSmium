//! Un reproductor dentro del proceso de medios: demultiplexa, decodifica un poco por delante
//! del reloj y publica cada fotograma cuando le toca.
//!
//! El reloj lo lleva el navegador (es quien tiene el dispositivo de audio) y se lee de la
//! memoria de control. El audio se adelanta hasta llenar el anillo; la imagen, unos pocos
//! fotogramas. Con las colas llenas el hilo duerme.

use super::Shm;
use super::cache::Cache;
use super::mse::Store;
use super::opus::{ADec, SoftFlac};
use super::remote::{self, GpuFrame, Pulled, Remote};
use super::soft::{self, SoftFrame, SoftVp9};
use rsm_media::audio::to_stereo;
use rsm_media::shared::{Control, FrameLayout, FrameWriter, MEDIA_AUDIO_DONE, MEDIA_FINISHED, MEDIA_STARVING, RingWriter, SharedBytes};
use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
use rsm_protocol::media::FromMedia;
use rsm_protocol::{MAX_MEDIA_TICKS, MAX_VIDEO_SIDE};
use rsm_sys::ipc::Channel;
use rsm_sys::media::{ColorMatrix, Container, Demuxed, Demuxer, Packet, PixelLayout, StreamKind, TICKS_PER_SECOND, VideoDecoder, VideoFrame};
use rsm_sys::wait;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Fotogramas decodificados por delante del reloj.
pub(super) const VIDEO_AHEAD: usize = rsm_protocol::gpu::VIDEO_AHEAD;
/// Espera cuando un decodificador no admite mas entrada y aun no tiene salida: sus hilos estan
/// trabajando, y volver a preguntar sin parar les quita la CPU que necesitan.
const DECODER_WAIT: Duration = Duration::from_millis(2);
/// Bytes comprimidos aparcados (flujos mal entrelazados, video oculto).
const MAX_PARKED: usize = 48 << 20;
/// Retraso a partir del cual se salta al siguiente fotograma clave.
const LATE: i64 = TICKS_PER_SECOND / 2;
/// Fotogramas muy atrasados seguidos que no se muestran como mucho (ver [`too_late`]).
const MAX_LATE_RUN: u8 = 30;
/// Margen con el que el reloj ya esta en el final del video (ver `fall_back`).
const END_SLACK: i64 = TICKS_PER_SECOND / 20;
/// Hueco de audio que se rellena con silencio como maximo.
const MAX_SILENCE: i64 = 10 * TICKS_PER_SECOND;
/// Veces que un video sin decodificador aqui (HEVC, VP9 grande) se vuelve a pedir a la GPU tras
/// perderla.
const MAX_RECOVERIES: u8 = 2;
/// La cabecera puede tardar lo que tarde la red; de un analizador atascado se ocupa [`Pulse`].
const HEADER_TIMEOUT: Duration = Duration::from_secs(600);

pub enum Cmd {
    Frames(Shm, u32, u32),
    Seek(i64, u32),
    Visible(bool),
}

/// Senal de vida de un reproductor. Un archivo malicioso puede dejar atascado para siempre el
/// analizador o el decodificador del sistema, y a ese hilo no se le puede interrumpir: un
/// vigilante lo detecta y avisa a la pagina.
#[derive(Default)]
pub struct Pulse {
    /// Pasos empezados; impar mientras uno esta en curso.
    steps: AtomicU32,
}

impl Pulse {
    fn enter(&self) {
        self.steps.fetch_or(1, Ordering::AcqRel);
    }
    fn leave(&self) {
        let s = self.steps.load(Ordering::Acquire);
        if s & 1 == 1 {
            self.steps.store(s.wrapping_add(1), Ordering::Release);
        }
    }
    /// Paso en curso, si lo hay.
    pub fn current(&self) -> Option<u32> {
        Some(self.steps.load(Ordering::Acquire)).filter(|s| s & 1 == 1)
    }
}

pub struct Opened {
    pub player: u32,
    pub container: Container,
    /// Reproductor de Media Source Extensions: las muestras vienen de aqui y no de `cache`.
    pub mse: Option<Arc<Store>>,
    pub cache: Arc<Cache>,
    pub control: Arc<Control<Arc<Shm>>>,
    pub audio: Shm,
    pub chan: Arc<Channel>,
    pub rx: wait::Receiver<Cmd>,
    pub pulse: Arc<Pulse>,
    /// El navegador permite decodificar el video en el proceso de GPU; sus respuestas llegan aqui.
    pub gpu: Option<Arc<remote::Shared>>,
}

pub fn run(o: Opened) {
    let (player, chan, cache) = (o.player, o.chan.clone(), o.cache.clone());
    let r = Player::open(o).and_then(|mut p| p.run());
    if let Err((code, e)) = r
        && !cache.closed()
    {
        let code = if cache.failed() { 2 } else { code };
        let message: String = e.to_string().chars().take(100).collect();
        let _ = chan.send(&FromMedia::Error { player, code, message }.encode());
    }
}

/// Codigo de `MediaError` y causa.
type Failure = (u8, io::Error);

fn decode_error(e: io::Error) -> Failure {
    (3, e)
}

/// De donde salen las muestras comprimidas.
enum Source {
    /// Un archivo, con el demultiplexador del sistema.
    File(Demuxer),
    /// Lo que la pagina anadio a su `MediaSource`.
    Mse(Arc<Store>),
}

impl Source {
    fn streams(&self) -> Vec<(u32, StreamKind)> {
        match self {
            Source::File(d) => d.streams().iter().map(|s| (s.index, s.kind)).collect(),
            Source::Mse(s) => s.streams(),
        }
    }
    fn video_decoder(&self, i: u32) -> io::Result<VideoDecoder> {
        match self {
            Source::File(d) => d.video_decoder(i),
            Source::Mse(s) => s.video_decoder(i),
        }
    }
    /// Codec (`VIDEO_CODEC_*`), tamano y conjuntos de parametros de un flujo que se puede
    /// decodificar en el proceso de GPU.
    fn gpu_config(&self, i: u32) -> Option<(u8, u32, u32, Vec<u8>)> {
        match self {
            Source::File(d) => match d.video_config(i).ok()? {
                (rsm_sys::media::Codec::H264, w, h, seq) => Some((VIDEO_CODEC_H264, w, h, seq)),
                (rsm_sys::media::Codec::Hevc, w, h, seq) => Some((VIDEO_CODEC_HEVC, w, h, seq)),
                // VP9 no necesita cabeceras aparte: van en cada fotograma clave.
                (rsm_sys::media::Codec::Vp9, w, h, _) => Some((VIDEO_CODEC_VP9, w, h, Vec::new())),
                _ => None,
            },
            Source::Mse(s) => s
                .video_config(i)
                .map(|(hevc, w, h, c)| (if hevc { VIDEO_CODEC_HEVC } else { VIDEO_CODEC_H264 }, w, h, c))
                .or_else(|| s.vp9_config(i).map(|(w, h)| (VIDEO_CODEC_VP9, w, h, Vec::new()))),
        }
    }

    /// Proporcion de los pixeles segun el contenedor (la del flujo no cuenta, como en Chrome).
    fn video_par(&self, i: u32) -> (u32, u32) {
        match self {
            Source::File(d) => d.video_par(i),
            Source::Mse(s) => s.video_par(i).unwrap_or((1, 1)),
        }
    }

    /// Decodificador en este proceso: VP9 con el propio (hasta 1080p; el del sistema es una
    /// extension que este proceso no siempre puede cargar); lo demas con el del sistema.
    fn local_video(&self, i: u32) -> io::Result<VDec> {
        let vp9 = match self {
            Source::Mse(s) => s.vp9_config(i),
            Source::File(d) => d.streams().iter().find(|s| s.index == i && s.codec == rsm_sys::media::Codec::Vp9).map(|s| (s.width, s.height)),
        };
        match vp9 {
            // Uno de un archivo mayor de lo que se decodifica por software, con el del sistema.
            Some((w, h)) if matches!(self, Source::Mse(_)) || rsm_media::vp9::software_ok(w, h) => SoftVp9::new(w, h).map(|d| VDec::Soft(Box::new(d))),
            _ => self.video_decoder(i).map(VDec::Local),
        }
    }
    fn audio_decoder(&self, i: u32) -> io::Result<ADec> {
        match self {
            Source::File(d) => d.audio_decoder(i).map(ADec::System).or_else(|e| {
                // FLAC dentro de MP4: Windows lo demultiplexa pero no lo decodifica.
                let flac = d.streams().iter().find(|s| s.index == i && s.codec == rsm_sys::media::Codec::Flac);
                flac.map_or(Err(e), |s| SoftFlac::headerless(s.sample_rate, s.channels).map(|d| ADec::Flac(Box::new(d))))
            }),
            Source::Mse(s) => s.audio_decoder(i),
        }
    }
    fn select(&self, i: u32) -> io::Result<()> {
        match self {
            Source::File(d) => d.select(i, true),
            Source::Mse(_) => Ok(()),
        }
    }
    fn duration(&self) -> Option<i64> {
        match self {
            Source::File(d) => d.duration(),
            // La lleva la pagina (`MediaSource.duration`).
            Source::Mse(_) => None,
        }
    }
    fn seek(&self, ticks: i64) -> io::Result<()> {
        match self {
            Source::File(d) => d.seek(ticks),
            Source::Mse(s) => {
                s.seek(ticks);
                Ok(())
            }
        }
    }
}

/// Donde se decodifica el video.
enum VDec {
    Local(VideoDecoder),
    /// En el proceso de GPU: los fotogramas se quedan alli.
    Gpu(Remote),
    /// VP9 con el decodificador propio.
    Soft(Box<SoftVp9>),
}

impl VDec {
    /// `queued`: fotogramas suyos que el reproductor tiene sin mostrar.
    fn push(&mut self, p: &Packet, queued: usize) -> io::Result<bool> {
        match self {
            VDec::Local(d) => d.push(p),
            VDec::Gpu(r) => r.push(p, queued),
            VDec::Soft(d) => d.push(p),
        }
    }
    fn pull(&mut self) -> io::Result<Pulled<Ready>> {
        let ready = match self {
            VDec::Local(d) => d.pull()?.map(|f| Ready::new(f.time, f.duration, Decoded::Local(f))),
            VDec::Gpu(r) => {
                return Ok(match r.pull()? {
                    Pulled::Frame(f) => Pulled::Frame(Ready::new(f.time, f.duration, Decoded::Gpu(f))),
                    Pulled::Input => Pulled::Input,
                    Pulled::Waiting => Pulled::Waiting,
                });
            }
            VDec::Soft(d) => d.pull().map(|f| Ready::new(f.time, f.duration, Decoded::Soft(f))),
        };
        Ok(ready.map_or(Pulled::Input, Pulled::Frame))
    }
    /// Si puede esperar un momento a su proceso (solo el de GPU), o hay otra cosa que hacer.
    fn set_patient(&mut self, patient: bool) {
        if let VDec::Gpu(r) = self {
            r.patient = patient;
        }
    }
    /// Descarta lo pendiente por ir por detras del reloj (ver [`Remote::skip`]).
    fn skip(&mut self) {
        match self {
            VDec::Gpu(r) => r.skip(),
            _ => self.flush(),
        }
    }
    fn drain(&mut self) {
        match self {
            VDec::Local(d) => d.drain(),
            VDec::Gpu(r) => r.drain(),
            // No retiene nada.
            VDec::Soft(_) => {}
        }
    }
    fn flush(&mut self) {
        match self {
            VDec::Local(d) => d.flush(),
            VDec::Gpu(r) => r.flush(),
            VDec::Soft(d) => d.flush(),
        }
    }
    fn size(&self) -> Option<(u32, u32)> {
        match self {
            VDec::Local(d) => d.format().map(|f| (f.width, f.height)),
            VDec::Gpu(r) => Some((r.width, r.height)),
            VDec::Soft(d) => Some(d.size()),
        }
    }
    fn is_gpu(&self) -> bool {
        matches!(self, VDec::Gpu(_))
    }
}

enum Decoded {
    Local(VideoFrame),
    Gpu(GpuFrame),
    Soft(SoftFrame),
}

/// Fotograma listo para mostrarse cuando le toque.
struct Ready {
    time: i64,
    duration: i64,
    frame: Decoded,
    /// La proporcion de pixel de la configuracion con la que se decodifico.
    par: (u32, u32),
}

impl Ready {
    fn new(time: i64, duration: i64, frame: Decoded) -> Ready {
        Ready { time, duration, frame, par: (1, 1) }
    }
    fn size(&self) -> (u32, u32) {
        match &self.frame {
            Decoded::Local(f) => (f.format.width, f.format.height),
            Decoded::Gpu(f) => (f.width, f.height),
            Decoded::Soft(f) => f.size(),
        }
    }
    /// El tamano natural (con la proporcion de sus pixeles).
    fn natural(&self) -> (u32, u32) {
        let (w, h) = self.size();
        rsm_media::natural_size(w, h, self.par)
    }
    fn gpu_id(&self) -> Option<u32> {
        match &self.frame {
            Decoded::Gpu(f) => Some(f.frame),
            Decoded::Local(_) | Decoded::Soft(_) => None,
        }
    }
}

struct Video {
    stream: u32,
    dec: VDec,
    /// La proporcion de pixel de la configuracion del decodificador.
    par: (u32, u32),
    parked: VecDeque<Packet>,
    parked_bytes: usize,
    ready: VecDeque<Ready>,
    /// El ultimo decodificado de antes del punto de salto, por si el salto acaba sin ninguno
    /// posterior.
    before: Option<Ready>,
    writer: Option<FrameWriter<Shm>>,
    /// Tamano pedido al navegador y aun sin respuesta.
    asked: Option<(u32, u32)>,
    /// El contenedor ya no tiene mas muestras de este flujo.
    finished: bool,
    /// Se aviso al decodificador de que no hay mas entrada, y ya salio todo.
    draining: bool,
    drained: bool,
    /// Fin del ultimo fotograma publicado.
    end: i64,
    /// Cambio de configuracion pendiente (otra calidad en Media Source Extensions): cuantas
    /// muestras aparcadas son aun de la anterior. Mientras, no se leen mas; cuando entran todas
    /// se vacia el decodificador y se abre otro con la configuracion nueva.
    switch: Option<usize>,
    /// Media Source Extensions: la ultima vez que se pidio, no habia mas video que leer.
    no_data: bool,
    /// Vuelta a la GPU pedida y aun sin respuesta (ver `back_to_gpu`).
    next_gpu: Option<Remote>,
    /// Muy atrasados seguidos sin mostrar.
    late_run: u8,
    /// El tamano al abrir y el del ultimo fotograma mostrado: la pagina sabe cuando cambia.
    opened: (u32, u32),
    shown: Option<(u32, u32)>,
    /// Hubo un cambio de configuracion: el primero que se muestre puede ser ya de otro tamano.
    reconfigured: bool,
}

/// Si el fotograma que se va a mostrar, de tamano natural `size`, cambia el del video, se dice.
fn show_size(v: &mut Video, size: (u32, u32), o: &Shared) {
    let changed = match v.shown.replace(size) {
        Some(before) => before != size,
        None => v.reconfigured && size != v.opened,
    };
    if changed && size.0.max(size.1) <= MAX_VIDEO_SIDE {
        let _ = o.chan.send(&FromMedia::Resize { player: o.player, width: size.0, height: size.1 }.encode());
    }
}

struct Audio {
    stream: u32,
    dec: ADec,
    parked: VecDeque<Packet>,
    parked_bytes: usize,
    /// Estereo listo para el anillo.
    pcm: Vec<f32>,
    ring: RingWriter<Shm>,
    started: bool,
    finished: bool,
    draining: bool,
    drained: bool,
    /// Fin de lo leido del contenedor.
    read_to: i64,
    /// Con Media Source Extensions: la pagina aun no ha anadido mas.
    no_data: bool,
    /// Al volver atras solo el video en un archivo, lo que se relee de antes de aqui ya se tiene.
    resume: i64,
}

struct Player {
    o: Shared,
    demux: Source,
    video: Option<Video>,
    audio: Option<Audio>,
    /// Los flujos que aun no han llegado a su fin.
    open_streams: usize,
    visible: bool,
    /// Descarta lo anterior a este instante (tras un salto).
    from: i64,
    /// Publica el primer fotograma sin esperar al reloj.
    preview: bool,
    seeking: Option<u32>,
    state: u8,
    ended: bool,
    last_ranges: Option<(Instant, Vec<(u64, u64)>)>,
    /// En la ultima vuelta un decodificador rechazo entrada sin tener salida.
    decoder_full: bool,
    /// Ver [`MAX_RECOVERIES`].
    recoveries: u8,
}

struct Shared {
    gpu: Option<Arc<remote::Shared>>,
    player: u32,
    cache: Arc<Cache>,
    control: Arc<Control<Arc<Shm>>>,
    chan: Arc<Channel>,
    rx: wait::Receiver<Cmd>,
    pulse: Arc<Pulse>,
}

impl Player {
    fn open(o: Opened) -> Result<Player, Failure> {
        let Opened { player, container, mse, cache, control, audio, chan, rx, pulse, gpu } = o;
        pulse.enter();
        let demux = match mse {
            Some(store) => {
                if !store.wait_tracks() {
                    return Err((4, io::Error::other("sin pistas")));
                }
                Source::Mse(store)
            }
            None => Source::File(Demuxer::open(cache.clone(), container, HEADER_TIMEOUT).map_err(|e| (4, e))?),
        };
        let mut failed: Option<io::Error> = None;
        let mut video = None;
        let mut sound = None;
        // Primer flujo de cada clase que se pueda decodificar.
        for (index, kind) in demux.streams() {
            match kind {
                StreamKind::Video if video.is_none() => {
                    match open_video(&demux, index, player, &chan, gpu.as_ref(), gpu.as_ref().is_some_and(|g| g.take_ready()), &control) {
                        Ok(dec) => {
                            video = Some(Video {
                                stream: index,
                                dec,
                                par: demux.video_par(index),
                                parked: VecDeque::new(),
                                parked_bytes: 0,
                                ready: VecDeque::new(),
                                before: None,
                                writer: None,
                                asked: None,
                                finished: false,
                                draining: false,
                                drained: false,
                                end: 0,
                                switch: None,
                                no_data: false,
                                next_gpu: None,
                                late_run: 0,
                                opened: (0, 0),
                                shown: None,
                                reconfigured: false,
                            })
                        }
                        Err(e) => failed = Some(e),
                    }
                }
                StreamKind::Audio if sound.is_none() => match demux.audio_decoder(index) {
                    Ok(dec) => sound = Some((index, dec)),
                    Err(e) => failed = Some(e),
                },
                _ => {}
            }
        }
        let audio = match sound {
            Some((stream, dec)) => {
                let ring = RingWriter::new(audio).ok_or_else(|| decode_error(io::Error::other("anillo de audio")))?;
                Some(Audio {
                    stream,
                    dec,
                    parked: VecDeque::new(),
                    parked_bytes: 0,
                    pcm: Vec::new(),
                    ring,
                    started: false,
                    no_data: false,
                    finished: false,
                    draining: false,
                    drained: false,
                    read_to: i64::MIN,
                    resume: i64::MIN,
                })
            }
            None => None,
        };
        // Un video sin imagen decodificable no se reproduce a medias: la pagina probara otra fuente.
        let wanted_video = demux.streams().iter().any(|s| s.1 == StreamKind::Video);
        if (video.is_none() && audio.is_none()) || (wanted_video && video.is_none()) {
            return Err((4, failed.unwrap_or_else(|| io::Error::other("sin flujos reproducibles"))));
        }
        for s in [video.as_ref().map(|v| v.stream), audio.as_ref().map(|a| a.stream)].into_iter().flatten() {
            demux.select(s).map_err(|e| (4, e))?;
        }
        let (w, h) = match &video {
            Some(v) => {
                let (w, h) = v.dec.size().ok_or_else(|| decode_error(io::Error::other("video sin formato")))?;
                rsm_media::natural_size(w, h, v.par)
            }
            None => (0, 0),
        };
        let duration = demux.duration().map_or(-1, |d| d.min(MAX_MEDIA_TICKS));
        if let Some(v) = &mut video {
            v.opened = (w, h);
        }
        let meta = FromMedia::Metadata { player, duration, width: w, height: h, has_audio: audio.is_some(), has_video: video.is_some() };
        let _ = chan.send(&meta.encode());
        let open_streams = usize::from(video.is_some()) + usize::from(audio.is_some());
        let o = Shared { gpu, player, cache, control, chan, rx, pulse };
        Ok(Player {
            o,
            demux,
            video,
            audio,
            open_streams,
            visible: true,
            from: 0,
            preview: true,
            seeking: None,
            state: 1,
            ended: false,
            last_ranges: None,
            decoder_full: false,
            recoveries: 0,
        })
    }

    fn send(&self, m: FromMedia) {
        let _ = self.o.chan.send(&m.encode());
    }

    fn run(&mut self) -> Result<(), Failure> {
        loop {
            if self.o.cache.closed() {
                return Ok(());
            }
            if self.o.control.running() {
                self.o.cache.set_playing();
            }
            self.o.pulse.enter();
            let t = Instant::now();
            self.present();
            self.o.control.add(7, t.elapsed().as_micros() as u32);
            self.feed_ring();
            let busy = self.advance()?;
            self.report();
            self.o.pulse.leave();
            // Un decodificador lleno sin salida cuenta como trabajo pendiente, pero no se le
            // pregunta en bucle: con el equipo saturado ese giro llego a gastar un nucleo entero.
            let wait = match (busy, std::mem::take(&mut self.decoder_full)) {
                (true, _) => Duration::ZERO,
                (false, true) => self.idle_time().min(DECODER_WAIT),
                (false, false) => self.idle_time(),
            };
            self.o.control.count(0);
            if wait.is_zero() {
                self.o.control.count(1);
            }
            // Con video en marcha y a la vista, cada fotograma sale a su hora.
            let precise = wait < wait::SOON && self.visible && self.o.control.running() && self.video.as_ref().is_some_and(|v| !v.ready.is_empty());
            match self.o.rx.recv_timeout(wait, precise) {
                Ok(c) => {
                    self.command(c)?;
                    while let Ok(c) = self.o.rx.try_recv() {
                        self.command(c)?;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Cuanto dormir cuando las colas estan llenas.
    fn idle_time(&self) -> Duration {
        // Con audio esperando sitio en el anillo se vuelve pronto, tambien en pausa.
        if self.audio.as_ref().is_some_and(|a| a.started && !a.pcm.is_empty()) {
            return Duration::from_millis(10);
        }
        if !self.o.control.running() {
            return Duration::from_millis(250);
        }
        let next = self.video.as_ref().and_then(|v| v.ready.front()).map(|f| f.time - self.o.control.clock());
        let ms = next.map_or(40, |t| (t / (TICKS_PER_SECOND / 1000)).clamp(1, 40));
        Duration::from_millis(ms as u64)
    }

    fn command(&mut self, c: Cmd) -> Result<(), Failure> {
        match c {
            Cmd::Frames(shm, w, h) => {
                if let Some(v) = &mut self.video {
                    v.writer = FrameLayout::new(w, h).and_then(|l| FrameWriter::new(shm, l));
                    v.asked = None;
                }
            }
            Cmd::Visible(visible) => self.visible = visible,
            Cmd::Seek(ticks, seq) => {
                self.restart_at(ticks)?;
                self.seeking = Some(seq);
                // La pagina baja a solo metadatos al saltar: se le vuelve a contar lo que haya.
                self.state = 1;
            }
        }
        Ok(())
    }

    /// Vuelve a leer y decodificar desde `ticks` (el fotograma clave anterior y, sin mostrarlo,
    /// lo que hay hasta alli).
    fn restart_at(&mut self, ticks: i64) -> Result<(), Failure> {
        self.demux.seek(ticks).map_err(decode_error)?;
        let flags = self.o.control.media_flags();
        self.o.control.set_media_flags(flags & !(MEDIA_FINISHED | MEDIA_AUDIO_DONE));
        self.open_streams = 0;
        if let Some(v) = &mut self.video {
            v.dec.flush();
            v.parked.clear();
            v.ready.clear();
            v.before = None;
            (v.parked_bytes, v.finished, v.draining, v.drained, v.end, v.no_data) = (0, false, false, false, ticks, false);
            if v.switch.is_some() {
                // No queda nada de la configuracion anterior que decodificar.
                reopen(v, &self.demux, &self.o)?;
            }
            self.open_streams += 1;
        }
        if let Some(a) = &mut self.audio {
            a.dec.flush();
            a.parked.clear();
            a.pcm.clear();
            (a.parked_bytes, a.finished, a.draining, a.drained, a.started) = (0, false, false, false, false);
            (a.read_to, a.resume) = (i64::MIN, i64::MIN);
            self.open_streams += 1;
        }
        (self.from, self.preview, self.ended) = (ticks, true, false);
        Ok(())
    }

    /// El proceso de GPU fallo o dejo de componer este video: se sigue por software desde el
    /// siguiente fotograma clave aparcado o, si no lo hay (un video con un solo fotograma clave),
    /// desde el anterior al instante actual, como un salto que la pagina no ve. Los fotogramas que
    /// estaban en la GPU se pierden. El sonido que ya suena no se toca (ver [`Self::restart_video`]).
    fn fall_back(&mut self, why: io::Error) -> Result<bool, Failure> {
        let v = self.video.as_mut().expect("hay video");
        if let Some(n) = v.switch.take() {
            // El decodificador nuevo es ya de la configuracion siguiente: lo anterior no le sirve.
            v.parked_bytes -= v.parked.drain(..n.min(v.parked.len())).map(|p| p.size()).sum::<usize>();
            v.draining = false;
        }
        v.par = self.demux.video_par(v.stream);
        // Sin decodificador aqui (VP9 de mas de 1080p), el error que cuenta es el de la GPU.
        v.dec = match self.demux.local_video(v.stream) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                // Si lo que se perdio fue el proceso de GPU, se relanza: se le vuelve a pedir.
                let lost = why.kind() == io::ErrorKind::BrokenPipe && self.recoveries < MAX_RECOVERIES;
                if let VDec::Gpu(r) = &mut v.dec
                    && lost
                {
                    // Sin avisar: cerrar ahora cerraria el que se pide a continuacion.
                    r.abandon();
                }
                let Some(r) = lost.then(|| begin_gpu(&self.demux, v.stream, &self.o)).flatten() else { return Err(decode_error(why)) };
                self.recoveries += 1;
                VDec::Gpu(r)
            }
            Err(e) => return Err(decode_error(e)),
        };
        v.ready.clear();
        v.before = None;
        if let Some(k) = v.parked.iter().position(|p| p.keyframe) {
            v.parked_bytes -= v.parked.drain(..k).map(|p| p.size()).sum::<usize>();
            return Ok(true);
        }
        let read_all = v.finished && v.parked.is_empty();
        // Con un salto a medias se quiere la imagen de su destino (la de un video parado en su
        // final es la del ultimo fotograma, algo antes que el reloj).
        let clock = if self.preview { self.from } else { self.o.control.clock() };
        let at_end = read_all && self.demux.duration().is_some_and(|d| clock >= d - END_SLACK);
        // Sonando, solo se vuelve atras la imagen.
        let sounding = self.o.control.running() && !self.preview && self.seeking.is_none() && self.audio.as_ref().is_some_and(|a| a.started);
        let restarted = if sounding { self.restart_video(clock) } else { self.restart_at(clock) };
        if let Err(e) = restarted {
            // Con todo leido y el reloj ya en el final o mas alla, adonde el sistema no deja saltar:
            // no queda nada que mostrar (lo que retenia la GPU se pierde) y el video termina aqui,
            // en vez de acabar en error. Cualquier otro error del salto es un error.
            if !at_end {
                return Err(e);
            }
            let v = self.video.as_mut().expect("hay video");
            (v.draining, v.drained) = (true, true);
        }
        Ok(true)
    }

    /// Como [`Self::restart_at`], solo para la imagen: vuelve al fotograma clave anterior a `clock`
    /// y decodifica sin mostrar hasta alli, con el sonido siguiendo sin tocar (el navegador lo esta
    /// oyendo y el reloj no se para).
    fn restart_video(&mut self, clock: i64) -> Result<(), Failure> {
        let v = self.video.as_mut().expect("hay video");
        match &self.demux {
            Source::Mse(store) => store.seek_track(v.stream, clock),
            Source::File(d) => {
                d.seek(clock).map_err(decode_error)?;
                // Se releera tambien el sonido: lo ya leido no se repite.
                if let Some(a) = &mut self.audio {
                    a.resume = a.read_to;
                }
            }
        }
        v.parked.clear();
        v.ready.clear();
        v.before = None;
        (v.parked_bytes, v.finished, v.draining, v.drained, v.end, v.no_data) = (0, false, false, false, clock, false);
        self.open_streams = 1 + usize::from(self.audio.as_ref().is_some_and(|a| !a.finished));
        let flags = self.o.control.media_flags();
        self.o.control.set_media_flags(flags & !MEDIA_FINISHED);
        (self.from, self.ended) = (clock, false);
        Ok(())
    }

    /// Publica el fotograma que toca y descarta los que ya pasaron.
    fn present(&mut self) {
        let clock = self.o.control.clock();
        let Some(v) = &mut self.video else { return };
        if !self.visible && !self.preview {
            // Nadie mira: ni se copian (ni se muestran los que estan en la GPU, que se sueltan).
            let mut released = None;
            while v.ready.front().is_some_and(|f| f.time <= clock) {
                let f = v.ready.pop_front().expect("hay fotograma");
                v.end = f.time + f.duration;
                released = f.gpu_id().or(released);
            }
            if let (Some(id), VDec::Gpu(r)) = (released, &v.dec) {
                r.release(id);
            }
            return;
        }
        let Some(front) = v.ready.front() else { return };
        let (w, h) = front.size();
        if front.gpu_id().is_some() {
            // En la GPU: nada que copiar; se dice cual toca y el navegador lo compone.
            let dec = &v.dec;
            let due = take_due(
                &self.o.control,
                &mut v.ready,
                self.preview,
                clock,
                |f| (f.time, (0, 0)),
                (0, 0),
                |skipped| {
                    if let (Some(id), VDec::Gpu(r)) = (skipped.gpu_id(), dec) {
                        r.release(id);
                    }
                },
            );
            let Some(f) = due else { return };
            v.end = f.time + f.duration;
            if too_late(v, self.preview, &f, clock) {
                self.o.control.frames_dropped(1);
                if let (Some(id), VDec::Gpu(r)) = (f.gpu_id(), &v.dec) {
                    r.release(id);
                }
                return;
            }
            self.preview = false;
            show_size(v, f.natural(), &self.o);
            if let (Some(id), VDec::Gpu(r)) = (f.gpu_id(), &v.dec) {
                r.show(id);
                let (w, h) = f.size();
                self.o.control.set_frame_size(w, h);
                self.o.control.set_frame_time(f.time);
                // Que la pagina sepa que ya hay imagen y abra el hueco donde la GPU la pone.
                self.o.control.bump_frame_seq();
            }
            return;
        }
        if v.writer.as_ref().is_none_or(|x| (x.layout().width, x.layout().height) != (w, h)) {
            if v.asked != Some((w, h)) && w <= MAX_VIDEO_SIDE && h <= MAX_VIDEO_SIDE {
                v.asked = Some((w, h));
                let _ = self.o.chan.send(&FromMedia::VideoConfig { player: self.o.player, width: w, height: h }.encode());
            }
            return;
        }
        let Some(f) = take_due(&self.o.control, &mut v.ready, self.preview, clock, |f| (f.time, f.size()), (w, h), drop) else { return };
        v.end = f.time + f.duration;
        if too_late(v, self.preview, &f, clock) {
            self.o.control.frames_dropped(1);
            return;
        }
        self.preview = false;
        show_size(v, f.natural(), &self.o);
        self.o.control.set_frame_size(w, h);
        self.o.control.set_frame_time(f.time);
        let Some(v) = &mut self.video else { return };
        match (&mut v.writer, &f.frame) {
            (Some(w), Decoded::Local(frame)) => publish(w, &self.o.control, frame),
            (Some(w), Decoded::Soft(s)) => {
                let (matrix, full) = s.color();
                let mut line = Vec::new();
                w.publish(&self.o.control, s.time, matrix, full, |chroma, r, put| soft::rows(&s.frame, chroma, r, &mut line, put));
            }
            _ => return,
        }
        let _ = self.o.chan.send(&FromMedia::Frame { player: self.o.player }.encode());
    }

    /// Lleva al anillo lo que quepa del audio decodificado.
    fn feed_ring(&mut self) {
        if let Some(a) = &mut self.audio
            && a.started
            && !a.pcm.is_empty()
        {
            let n = a.ring.write(&a.pcm);
            a.pcm.drain(..n * 2);
        }
    }

    /// Decodifica un paso mas si hace falta. `false` si no hay nada que hacer por ahora.
    fn advance(&mut self) -> Result<bool, Failure> {
        // Sin la GPU se pasa a software aunque no falte decodificar nada (en pausa con la cola
        // llena): los fotogramas, tambien el que se veia, se fueron con ella.
        if (self.visible || self.preview)
            && let Some(Video { dec: VDec::Gpu(r), .. }) = &self.video
            && let Some(why) = r.lost()
        {
            return self.fall_back(why);
        }
        let (mut want_video, mut want_audio) = (false, false);
        if let Some(v) = &mut self.video {
            if self.visible || self.preview {
                want_video = v.ready.len() < VIDEO_AHEAD && !v.drained;
            } else {
                // Sin verse solo se guarda lo que hara falta para volver: desde el ultimo
                // fotograma clave que ya paso.
                let clock = self.o.control.clock();
                if let Some(n) = v.switch {
                    // Nadie lo ve: lo que queda de la configuracion anterior se tira y se cambia ya.
                    v.parked_bytes -= v.parked.drain(..n.min(v.parked.len())).map(|p| p.size()).sum::<usize>();
                    reopen(v, &self.demux, &self.o)?;
                }
                let keep = v.parked.iter().rposition(|p| p.keyframe && p.time <= clock).unwrap_or(0);
                if keep > 0 {
                    v.parked_bytes -= v.parked.drain(..keep).map(|p| p.size()).sum::<usize>();
                    v.dec.flush();
                }
                // Sin audio que marque el paso, se lee hasta el reloj.
                want_video = self.audio.is_none() && self.open_streams > 0 && v.parked.back().is_none_or(|p| p.time < clock);
            }
        }
        if let Some(a) = &self.audio {
            want_audio = a.pcm.len() < 8192 && !a.drained;
        }
        if want_audio {
            let a = self.audio.as_mut().expect("hay audio");
            let start = a.pcm.len();
            let mut raw = Vec::new();
            match a.dec.pull(&mut raw).map_err(decode_error)? {
                Some(c) => {
                    let ch = a.dec.channels() as usize;
                    let rate = a.dec.sample_rate();
                    to_stereo(&raw, ch, &mut a.pcm);
                    align(a, start, c.time, rate, self.from);
                    return Ok(true);
                }
                None => {
                    if let Some(p) = a.parked.front() {
                        if a.dec.push(p).map_err(decode_error)? {
                            a.parked_bytes -= a.parked.pop_front().map_or(0, |p| p.size());
                            return Ok(true);
                        }
                        // Lleno y sin salida: el video aun puede avanzar, pero no se lee mas.
                        self.decoder_full = true;
                    } else if a.finished {
                        if !std::mem::replace(&mut a.draining, true) {
                            a.dec.drain();
                            return Ok(true);
                        }
                        a.drained = true;
                        if !a.started {
                            // Nada que sonar desde aqui: un tramo vacio para que el reloj siga.
                            a.ring.begin(a.dec.sample_rate(), self.from);
                            a.started = true;
                        }
                        return Ok(true);
                    }
                }
            }
        }
        // El sonido necesita leer mas y puede sin aparcar demasiado video por delante.
        let audio_hungry = want_audio && self.audio.as_ref().is_some_and(|a| a.parked.is_empty() && !a.finished) && self.room_ahead();
        // La GPU aun no admite o no contesta: solo se sigue con el sonido.
        let mut video_waits = false;
        if want_video && (self.visible || self.preview) {
            let clock = self.o.control.clock();
            let v = self.video.as_mut().expect("hay video");
            // Muy por detras del reloj: se salta al ultimo fotograma clave que ya paso.
            if v.ready.is_empty()
                && v.parked.front().is_some_and(|p| p.time < clock - LATE)
                && let Some(k) = v.parked.iter().rposition(|p| p.keyframe && p.time <= clock).filter(|k| *k > 0)
            {
                v.parked_bytes -= v.parked.drain(..k).map(|p| p.size()).sum::<usize>();
                if let Some(n) = &mut v.switch {
                    *n = n.saturating_sub(k);
                }
                v.dec.skip();
            }
            let held = !v.dec.is_gpu() && v.switch.is_none() && back_to_gpu(v, &self.demux, &self.o);
            v.dec.set_patient(!audio_hungry);
            let t = Instant::now();
            let pulled = v.dec.pull();
            self.o.control.add(6, t.elapsed().as_micros() as u32);
            let pulled = match pulled {
                Err(e) if v.dec.is_gpu() => return self.fall_back(e),
                r => r.map_err(decode_error)?,
            };
            match pulled {
                Pulled::Frame(mut f) => {
                    f.par = v.par;
                    self.o.control.count(3);
                    self.o.control.frame_decoded();
                    // Anterior al punto de salto: solo servia de referencia.
                    if f.time + f.duration.max(1) > self.from {
                        v.before = None;
                        v.ready.push_back(f);
                    } else {
                        v.before = Some(f);
                    }
                    return Ok(true);
                }
                Pulled::Waiting => video_waits = true,
                Pulled::Input => {
                    if v.switch == Some(0) {
                        // Ya entro todo lo de la configuracion anterior: primero sale lo que el
                        // decodificador retiene y luego se cambia. Los fotogramas de la GPU viven en
                        // su flujo: se cambia cuando ya se han mostrado (mientras, el audio sigue).
                        if !std::mem::replace(&mut v.draining, true) {
                            v.dec.drain();
                            return Ok(true);
                        }
                        if !v.dec.is_gpu() || v.ready.is_empty() {
                            reopen(v, &self.demux, &self.o)?;
                            return Ok(true);
                        }
                    } else if held {
                        video_waits = true;
                    } else if let Some(p) = v.parked.front() {
                        let t = Instant::now();
                        let pushed = v.dec.push(p, v.ready.len());
                        self.o.control.add(5, t.elapsed().as_micros() as u32);
                        let pushed = match pushed {
                            Err(e) if v.dec.is_gpu() => return self.fall_back(e),
                            r => r.map_err(decode_error)?,
                        };
                        if pushed {
                            v.parked_bytes -= v.parked.pop_front().map_or(0, |p| p.size());
                            if let Some(n) = &mut v.switch {
                                *n = n.saturating_sub(1);
                            }
                            return Ok(true);
                        }
                        video_waits = true;
                    } else if v.finished {
                        if !std::mem::replace(&mut v.draining, true) {
                            v.dec.drain();
                            return Ok(true);
                        }
                        v.drained = true;
                        // El salto quedo detras del ultimo fotograma (con Media Source Extensions el
                        // navegador no sabe la duracion y salta al reloj final; o el audio es mas largo
                        // que la imagen): se ve ese ultimo, como en Chrome. Tambien al volver atras
                        // solo la imagen con el sonido ya mas alla de ella.
                        if v.ready.is_empty() {
                            v.ready.extend(v.before.take());
                        }
                        return Ok(true);
                    }
                }
            }
        }
        if video_waits {
            self.decoder_full = true;
            // El sonido no espera a la imagen: se sigue leyendo lo suyo.
            return if audio_hungry && self.open_streams > 0 { self.read_packet(true, false) } else { Ok(false) };
        }
        if (want_audio || want_video) && self.open_streams > 0 && !self.decoder_full {
            return self.read_packet(want_audio, want_video);
        }
        Ok(false)
    }

    /// Si se puede leer un archivo para el sonido sin video que lo reciba: hasta la mitad de lo
    /// que se admite aparcado (con Media Source Extensions el video no se lee).
    fn room_ahead(&self) -> bool {
        matches!(self.demux, Source::Mse(_)) || self.video.as_ref().is_none_or(|v| v.parked_bytes < MAX_PARKED / 2)
    }

    /// Lee una muestra comprimida y la aparca en su flujo. Puede esperar a la red (o, con Media
    /// Source Extensions, a que la pagina anada datos del flujo que hace falta). `false` si no
    /// habia nada que leer (un cambio de configuracion pendiente sin audio que pedir).
    fn read_packet(&mut self, want_audio: bool, want_video: bool) -> Result<bool, Failure> {
        self.o.control.count(2);
        let next = match &self.demux {
            Source::File(d) => {
                let t = Instant::now();
                let r = d.read();
                self.o.control.add(4, t.elapsed().as_micros() as u32);
                r.map_err(decode_error)?
            }
            Source::Mse(store) => {
                let audio = self.audio.as_ref().filter(|a| want_audio && !a.finished).map(|a| a.stream);
                let video = self.video.as_ref().filter(|v| want_video && !v.finished && v.switch.is_none()).map(|v| v.stream);
                if audio.is_none() && video.is_none() {
                    return Ok(false);
                }
                // Primero sin esperar a ninguno: el sonido agotado no puede retener la imagen que si
                // esta (con `WAIT` por fotograma, un decodificador que pide varios antes de dar el
                // primero tardaba lo que dura el tramo).
                let mut got = Demuxed::Gap;
                for s in [audio, video].into_iter().flatten() {
                    got = store.try_read(s).map_err(decode_error)?;
                    if !matches!(got, Demuxed::Gap) {
                        break;
                    }
                    if let Some(a) = self.audio.as_mut().filter(|a| a.stream == s) {
                        a.no_data = true;
                    }
                    if let Some(v) = self.video.as_mut().filter(|v| v.stream == s) {
                        v.no_data = true;
                    }
                }
                if let (Demuxed::Gap, Some(s)) = (&got, video.or(audio)) {
                    // Con imagen por presentar no se espera aqui: se retrasarian sus fotogramas.
                    if self.o.control.running() && self.video.as_ref().is_some_and(|v| !v.ready.is_empty()) {
                        return Ok(false);
                    }
                    got = store.read(s).map_err(decode_error)?;
                }
                got
            }
        };
        match next {
            Demuxed::Packet(p) => {
                let (q, bytes) = match (&mut self.video, &mut self.audio) {
                    (Some(v), _) if v.stream == p.stream => {
                        v.no_data = false;
                        (&mut v.parked, &mut v.parked_bytes)
                    }
                    (_, Some(a)) if a.stream == p.stream => {
                        a.no_data = false;
                        // Releido tras volver atras solo la imagen: ya se oyo o esta en cola.
                        if p.time.saturating_add(p.duration() / 2) < a.resume {
                            return Ok(true);
                        }
                        a.read_to = a.read_to.max(p.time.saturating_add(p.duration()));
                        (&mut a.parked, &mut a.parked_bytes)
                    }
                    _ => return Ok(true),
                };
                *bytes += p.size();
                q.push_back(p);
                if *bytes > MAX_PARKED {
                    return Err(decode_error(io::Error::other("flujos demasiado separados en el archivo")));
                }
            }
            Demuxed::StreamEnd(i) => {
                // Uno que ya habia acabado puede repetirlo al volver atras solo la imagen.
                if let Some(v) = self.video.as_mut().filter(|v| v.stream == i && !v.finished) {
                    v.finished = true;
                    self.open_streams = self.open_streams.saturating_sub(1);
                }
                if let Some(a) = self.audio.as_mut().filter(|a| a.stream == i && !a.finished) {
                    a.finished = true;
                    self.open_streams = self.open_streams.saturating_sub(1);
                }
            }
            Demuxed::FormatChanged(i) => {
                if let Some(v) = self.video.as_mut().filter(|v| v.stream == i) {
                    // Lo aparcado aun es de la configuracion anterior: se cambia tras decodificarlo.
                    match &self.demux {
                        Source::Mse(_) => (v.switch, v.reconfigured) = (Some(v.parked.len()), true),
                        // El demultiplexador del sistema avisa cuando ya toca: por software.
                        Source::File(_) => {
                            forget_next_gpu(v, &self.o);
                            v.reconfigured = true;
                            v.par = self.demux.video_par(i);
                            v.dec = VDec::Local(self.demux.video_decoder(i).map_err(decode_error)?);
                        }
                    }
                }
                if let Some(a) = self.audio.as_mut().filter(|a| a.stream == i) {
                    a.dec = self.demux.audio_decoder(i).map_err(decode_error)?;
                }
            }
            Demuxed::Gap => {}
        }
        Ok(true)
    }

    /// Con Media Source Extensions, el video puede acabarse antes que el audio (la pagina aun no
    /// ha anadido mas): como en Chrome, el reloj se para al llegar al final de lo que hay de
    /// imagen, en vez de seguir solo con el sonido mas alla de `buffered`.
    fn report_starving(&self) {
        let clock = self.o.control.clock();
        let starving = self.visible
            && !self.preview
            && self.seeking.is_none()
            && self
                .video
                .as_ref()
                .is_some_and(|v| v.no_data && !v.finished && v.switch.is_none() && v.ready.is_empty() && v.parked.is_empty() && clock >= v.end);
        let flags = self.o.control.media_flags();
        let want = if starving { flags | MEDIA_STARVING } else { flags & !MEDIA_STARVING };
        if want != flags {
            self.o.control.set_media_flags(want);
        }
        // Lo de arriba llega cuando este bucle mira, y para entonces el reloj puede haber pasado del
        // final de la imagen (en un equipo cargado, decimas de segundo). El tope se publica en cuanto
        // la pagina anade, mucho antes de que el reloj llegue: el navegador no lo pasa.
        let limit = match &self.demux {
            Source::Mse(store) if self.visible && !self.preview && self.seeking.is_none() && self.video.as_ref().is_some_and(|v| !v.finished) => {
                store.video_limit(clock)
            }
            _ => None,
        };
        if self.o.control.video_limit() != limit {
            self.o.control.set_video_limit(limit);
        }
    }

    /// Cuenta al navegador lo que cambio.
    fn report(&mut self) {
        self.report_starving();
        let video_first = self.video.is_none() || !self.preview || self.video.as_ref().is_some_and(|v| v.drained && v.ready.is_empty());
        // Con audio ya en el anillo: quien reproduzca nada mas acabar el salto no se queda sin datos.
        let audio_first = self.audio.as_ref().is_none_or(|a| a.started && (a.ring.queued() > 0 || a.drained));
        if !(video_first && audio_first) {
            return;
        }
        let video_done = self.video.as_ref().is_none_or(|v| v.drained && v.ready.is_empty());
        let audio_done = self.audio.as_ref().is_none_or(|a| a.drained && a.pcm.is_empty());
        // Sin verse, el video no llega a drenarse: manda el fin de los flujos.
        let hidden_done = !self.visible && self.open_streams == 0;
        // Con Media Source Extensions puede no haber mas que un tramo corto: con todo lo anadido ya
        // listo se puede reproducir, como en Chrome.
        let filled = self
            .video
            .as_ref()
            .is_none_or(|v| v.drained || !self.visible || v.ready.len() >= VIDEO_AHEAD - 1 || (v.no_data && v.parked.is_empty() && !v.ready.is_empty()))
            && self.audio.as_ref().is_none_or(|a| {
                // Al menos una decima de segundo: con menos se pararia nada mas empezar.
                a.drained || a.ring.free() < a.ring.queued() || (a.no_data && a.parked.is_empty() && a.ring.queued() * 10 >= a.dec.sample_rate() as usize)
            });
        // Un salto acaba con el destino listo y lo siguiente decodificandose: Chrome da entonces
        // `HAVE_ENOUGH_DATA` ya en `seeked`, este todo lo que sigue decodificado o no.
        for m in readiness(self.o.player, &mut self.state, filled, &mut self.seeking, self.from) {
            self.send(m);
        }
        if audio_done && self.audio.is_some() {
            let flags = self.o.control.media_flags();
            if flags & MEDIA_AUDIO_DONE == 0 {
                self.o.control.set_media_flags(flags | MEDIA_AUDIO_DONE);
            }
        }
        if (video_done || hidden_done) && audio_done && !self.ended {
            let flags = self.o.control.media_flags();
            if flags & MEDIA_FINISHED == 0 {
                self.o.control.set_media_flags(flags | MEDIA_FINISHED);
            }
            let end = self.video.as_ref().map_or(0, |v| v.end.max(v.parked.back().map_or(0, |p| p.time)));
            let quiet = self.audio.as_ref().is_none_or(|a| a.ring.queued() == 0);
            if quiet && self.o.control.running() && self.o.control.clock() >= end {
                self.ended = true;
                self.send(FromMedia::Ended { player: self.o.player });
            }
        }
        let now = Instant::now();
        if self.last_ranges.as_ref().is_none_or(|(t, _)| now.duration_since(*t) >= Duration::from_millis(250)) {
            let r = self.o.cache.ranges();
            if self.last_ranges.as_ref().is_none_or(|(_, old)| *old != r) {
                self.send(FromMedia::Buffered { player: self.o.player, ranges: r.clone() });
            }
            self.last_ranges = Some((now, r));
        }
    }
}

/// Coloca en el tiempo lo que se acaba de decodificar: al empezar un tramo recorta lo anterior
/// al destino o rellena el hueco con silencio, y abre el anillo.
fn align(a: &mut Audio, start: usize, time: i64, rate: u32, from: i64) {
    if a.started {
        return;
    }
    let frames = (a.pcm.len() - start) / 2;
    let per = |t: i64| (i128::from(t) * i128::from(rate) / i128::from(TICKS_PER_SECOND)) as usize;
    if time < from {
        let cut = per(from - time).min(frames);
        a.pcm.drain(start..start + cut * 2);
        if cut == frames {
            return;
        }
    } else if time > from {
        let silence = per((time - from).min(MAX_SILENCE));
        a.pcm.splice(start..start, std::iter::repeat_n(0.0, silence * 2));
    }
    a.ring.begin(rate, from);
    a.started = true;
}

/// Decodificador del flujo `index`: en el proceso de GPU si el navegador lo permite y es H.264,
/// y si no (o si falla al abrirlo) por software.
/// Lo que puede esperar un video HEVC a que el proceso de GPU este listo. En frio (primera
/// ejecucion de un binario, comprobacion de firmas de lo que el controlador inyecta) se han
/// visto mas de 10 s.
const HEVC_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

fn hevc_unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "HEVC solo se decodifica por hardware")
}

/// Abre un decodificador HEVC con `open` hasta `deadline`. Un rechazo (`Unsupported`: el
/// navegador aun no tiene proceso de GPU con HEVC) espera con `wait` su aviso y lo reintenta;
/// cualquier otro error termina. No depende del orden de los avisos: si el aviso llego antes de
/// este intento (y se perdio), el intento ya sale bien.
fn open_hevc<R>(deadline: Instant, mut open: impl FnMut() -> io::Result<R>, mut wait: impl FnMut(Duration) -> bool) -> io::Result<R> {
    loop {
        match open() {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            other => return other,
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || !wait(left) {
            return Err(hevc_unsupported());
        }
    }
}

/// Abre en el proceso de GPU un video sin otra via (HEVC, VP9 por encima de lo que va por
/// software). Se intenta aunque el navegador no haya avisado (`ready` es de H.264: dice si alguna
/// ventana compone por GPU, y estos no lo necesitan). Quien decide es el navegador; si aun no hay
/// proceso de GPU que lo decodifique, lo rechaza y avisa cuando lo haya ([`open_hevc`]).
/// Esperar al proceso de GPU no es un decodificador atascado: como la red, no cuenta para el
/// vigilante.
#[allow(clippy::too_many_arguments)]
fn open_hardware_only(
    player: u32,
    chan: &Arc<Channel>,
    shared: &Arc<remote::Shared>,
    codec: u8,
    width: u32,
    height: u32,
    config: &[u8],
    control: &Control<Arc<Shm>>,
) -> io::Result<Remote> {
    let open = || {
        control.set_blocked(true);
        let r = Remote::open(player, chan.clone(), shared.clone(), codec, width, height, config.to_vec());
        control.set_blocked(false);
        r
    };
    open_hevc(Instant::now() + HEVC_READY_TIMEOUT, open, |left| wait_gpu(shared, control, left))
}

/// Decodificador del flujo `index`. H.264: en el proceso de GPU si el navegador lo permite
/// (`ready`) y si no (o si falla al abrirlo) por software. HEVC y el VP9 grande: solo en el
/// proceso de GPU (nunca por software), ver [`open_hardware_only`]; si el proceso de GPU esta
/// arrancando, el navegador contesta cuando acaba (que si o que no).
fn open_video(
    demux: &Source,
    index: u32,
    player: u32,
    chan: &Arc<Channel>,
    gpu: Option<&Arc<remote::Shared>>,
    ready: bool,
    control: &Control<Arc<Shm>>,
) -> io::Result<VDec> {
    match (gpu, demux.gpu_config(index)) {
        (shared, Some((VIDEO_CODEC_HEVC, w, h, config))) => {
            let shared = shared.ok_or_else(hevc_unsupported)?;
            open_hardware_only(player, chan, shared, VIDEO_CODEC_HEVC, w, h, &config, control).map(VDec::Gpu)
        }
        // VP9 mayor de lo que se decodifica por software: como HEVC, solo en la GPU.
        (Some(shared), Some((VIDEO_CODEC_VP9, w, h, config))) if !rsm_media::vp9::software_ok(w, h) => {
            open_hardware_only(player, chan, shared, VIDEO_CODEC_VP9, w, h, &config, control).map(VDec::Gpu)
        }
        (Some(shared), Some((codec, w, h, config))) if ready => {
            control.set_blocked(true);
            let r = Remote::open(player, chan.clone(), shared.clone(), codec, w, h, config);
            control.set_blocked(false);
            match r {
                Ok(r) => Ok(VDec::Gpu(r)),
                Err(_) => demux.local_video(index),
            }
        }
        _ => demux.local_video(index),
    }
}

/// Espera como mucho `left` a que el navegador permita el proceso de GPU.
fn wait_gpu(shared: &remote::Shared, control: &Control<Arc<Shm>>, left: Duration) -> bool {
    control.set_blocked(true);
    let ok = shared.wait_ready(left);
    control.set_blocked(false);
    ok
}

/// Cambio de configuracion: un decodificador nuevo con la de las muestras que siguen, en la GPU si
/// el anterior estaba alli (se cierra antes su flujo, que es el mismo) y si no por software.
fn reopen(v: &mut Video, demux: &Source, o: &Shared) -> Result<(), Failure> {
    (v.switch, v.draining) = (None, false);
    v.par = demux.video_par(v.stream);
    forget_next_gpu(v, o);
    if let VDec::Gpu(r) = &mut v.dec {
        r.close();
        // Sus fotogramas se iban con su flujo.
        v.ready.clear();
        v.before = None;
        // Sin esperar la respuesta, que el sonido sigue: si no lo abre, `advance` pasa a software.
        if let Some(r) = begin_gpu(demux, v.stream, o) {
            v.dec = VDec::Gpu(r);
            return Ok(());
        }
    }
    v.dec = demux.local_video(v.stream).map_err(decode_error)?;
    Ok(())
}

/// Pide el decodificador en la GPU para la configuracion actual de `stream`, sin esperar.
fn begin_gpu(demux: &Source, stream: u32, o: &Shared) -> Option<Remote> {
    let (codec, w, h, config) = demux.gpu_config(stream)?;
    Remote::begin(o.player, o.chan.clone(), o.gpu.as_ref()?.clone(), codec, w, h, config).ok()
}

/// Vuelta a la GPU en un fotograma clave cuando el navegador avisa de que se puede (tambien tras
/// relanzar su proceso). Se pide sin esperar, que el sonido sigue: `true` mientras no contesta, y
/// ese fotograma clave espera (lo ya decodificado por software se sigue mostrando).
fn back_to_gpu(v: &mut Video, demux: &Source, o: &Shared) -> bool {
    let Some(shared) = &o.gpu else { return false };
    if !v.parked.front().is_some_and(|p| p.keyframe) {
        return false;
    }
    if v.next_gpu.is_none() && shared.take_ready() {
        v.next_gpu = begin_gpu(demux, v.stream, o);
    }
    let Some(r) = &mut v.next_gpu else { return false };
    match r.poll_open() {
        Ok(false) => return true,
        Ok(true) => {
            if let Some(r) = v.next_gpu.take() {
                v.dec = VDec::Gpu(r);
            }
        }
        // Se perdio antes de contestar: se sigue por software.
        Err(_) => v.next_gpu = None,
    }
    false
}

/// Lo pedido para volver a la GPU ya no sirve (otra configuracion): se pedira con la nueva.
fn forget_next_gpu(v: &mut Video, o: &Shared) {
    if v.next_gpu.take().is_some()
        && let Some(shared) = &o.gpu
    {
        shared.ready();
    }
}

/// Alcanzando al reloj tras un paron (la GPU ocupada), como en Chrome lo muy atrasado no se
/// muestra y cuenta como perdido. Uno de cada [`MAX_LATE_RUN`] si se muestra, o un decodificador
/// mas lento que el video dejaria la imagen quieta; y el final, siempre.
fn too_late(v: &mut Video, preview: bool, f: &Ready, clock: i64) -> bool {
    let late = !preview && f.time.saturating_add(f.duration) < clock - LATE && !(v.finished && v.parked.is_empty()) && v.late_run < MAX_LATE_RUN;
    v.late_run = if late { v.late_run + 1 } else { 0 };
    late
}

/// Saca de `ready` lo que ya toca segun `clock` y devuelve el que se muestra (con `preview`, al
/// menos el primero: la imagen previa a reproducir); los que se saltaron por llegar tarde se suman
/// a los perdidos de `control`: de los que ya tocaban solo se ve el ultimo, y Chrome cuenta los
/// demas como perdidos. La imagen previa no cuenta. `skip` recibe cada uno que no se muestra.
/// Solo los de tamano `size`, el de la memoria compartida actual: tras un cambio de calidad, el
/// primero del tamano nuevo se queda delante hasta que llegue su memoria (se pide al verlo
/// primero). Publicarlo en la del tamano anterior lo recortaba. En la GPU no hay memoria que
/// recortar: `key` y `size` dan lo mismo para todos.
fn take_due<T, M: SharedBytes>(
    control: &Control<M>,
    ready: &mut VecDeque<T>,
    preview: bool,
    clock: i64,
    key: impl Fn(&T) -> (i64, (u32, u32)),
    size: (u32, u32),
    mut skip: impl FnMut(T),
) -> Option<T> {
    let mut due = None;
    if preview && ready.front().is_some_and(|f| key(f).1 == size) {
        due = ready.pop_front();
    }
    let mut popped = 0u32;
    while ready.front().is_some_and(|f| key(f).0 <= clock && key(f).1 == size) {
        if let Some(old) = due.take() {
            skip(old);
        }
        due = ready.pop_front();
        popped += 1;
    }
    control.frames_dropped(popped.saturating_sub(1));
    due
}

/// Copia la zona visible a la memoria compartida como NV12.
fn publish(w: &mut FrameWriter<Shm>, control: &Control<Arc<Shm>>, f: &VideoFrame) {
    let fmt = f.format;
    let matrix = match fmt.matrix {
        ColorMatrix::Bt601 => 0,
        ColorMatrix::Bt709 => 1,
        ColorMatrix::Bt2020 => 2,
    };
    let (stride, ch) = (fmt.stride as usize, fmt.coded_height as usize);
    let (cx, cy) = (fmt.crop_x as usize & !1, fmt.crop_y as usize & !1);
    let width = fmt.width as usize;
    let pairs = width.div_ceil(2);
    let mut line = vec![0u8; pairs * 2];
    let _ = f.with_data(|d| {
        w.publish(control, f.time, matrix, fmt.full_range, |chroma, r, put| {
            if !chroma {
                let at = (cy + r) * stride + cx;
                if let Some(s) = d.get(at..at + width) {
                    put(s);
                }
                return;
            }
            let row = cy / 2 + r;
            let base = stride * ch;
            match fmt.layout {
                PixelLayout::Nv12 => {
                    let at = base + row * stride + cx;
                    if let Some(s) = d.get(at..at + pairs * 2) {
                        put(s);
                    }
                }
                PixelLayout::I420 | PixelLayout::Yv12 => {
                    let half = stride / 2;
                    let plane = half * (ch / 2);
                    let (a, b) = (base + row * half + cx / 2, base + plane + row * half + cx / 2);
                    if let (Some(a), Some(b)) = (d.get(a..a + pairs), d.get(b..b + pairs)) {
                        let (u, v) = if fmt.layout == PixelLayout::I420 { (a, b) } else { (b, a) };
                        rsm_media::yuv::interleave(u, v, &mut line);
                        put(&line);
                    }
                }
            }
        });
    });
}

/// Lo que se cuenta al navegador cuando hay datos para seguir, en orden: el estado si sube y,
/// despues, el fin del salto en curso (`seeked` llega con los datos ya contados). Un salto acaba
/// con `HAVE_ENOUGH_DATA` aunque no este todo decodificado, como en Chrome.
fn readiness(player: u32, state: &mut u8, filled: bool, seeking: &mut Option<u32>, from: i64) -> Vec<FromMedia> {
    let mut out = Vec::new();
    let now = if filled || seeking.is_some() { 4 } else { 2 };
    if now > *state {
        *state = now;
        out.push(FromMedia::Ready { player, state: now });
    }
    if let Some(seq) = seeking.take() {
        out.push(FromMedia::Seeked { player, seq, ticks: from });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::ipc::{SharedAccess, SharedHandle};

    /// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
    /// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
    fn omitida(motivo: impl std::fmt::Display) {
        let prueba = std::thread::current().name().unwrap_or("?").to_string();
        let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
    }

    #[test]
    fn a_frame_of_another_size_waits_for_its_own_memory() {
        // Ultimos fotogramas de la calidad baja y primeros de la alta, todos ya vencidos.
        let (low, high) = ((320, 180), (640, 360));
        let mut q: VecDeque<(i64, (u32, u32))> = [(10, low), (20, low), (30, high), (40, high)].into();
        type F = (i64, (u32, u32));
        let key: fn(&F) -> F = |f| *f;
        let control = Control(rsm_media::shared::LocalBytes::new(rsm_media::shared::CONTROL_LEN));
        let take_due = |q: &mut VecDeque<F>, clock, preview, key: fn(&F) -> F, size| take_due(&control, q, preview, clock, key, size, drop);
        assert_eq!(take_due(&mut q, 100, false, key, low), Some((20, low)), "el ultimo del tamano de la memoria");
        assert_eq!(q.front(), Some(&(30, high)), "el de otro tamano no se publica en ella");
        assert_eq!(take_due(&mut q, 100, false, key, low), None);
        assert_eq!(take_due(&mut q, 100, false, key, high), Some((40, high)), "con su memoria, sale");
        // Con vista previa sale el primero aunque no le toque, si es del tamano.
        let mut q: VecDeque<(i64, (u32, u32))> = [(50, high), (60, high)].into();
        assert_eq!(take_due(&mut q, 0, true, key, high), Some((50, high)));
        assert_eq!(take_due(&mut q, 0, true, key, low), None);
    }

    fn refused() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "sin proceso de GPU con HEVC")
    }

    /// El video se abre antes de que haya proceso de GPU con HEVC (o antes de que una ventana
    /// componga por GPU): el navegador rechaza el intento y avisa despues; con el aviso se reintenta.
    #[test]
    fn hevc_opened_before_the_gpu_retries_on_the_notice() {
        let shared = remote::Shared::default();
        let mut tries = 0;
        let r = open_hevc(
            Instant::now() + Duration::from_secs(600),
            || {
                tries += 1;
                if tries == 1 {
                    // El navegador lo rechaza y, al tener GPU, avisa (tras el rechazo).
                    shared.ready();
                    return Err(refused());
                }
                Ok(tries)
            },
            |left| shared.wait_ready(left),
        );
        assert_eq!(r.ok(), Some(2), "abre al segundo intento, tras el aviso");
    }

    /// El aviso llego antes de que el proceso de medios supiera del video (y se perdio, o se
    /// borro al empezar el intento): no hace falta, el intento sale bien sin esperar nada.
    #[test]
    fn hevc_notice_lost_before_open_does_not_block() {
        let shared = remote::Shared::default();
        shared.ready();
        assert!(shared.take_ready(), "el aviso temprano se consume (como al abrir)");
        let mut waits = 0;
        let r = open_hevc(
            Instant::now() + Duration::from_secs(600),
            || Ok(()),
            |left| {
                waits += 1;
                shared.wait_ready(left)
            },
        );
        assert!(r.is_ok());
        assert_eq!(waits, 0, "con GPU disponible no se espera ningun aviso");
    }

    /// Sin aviso dentro del plazo, el video falla como no admitido; y otros errores (proceso de
    /// GPU perdido) no se reintentan.
    #[test]
    fn hevc_without_notice_fails_and_other_errors_end() {
        let shared = remote::Shared::default();
        let r: io::Result<()> = open_hevc(Instant::now() + Duration::from_millis(1), || Err(refused()), |left| shared.wait_ready(left));
        assert_eq!(r.err().map(|e| e.kind()), Some(io::ErrorKind::Unsupported));
        let mut tries = 0;
        let r: io::Result<()> = open_hevc(
            Instant::now() + Duration::from_secs(600),
            || {
                tries += 1;
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "proceso de GPU perdido"))
            },
            |_| panic!("un error que no es rechazo no espera"),
        );
        assert_eq!(r.err().map(|e| e.kind()), Some(io::ErrorKind::BrokenPipe));
        assert_eq!(tries, 1);
    }

    #[test]
    fn late_frames_are_dropped_and_counted() {
        let take = |q: &[i64], first: Option<i64>, clock: i64| {
            let control = Control(rsm_media::shared::LocalBytes::new(rsm_media::shared::CONTROL_LEN));
            control.frames_dropped(5);
            let mut q: VecDeque<i64> = first.into_iter().chain(q.iter().copied()).collect();
            let mut skipped = Vec::new();
            let due = take_due(&control, &mut q, first.is_some(), clock, |t| (*t, (0, 0)), (0, 0), |t| skipped.push(t));
            (due, control.video_frames().1 - 5, skipped, q.into_iter().collect::<Vec<_>>())
        };
        // A tiempo: uno y sin perdidas; nada aun: ninguno.
        assert_eq!(take(&[10, 20, 30], None, 15), (Some(10), 0, vec![], vec![20, 30]));
        assert_eq!(take(&[10, 20], None, 5), (None, 0, vec![], vec![10, 20]));
        // Con retraso se muestra el ultimo que ya tocaba y los anteriores se pierden.
        assert_eq!(take(&[10, 20, 30, 40], None, 35), (Some(30), 2, vec![10, 20], vec![40]));
        // La imagen previa se suelta sin contar como perdida.
        assert_eq!(take(&[10, 20], Some(0), 15), (Some(10), 0, vec![0], vec![20]));
        assert_eq!(take(&[10, 20], Some(0), 25), (Some(20), 1, vec![0, 10], vec![]));
        assert_eq!(take(&[10], Some(0), 5), (Some(0), 0, vec![], vec![10]));
    }

    /// El estado sube antes de `seeked`, y un salto acaba siempre con 4 (Chrome da `seeked` con
    /// `readyState` 4); sin salto y sin llenar, 2; lo que no sube no se repite.
    #[test]
    fn readiness_reports_the_state_before_seeked() {
        let (mut state, mut seeking) = (1, Some(7));
        let got = readiness(3, &mut state, false, &mut seeking, 90);
        assert_eq!(got, [FromMedia::Ready { player: 3, state: 4 }, FromMedia::Seeked { player: 3, seq: 7, ticks: 90 }]);
        assert_eq!((state, seeking), (4, None));
        assert_eq!(readiness(3, &mut state, true, &mut seeking, 90), []);
        let mut state = 1;
        assert_eq!(readiness(3, &mut state, false, &mut None, 0), [FromMedia::Ready { player: 3, state: 2 }]);
        assert_eq!(readiness(3, &mut state, false, &mut None, 0), []);
        assert_eq!(readiness(3, &mut state, true, &mut None, 0), [FromMedia::Ready { player: 3, state: 4 }]);
        // Ya en 4 (un salto que no bajo el estado del proceso): solo `seeked`.
        assert_eq!(readiness(3, &mut state, false, &mut Some(8), 5), [FromMedia::Seeked { player: 3, seq: 8, ticks: 5 }]);
    }

    /// Duracion de un fotograma de [`clip`], que tiene 30.
    const FRAME: i64 = TICKS_PER_SECOND / 30;

    /// Un MP4 H.264 de un segundo, sin sonido.
    /// Un segundo de imagen (30 fotogramas) y `sound` segundos de audio AAC (0, sin audio).
    fn clip(name: &str, sound: u32) -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!("rsm-mediaproc-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let mut w = rsm_sys::media::MediaWriter::create(&path).unwrap();
        let v = w.add_h264(320, 180, 30, 500_000).unwrap();
        let a = (sound > 0).then(|| w.add_aac(48_000, 2).unwrap());
        for f in 0..30u32 {
            let mut picture = vec![128u8; 320 * 180 * 3 / 2];
            picture[..320 * 180].fill(60 + f as u8 * 5);
            w.write(v, &picture, i64::from(f) * FRAME, FRAME).unwrap();
        }
        for tenth in 0..sound * 10 {
            let silence = vec![0u8; 4800 * 4];
            w.write(a.unwrap(), &silence, i64::from(tenth) * TICKS_PER_SECOND / 10, TICKS_PER_SECOND / 10).unwrap();
        }
        w.finish().unwrap();
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        data
    }

    /// Un MP4 progresivo con un segundo de FLAC estereo a 48 kHz (tramas de 4096 muestras con
    /// subtramas constantes): Windows lo demultiplexa y lo decodifica el propio.
    fn flac_mp4() -> Vec<u8> {
        use rsm_codecs::flac;
        let bx = |kind: &[u8], body: &[u8]| [&((body.len() + 8) as u32).to_be_bytes(), kind, body].concat();
        let full = |kind: &[u8], flags: u32, rest: &[u8]| bx(kind, &[&flags.to_be_bytes(), rest].concat());
        let be = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
        let frames: Vec<Vec<u8>> = (0..12u8)
            .map(|n| {
                let mut f = vec![0xFF, 0xF8, 0xCA, 0x18, n];
                f.push(flac::crc8(&f));
                f.extend_from_slice(&[0, 0x10, 0, 0, 0xF0, 0]);
                let crc = flac::crc16(&f);
                f.extend_from_slice(&crc.to_be_bytes());
                f
            })
            .collect();
        let mut info = [0u8; 34];
        info[..4].copy_from_slice(&[0x10, 0, 0x10, 0]);
        info[10..14].copy_from_slice(&[0x0B, 0xB8, 0x02, 0xF0]);
        let dfla = full(b"dfLa", 0, &[&[0x80, 0, 0, 34][..], &info].concat());
        let entry = bx(b"fLaC", &[&[0; 6][..], &[0, 1], &[0; 8], &[0, 2, 0, 16, 0, 0, 0, 0], &be(&[48_000 << 16]), &dfla].concat());
        let (n, total) = (frames.len() as u32, frames.len() as u32 * 4096);
        let matrix = be(&[0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000]);
        let ftyp = bx(b"ftyp", b"isom\0\0\x02\0isommp41");
        let moov = |data_at: u32| {
            let mvhd = full(b"mvhd", 0, &[&be(&[0, 0, 48_000, total, 0x10000])[..], &[1, 0], &[0; 10], &matrix, &[0; 24], &be(&[2])].concat());
            let tkhd = full(b"tkhd", 3, &[&be(&[0, 0, 1, 0, total])[..], &[0; 12], &[1, 0, 0, 0], &matrix, &[0; 8]].concat());
            let mdhd = full(b"mdhd", 0, &[&be(&[0, 0, 48_000, total])[..], &[0x55, 0xC4, 0, 0]].concat());
            let hdlr = full(b"hdlr", 0, &[&[0; 4][..], b"soun", &[0; 13]].concat());
            let dinf = bx(b"dinf", &full(b"dref", 0, &[be(&[1]), full(b"url ", 1, &[])].concat()));
            let sizes: Vec<u32> = frames.iter().map(|f| f.len() as u32).collect();
            let stbl = bx(
                b"stbl",
                &[
                    full(b"stsd", 0, &[be(&[1]), entry.clone()].concat()),
                    full(b"stts", 0, &be(&[1, n, 4096])),
                    full(b"stsc", 0, &be(&[1, 1, n, 1])),
                    full(b"stsz", 0, &[be(&[0, n]), be(&sizes)].concat()),
                    full(b"stco", 0, &be(&[1, data_at])),
                ]
                .concat(),
            );
            let minf = bx(b"minf", &[full(b"smhd", 0, &[0; 4]), dinf, stbl].concat());
            bx(b"moov", &[mvhd, bx(b"trak", &[tkhd, bx(b"mdia", &[mdhd, hdlr, minf].concat())].concat())].concat())
        };
        let data_at = (ftyp.len() + moov(0).len() + 8) as u32;
        [ftyp.clone(), moov(data_at), bx(b"mdat", &frames.concat())].concat()
    }

    #[test]
    fn flac_inside_mp4_plays_with_our_decoder() {
        let mut f = Fake::open_clip(flac_mp4(), 0);
        f.control.set_clock(0, true);
        f.listen(TICKS_PER_SECOND * 9 / 10);
        assert_eq!((f.ears.rate, f.ears.segments), (48_000, 1));
    }

    /// Como [`clip`] pero de `seconds` segundos y con sonido (en silencio). Los dos duran lo
    /// mismo: el escritor del sistema se atasca decenas de segundos si no.
    fn av_clip(name: &str, seconds: u32) -> Vec<u8> {
        write_clip(name, seconds, false).expect("H.264 y AAC")
    }

    /// Con `hevc`, el video en HEVC a 640x360, o `None` si no hay codificador.
    fn write_clip(name: &str, seconds: u32, hevc: bool) -> Option<Vec<u8>> {
        let dir = std::env::temp_dir().join(format!("rsm-mediaproc-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        use rsm_sys::media::MediaWriter;
        let (w, h) = if hevc { (640, 360) } else { (320, 180) };
        let opened = if hevc { MediaWriter::create_with_hardware(&path) } else { MediaWriter::create(&path) };
        let mut out = opened.ok()?;
        let v = if hevc { out.add_hevc(w as u32, h as u32, 30, 800_000) } else { out.add_h264(w as u32, h as u32, 30, 500_000) }.ok()?;
        let a = out.add_aac(48_000, 2).ok()?;
        let chunk = vec![0u8; 1600 * 4];
        for f in 0..seconds * 30 {
            let mut picture = vec![128u8; w * h * 3 / 2];
            picture[..w * h].fill(60 + (f % 30) as u8 * 5);
            out.write(v, &picture, i64::from(f) * FRAME, FRAME).ok()?;
            out.write(a, &chunk, i64::from(f) * FRAME, FRAME).ok()?;
        }
        let data = out.finish().ok().and_then(|()| std::fs::read(&path).ok());
        let _ = std::fs::remove_dir_all(&dir);
        data
    }

    /// Lo que la prueba decide que hace el proceso de GPU de mentira y lo que ha visto.
    #[derive(Default)]
    struct FakeGpu {
        /// Ocupado: los fotogramas (o la respuesta de abrir o de vaciar) se guardan aqui hasta
        /// que la prueba los suelta.
        hold_frames: bool,
        hold_open: bool,
        hold_drain: bool,
        frames: Vec<remote::GpuFrame>,
        drain: Option<u32>,
        opens: u32,
        packets: u32,
        times: std::collections::HashMap<u32, i64>,
        /// Instante del ultimo fotograma que el reproductor mando mostrar.
        shown: i64,
    }

    /// El navegador escuchando: recoge el anillo y lleva el reloj con lo que ha sonado.
    struct Ears {
        ring: rsm_media::shared::RingReader<Shm>,
        /// Tramas recogidas en total y tramos de audio vistos.
        heard: u64,
        segments: u32,
        start: i64,
        rate: u32,
    }

    /// Un reproductor entero con el navegador y el proceso de GPU de mentira: la GPU devuelve en
    /// el acto cada muestra, salvo que la prueba la tenga ocupada.
    struct Fake {
        gpu: Arc<std::sync::Mutex<FakeGpu>>,
        ears: Ears,
        /// Imagen por software: su memoria y el instante del ultimo fotograma leido.
        video: Option<rsm_media::shared::FrameReader<Shm>>,
        soft_shown: i64,
        control: Arc<Control<Arc<Shm>>>,
        cache: Arc<Cache>,
        shared: Arc<remote::Shared>,
        tx: wait::Sender<Cmd>,
        /// Lo que el reproductor cuenta al navegador, salvo lo de la GPU.
        told: mpsc::Receiver<FromMedia>,
        player: Option<std::thread::JoinHandle<()>>,
    }

    impl Fake {
        /// Parado en `clock`.
        fn open(name: &str, clock: i64) -> Fake {
            Fake::open_clip(clip(name, 0), clock)
        }

        fn open_clip(data: Vec<u8>, clock: i64) -> Fake {
            Fake::start(data, clock, false)
        }

        fn start(data: Vec<u8>, clock: i64, running: bool) -> Fake {
            Fake::start_with(data, None, clock, running)
        }

        fn start_with(data: Vec<u8>, mse: Option<Arc<Store>>, clock: i64, running: bool) -> Fake {
            let (mine, browser) = Channel::pair().unwrap();
            let mine = Arc::new(mine);
            let shm = |len| Shm(rsm_sys::ipc::SharedMemory::create(len).unwrap());
            let control = Arc::new(Control(Arc::new(shm(rsm_media::shared::CONTROL_LEN))));
            control.set_clock(clock, running);
            let cache = Arc::new(Cache::new(1, Some(data.len() as u64), true, mine.clone(), control.clone()));
            cache.push(0, 0, &data);
            cache.end(0, data.len() as u64, false);
            let shared = Arc::new(remote::Shared::default());
            shared.ready();
            let (tx, rx) = wait::channel();
            let (tell, told) = mpsc::channel();
            let gpu = shared.clone();
            let fake = Arc::new(std::sync::Mutex::new(FakeGpu::default()));
            let state = fake.clone();
            std::thread::spawn(move || {
                let mut frame = 0;
                while let Ok(b) = browser.recv() {
                    let mut s = state.lock().unwrap();
                    match FromMedia::decode(&b) {
                        Ok(FromMedia::GpuOpen { .. }) => {
                            s.opens += 1;
                            if !s.hold_open {
                                gpu.opened(true);
                            }
                        }
                        Ok(FromMedia::GpuPacket { generation, time, duration, .. }) => {
                            frame += 1;
                            s.packets += 1;
                            s.times.insert(frame, time);
                            let f = remote::GpuFrame { generation, frame, time, duration, width: 320, height: 180 };
                            if s.hold_frames {
                                s.frames.push(f);
                            } else {
                                gpu.frame(f);
                            }
                        }
                        Ok(FromMedia::GpuDrain { generation, .. }) => {
                            if s.hold_drain {
                                s.drain = Some(generation);
                            } else {
                                gpu.drained(generation);
                            }
                        }
                        Ok(FromMedia::GpuShow { frame, .. }) => s.shown = s.times.get(&frame).copied().unwrap_or(s.shown),
                        Ok(FromMedia::GpuRelease { .. }) => {}
                        Ok(m) => {
                            if tell.send(m).is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                }
            });
            let ring_len = rsm_media::shared::ring_len(1 << 12);
            let (ring_mine, ring_theirs) = pair(ring_len);
            let ears = Ears { ring: rsm_media::shared::RingReader::new(ring_mine).unwrap(), heard: 0, segments: 0, start: 0, rate: 0 };
            let o = Opened {
                player: 1,
                container: Container::Mp4,
                mse,
                cache: cache.clone(),
                control: control.clone(),
                audio: ring_theirs,
                chan: mine,
                rx,
                pulse: Arc::default(),
                gpu: Some(shared.clone()),
            };
            let player = Some(std::thread::spawn(move || run(o)));
            Fake { gpu: fake, ears, video: None, soft_shown: -1, control, cache, shared, tx, told, player }
        }

        /// Recoge audio y avanza el reloj hasta haber oido `ticks` en total. El tope de espera
        /// solo corta un audio parado.
        fn listen(&mut self, ticks: i64) {
            let until = Instant::now() + Duration::from_secs(60);
            let mut out = Vec::new();
            loop {
                let e = &mut self.ears;
                let (s, new) = e.ring.segment();
                if new {
                    e.segments += 1;
                    (e.start, e.rate) = (s.start, s.rate);
                }
                if e.rate != 0 {
                    if (e.heard as i64) * TICKS_PER_SECOND / i64::from(e.rate) >= ticks {
                        return;
                    }
                    out.clear();
                    // Poco a poco: el reloj avanza como sonando, no de golpe.
                    let n = e.ring.read(&mut out, 480);
                    if n > 0 {
                        e.heard += n as u64;
                        self.control.set_clock(e.start + e.ring.position() as i64 * TICKS_PER_SECOND / i64::from(e.rate), true);
                    }
                }
                assert!(Instant::now() < until, "sin audio: {} tramas oidas, {} tramos", self.ears.heard, self.ears.segments);
                self.pictures();
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Atiende la imagen por software, si la hay.
        fn pictures(&mut self) {
            let layout = FrameLayout::new(320, 180).unwrap();
            while let Ok(m) = self.told.try_recv() {
                match m {
                    FromMedia::VideoConfig { width, height, .. } => {
                        let (mine, theirs) = pair(layout.total_len());
                        self.video = rsm_media::shared::FrameReader::new(mine, layout);
                        self.tx.send(Cmd::Frames(theirs, width, height)).unwrap();
                    }
                    FromMedia::Frame { .. } => {
                        if let Some((_, info)) = self.video.as_mut().and_then(|r| r.begin()) {
                            self.soft_shown = info.time;
                        }
                    }
                    FromMedia::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
        }

        /// Sigue oyendo hasta que la imagen (por la GPU o por software) alcanza `at`.
        fn catch_up(&mut self, at: i64) {
            let mut heard = self.ears.heard as i64 * TICKS_PER_SECOND / i64::from(self.ears.rate);
            while self.gpu.lock().unwrap().shown.max(self.soft_shown) < at {
                heard += TICKS_PER_SECOND / 20;
                assert!(heard < 20 * TICKS_PER_SECOND, "la imagen no alcanza {at}: {} y {}", self.gpu.lock().unwrap().shown, self.soft_shown);
                self.listen(heard);
            }
        }

        /// Espera a que se hayan recogido `n` fotogramas (el tope solo corta un cuelgue).
        fn wait_decoded(&self, n: u32) {
            let until = Instant::now() + Duration::from_secs(120);
            while self.control.video_frames().0 < n {
                assert!(Instant::now() < until, "decodificados {} de {n}", self.control.video_frames().0);
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// La imagen que el reproductor publica en memoria compartida: el instante de su fotograma.
        /// Le da la memoria cuando la pida; un error suyo hace fallar la prueba.
        fn software_picture(&self) -> i64 {
            let layout = FrameLayout::new(320, 180).unwrap();
            let mut reader = None;
            loop {
                match self.told.recv_timeout(Duration::from_secs(120)).expect("sin imagen por software") {
                    FromMedia::VideoConfig { width, height, .. } => {
                        assert_eq!((width, height), (320, 180));
                        let mine = rsm_sys::ipc::SharedMemory::create(layout.total_len()).unwrap();
                        let theirs = mine.share_with(rsm_sys::process::current_process(), SharedAccess::ReadWrite).unwrap();
                        let theirs = rsm_sys::ipc::SharedMemory::open_received(SharedHandle(theirs.0), layout.total_len(), SharedAccess::ReadWrite).unwrap();
                        reader = rsm_media::shared::FrameReader::new(Shm(mine), layout);
                        self.tx.send(Cmd::Frames(Shm(theirs), width, height)).unwrap();
                    }
                    FromMedia::Frame { .. } => return reader.as_mut().and_then(|r| r.begin()).expect("publicado").1.time,
                    FromMedia::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
        }
    }

    /// Memoria compartida vista desde los dos lados.
    fn pair(len: usize) -> (Shm, Shm) {
        let mine = rsm_sys::ipc::SharedMemory::create(len).unwrap();
        let theirs = mine.share_with(rsm_sys::process::current_process(), SharedAccess::ReadWrite).unwrap();
        let theirs = rsm_sys::ipc::SharedMemory::open_received(SharedHandle(theirs.0), len, SharedAccess::ReadWrite).unwrap();
        (Shm(mine), Shm(theirs))
    }

    /// Un video de `seconds` s con sonido sonando desde el principio por la GPU.
    fn playing(name: &str, seconds: u32) -> Fake {
        let mut f = Fake::start(av_clip(name, seconds), 0, true);
        f.listen(TICKS_PER_SECOND);
        assert!(f.gpu.lock().unwrap().packets > 0, "por la GPU");
        f
    }

    /// La GPU ocupada deja de devolver fotogramas: el sonido sigue sin cortarse (antes se paraba
    /// al vaciarse el anillo, porque no se leia nada mas mientras la GPU no admitiera video), y la
    /// imagen lo alcanza despues descartando lo atrasado.
    #[test]
    fn audio_goes_on_while_the_gpu_is_busy() {
        let mut f = playing("ocupada", 6);
        f.gpu.lock().unwrap().hold_frames = true;
        f.listen(TICKS_PER_SECOND * 7 / 2);
        assert_eq!(f.ears.segments, 1, "sin cortes: un solo tramo");
        let held = {
            let mut s = f.gpu.lock().unwrap();
            s.hold_frames = false;
            std::mem::take(&mut s.frames)
        };
        for frame in held {
            f.shared.frame(frame);
        }
        f.catch_up(TICKS_PER_SECOND * 7 / 2);
        assert_eq!(f.ears.segments, 1);
    }

    /// El proceso de GPU muere sonando: el video sigue por software sin que el audio vuelva a
    /// empezar (antes se saltaba todo y sonaba un corte).
    #[test]
    fn audio_goes_on_when_the_gpu_is_lost() {
        let mut f = playing("perdida", 6);
        f.shared.lost();
        f.listen(TICKS_PER_SECOND * 3);
        f.catch_up(TICKS_PER_SECOND * 3);
        assert_eq!(f.ears.segments, 1, "sin cortes: un solo tramo");
    }

    /// El proceso de GPU relanzado tarda en abrir el decodificador: mientras, el video sigue por
    /// software y el sonido no se para (antes se esperaba la respuesta dentro del reproductor).
    #[test]
    fn audio_goes_on_while_the_relaunched_gpu_opens() {
        // Con un fotograma clave cada 3 s.
        let mut f = playing("relanzada", 6);
        f.shared.lost();
        f.listen(TICKS_PER_SECOND * 3 / 2);
        f.gpu.lock().unwrap().hold_open = true;
        f.shared.ready();
        // En el fotograma clave de los 3 s se pide abrir y ahi espera la imagen, con el sonido
        // siguiendo.
        f.listen(TICKS_PER_SECOND * 4);
        let before = {
            let mut s = f.gpu.lock().unwrap();
            assert_eq!(s.opens, 2, "se volvio a pedir la GPU");
            s.hold_open = false;
            s.packets
        };
        f.shared.opened(true);
        f.listen(TICKS_PER_SECOND * 9 / 2);
        f.catch_up(TICKS_PER_SECOND * 9 / 2);
        assert!(f.gpu.lock().unwrap().packets > before, "de vuelta en la GPU");
        assert_eq!(f.ears.segments, 1, "sin cortes: un solo tramo");
    }

    /// Media Source con `video` s de HEVC (solo lo decodifica la GPU, que aqui es de mentira) y
    /// `sound` s de Opus en silencio, ya terminado.
    fn mse_store(video: i64, sound: i64) -> Arc<Store> {
        use rsm_protocol::{MseFrame, MseOp, MseTrack};
        let mut hvcc = vec![1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, 0x0F, 3];
        for kind in [32u8, 33, 34] {
            hvcc.extend_from_slice(&[0x80 | kind, 0, 1, 0, 3, kind << 1, 1, 7]);
        }
        let picture_track =
            MseTrack { id: 1, video: true, codec: rsm_protocol::MSE_CODEC_HEVC, a: 640, b: 360, config: rsm_protocol::Bytes(hvcc), par_h: 1, par_v: 1 };
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, 2, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0]);
        let audio =
            MseTrack { id: 2, video: false, codec: rsm_protocol::MSE_CODEC_OPUS, a: 48_000, b: 2, config: rsm_protocol::Bytes(head), par_h: 1, par_v: 1 };
        let store = Arc::new(Store::default());
        store.apply(MseOp::Tracks { tracks: vec![picture_track, audio] }).unwrap();
        let add = |track, sample: &dyn Fn(i64) -> (Vec<u8>, bool), count: i64, duration: i64| {
            let mut data = Vec::new();
            let frames = (0..count)
                .map(|i| {
                    let (bytes, key) = sample(i);
                    data.extend_from_slice(&bytes);
                    MseFrame { pts: i * duration, dts: i * duration, duration, size: bytes.len() as u32, key, discard: 0 }
                })
                .collect();
            store.apply(MseOp::Data { track, data: rsm_protocol::Bytes(data) }).unwrap();
            store.apply(MseOp::Frames { track, frames }).unwrap();
        };
        let picture = |i: i64| {
            let key = i % 60 == 0;
            (vec![0, 0, 0, 4, if key { 19 << 1 } else { 1 << 1 }, 1, 0xAF, 0x01], key)
        };
        add(1, &picture, video * 30, FRAME);
        add(2, &|_| (vec![0xFC], true), sound * 50, TICKS_PER_SECOND / 50);
        store.apply(MseOp::End { ended: true }).unwrap();
        store
    }

    /// Lo mismo con Media Source Extensions, donde cada pista se lee por su lado.
    #[test]
    fn audio_goes_on_while_the_gpu_is_busy_with_media_source() {
        let mut f = Fake::start_with(Vec::new(), Some(mse_store(6, 6)), 0, true);
        f.listen(TICKS_PER_SECOND);
        f.gpu.lock().unwrap().hold_frames = true;
        f.listen(TICKS_PER_SECOND * 7 / 2);
        assert_eq!(f.ears.segments, 1, "sin cortes: un solo tramo");
        let held = {
            let mut s = f.gpu.lock().unwrap();
            s.hold_frames = false;
            std::mem::take(&mut s.frames)
        };
        let dropped = f.control.video_frames().1;
        for frame in held {
            f.shared.frame(frame);
        }
        f.catch_up(TICKS_PER_SECOND * 7 / 2);
        // Lo que volvio tarde no se muestra: cuenta como perdido.
        assert!(f.control.video_frames().1 >= dropped + 10, "{} -> {}", dropped, f.control.video_frames().1);
    }

    /// Un HEVC no tiene otra via que la GPU: si su proceso muere se le vuelve a pedir (mientras se
    /// relanza, el navegador tarda en contestar), con el sonido siguiendo sin cortes. Antes el
    /// video terminaba en error.
    #[test]
    fn a_hevc_video_asks_the_relaunched_gpu_again_and_its_audio_goes_on() {
        let Some(data) = write_clip("hevc-perdida", 6, true) else {
            omitida("sin codificador HEVC");
            return;
        };
        let mut f = Fake::start(data, 0, true);
        f.listen(TICKS_PER_SECOND);
        let before = {
            let mut s = f.gpu.lock().unwrap();
            s.hold_open = true;
            (s.opens, s.packets)
        };
        f.shared.lost();
        f.listen(TICKS_PER_SECOND * 3);
        assert_eq!(f.gpu.lock().unwrap().opens, before.0 + 1, "se vuelve a pedir");
        f.gpu.lock().unwrap().hold_open = false;
        f.shared.opened(true);
        f.listen(TICKS_PER_SECOND * 4);
        f.catch_up(TICKS_PER_SECOND * 4);
        assert!(f.gpu.lock().unwrap().packets > before.1, "decodificado otra vez en la GPU");
        assert_eq!(f.ears.segments, 1, "sin cortes: un solo tramo");
    }

    /// La GPU tarda en contestar al vaciado del final de la imagen: el sonido que queda sigue.
    #[test]
    fn audio_goes_on_while_the_gpu_drains() {
        let mut f = Fake::start_with(Vec::new(), Some(mse_store(2, 5)), 0, true);
        f.gpu.lock().unwrap().hold_drain = true;
        f.listen(TICKS_PER_SECOND * 9 / 2);
        let drain = f.gpu.lock().unwrap().drain.take().expect("se pidio vaciar");
        f.shared.drained(drain);
        assert_eq!(f.ears.segments, 1);
    }

    /// Con el sonido ya mas alla del ultimo fotograma, perder la GPU vuelve atras solo la imagen:
    /// se ve ese ultimo, no un hueco.
    #[test]
    fn a_gpu_lost_past_the_last_picture_while_sounding_shows_it() {
        let end = 30 * FRAME;
        let mut f = Fake::start(clip("sonando-final", 2), 0, true);
        f.listen(TICKS_PER_SECOND * 3 / 2);
        f.shared.lost();
        let until = Instant::now() + Duration::from_secs(60);
        while f.soft_shown < 0 {
            assert!(Instant::now() < until, "sin imagen por software");
            f.pictures();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(f.soft_shown < end && end - f.soft_shown < FRAME * 3 / 2, "el ultimo fotograma, no {}", f.soft_shown);
        assert_eq!(f.ears.segments, 1);
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.shared.close();
            self.cache.close();
            if let Some(p) = self.player.take() {
                let _ = p.join();
            }
        }
    }

    /// Un video parado con la cola llena no manda ni recoge nada mas de la GPU: al perderla tiene
    /// que notarlo igual y publicar por software la imagen de su instante. Antes se quedaba con la
    /// de antes (o en negro) hasta que se reproducia.
    #[test]
    fn a_paused_video_that_loses_the_gpu_shows_its_picture_in_software() {
        let at = 15 * FRAME + FRAME / 2;
        let f = Fake::open("parado", at);
        // Los 16 que ya tocan y los que tiene por delante: ahi se queda.
        f.wait_decoded(16 + VIDEO_AHEAD as u32);
        f.shared.lost();
        let shown = f.software_picture();
        assert!(shown <= at && at < shown + FRAME, "la imagen de {at}: {shown}");
    }

    /// La GPU se pierde con un video parado en su final: el navegador salta a algo antes (el reloj
    /// sigue en el final, donde ya no hay fotograma) y el reproductor tiene que pasar a software
    /// sin cambiar el destino de ese salto. Volvia al reloj y no publicaba ninguna imagen.
    #[test]
    fn a_gpu_lost_in_the_middle_of_a_seek_keeps_its_target() {
        let end = 30 * FRAME;
        let f = Fake::open("final", end);
        f.wait_decoded(30);
        // En el orden del navegador: primero `GpuLost` (llega al hilo del canal) y luego el salto.
        f.shared.lost();
        f.tx.send(Cmd::Seek(end - TICKS_PER_SECOND / 20, 0)).unwrap();
        // Con el reloj en el final, lo que se ve es el ultimo fotograma.
        let shown = f.software_picture();
        assert!(shown < end && end - shown < FRAME * 3 / 2, "el ultimo fotograma antes de {end}: {shown}");
    }

    /// Un video terminado pierde la GPU y el navegador salta a su reloj, que esta detras del ultimo
    /// fotograma: con Media Source Extensions no sabe la duracion, y en un archivo con el audio mas
    /// largo que la imagen el reloj acaba despues de ella. No quedaba ninguna imagen (negro).
    #[test]
    fn a_seek_past_the_last_picture_shows_it() {
        let end = 30 * FRAME;
        let f = Fake::open_clip(clip("audio-largo", 2), end);
        f.wait_decoded(30);
        f.shared.lost();
        f.tx.send(Cmd::Seek(end + TICKS_PER_SECOND / 2, 0)).unwrap();
        let shown = f.software_picture();
        assert!(shown < end && end - shown < FRAME * 3 / 2, "el ultimo fotograma, no {shown}");
    }
}
