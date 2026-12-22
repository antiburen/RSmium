//! Un reproductor dentro del proceso de medios: demultiplexa, decodifica un poco por delante
//! del reloj y publica cada fotograma cuando le toca.
//!
//! El reloj lo lleva el navegador (es quien tiene el dispositivo de audio) y se lee de la
//! memoria de control. El audio se adelanta hasta llenar el anillo; la imagen, unos pocos
//! fotogramas. Con las colas llenas el hilo duerme.

use super::Shm;
use super::cache::Cache;
use super::mse::Store;
use super::opus::ADec;
use super::remote::{self, GpuFrame, Remote};
use super::soft::{self, SoftFrame, SoftVp9};
use rsm_media::audio::to_stereo;
use rsm_media::shared::{Control, FrameLayout, FrameWriter, MEDIA_AUDIO_DONE, MEDIA_FINISHED, MEDIA_STARVING, RingWriter, SharedBytes};
use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
use rsm_protocol::media::FromMedia;
use rsm_protocol::{MAX_MEDIA_TICKS, MAX_VIDEO_SIDE};
use rsm_sys::ipc::Channel;
use rsm_sys::media::{ColorMatrix, Container, Demuxed, Demuxer, Packet, PixelLayout, StreamKind, TICKS_PER_SECOND, VideoDecoder, VideoFormat, VideoFrame};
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
/// Margen con el que el reloj ya esta en el final del video (ver `fall_back`).
const END_SLACK: i64 = TICKS_PER_SECOND / 20;
/// Hueco de audio que se rellena con silencio como maximo.
const MAX_SILENCE: i64 = 10 * TICKS_PER_SECOND;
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
    pub rx: mpsc::Receiver<Cmd>,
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
                _ => None,
            },
            Source::Mse(s) => s
                .video_config(i)
                .map(|(hevc, w, h, c)| (if hevc { VIDEO_CODEC_HEVC } else { VIDEO_CODEC_H264 }, w, h, c))
                .or_else(|| s.vp9_config(i).map(|(w, h)| (VIDEO_CODEC_VP9, w, h, Vec::new()))),
        }
    }

    /// Decodificador en este proceso: VP9 de Media Source Extensions con el propio (hasta
    /// 1080p); lo demas con el del sistema.
    fn local_video(&self, i: u32) -> io::Result<VDec> {
        if let Source::Mse(s) = self
            && let Some((w, h)) = s.vp9_config(i)
        {
            return SoftVp9::new(w, h).map(|d| VDec::Soft(Box::new(d)));
        }
        self.video_decoder(i).map(VDec::Local)
    }
    fn audio_decoder(&self, i: u32) -> io::Result<ADec> {
        match self {
            Source::File(d) => d.audio_decoder(i).map(ADec::System),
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
    fn pull(&mut self) -> io::Result<Option<Ready>> {
        Ok(match self {
            VDec::Local(d) => d.pull()?.map(|f| Ready { time: f.time, duration: f.duration, frame: Decoded::Local(f) }),
            VDec::Gpu(r) => r.pull()?.map(|f| Ready { time: f.time, duration: f.duration, frame: Decoded::Gpu(f) }),
            VDec::Soft(d) => d.pull().map(|f| Ready { time: f.time, duration: f.duration, frame: Decoded::Soft(f) }),
        })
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
            VDec::Local(d) => d.format().map(|f| display_size(&f)),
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
}

impl Ready {
    fn size(&self) -> (u32, u32) {
        match &self.frame {
            Decoded::Local(f) => (f.format.width, f.format.height),
            Decoded::Gpu(f) => (f.width, f.height),
            Decoded::Soft(f) => f.size(),
        }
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
}

struct Shared {
    gpu: Option<Arc<remote::Shared>>,
    player: u32,
    cache: Arc<Cache>,
    control: Arc<Control<Arc<Shm>>>,
    chan: Arc<Channel>,
    rx: mpsc::Receiver<Cmd>,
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
                    finished: false,
                    draining: false,
                    drained: false,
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
            Some(v) => v.dec.size().ok_or_else(|| decode_error(io::Error::other("video sin formato")))?,
            None => (0, 0),
        };
        let duration = demux.duration().map_or(-1, |d| d.min(MAX_MEDIA_TICKS));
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
            match self.o.rx.recv_timeout(wait) {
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
            self.open_streams += 1;
        }
        (self.from, self.preview, self.ended) = (ticks, true, false);
        Ok(())
    }

    /// El proceso de GPU fallo o dejo de componer este video: se sigue por software desde el
    /// siguiente fotograma clave aparcado o, si no lo hay (un video con un solo fotograma clave),
    /// desde el anterior al instante actual, como un salto que la pagina no ve. Los fotogramas que
    /// estaban en la GPU se pierden.
    fn fall_back(&mut self, why: io::Error) -> Result<bool, Failure> {
        let v = self.video.as_mut().expect("hay video");
        if let Some(n) = v.switch.take() {
            // El decodificador nuevo es ya de la configuracion siguiente: lo anterior no le sirve.
            v.parked_bytes -= v.parked.drain(..n.min(v.parked.len())).map(|p| p.size()).sum::<usize>();
            v.draining = false;
        }
        // Sin decodificador aqui (VP9 de mas de 1080p), el error que cuenta es el de la GPU.
        v.dec = match self.demux.local_video(v.stream) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return Err(decode_error(why)),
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
        if let Err(e) = self.restart_at(clock) {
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
            self.preview = false;
            if let (Some(id), VDec::Gpu(r)) = (f.gpu_id(), &v.dec) {
                r.show(id);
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
        self.preview = false;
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
                v.dec.flush();
            }
            // Paso a la GPU en un fotograma clave, si el navegador aviso de que ya se puede.
            if !v.dec.is_gpu()
                && v.switch.is_none()
                && v.parked.front().is_some_and(|p| p.keyframe)
                && let Some(g) = self.o.gpu.as_ref().filter(|g| g.take_ready())
                && let Ok(VDec::Gpu(r)) = open_video(&self.demux, v.stream, self.o.player, &self.o.chan, Some(g), true, &self.o.control)
            {
                v.dec = VDec::Gpu(r);
            }
            let t = Instant::now();
            let pulled = v.dec.pull();
            self.o.control.add(6, t.elapsed().as_micros() as u32);
            let pulled = match pulled {
                Err(e) if v.dec.is_gpu() => return self.fall_back(e),
                r => r.map_err(decode_error)?,
            };
            match pulled {
                Some(f) => {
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
                None => {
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
                        self.decoder_full = true;
                        return Ok(false);
                    } else if v.finished {
                        if !std::mem::replace(&mut v.draining, true) {
                            v.dec.drain();
                            return Ok(true);
                        }
                        v.drained = true;
                        // El salto quedo detras del ultimo fotograma (con Media Source Extensions el
                        // navegador no sabe la duracion y salta al reloj final; o el audio es mas largo
                        // que la imagen): se ve ese ultimo, como en Chrome.
                        if self.preview && v.ready.is_empty() {
                            v.ready.extend(v.before.take());
                        }
                        return Ok(true);
                    }
                }
            }
        }
        if (want_audio || want_video) && self.open_streams > 0 && !self.decoder_full {
            return self.read_packet(want_audio, want_video);
        }
        Ok(false)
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
                let mut got = Demuxed::Gap;
                for s in [audio, video].into_iter().flatten() {
                    got = store.read(s, &self.o.control).map_err(decode_error)?;
                    if !matches!(got, Demuxed::Gap) {
                        break;
                    }
                }
                // El video es lo ultimo que se pide: un hueco aqui es que no hay video.
                if let (Demuxed::Gap, Some(_), Some(v)) = (&got, video, self.video.as_mut()) {
                    v.no_data = true;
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
                    (_, Some(a)) if a.stream == p.stream => (&mut a.parked, &mut a.parked_bytes),
                    _ => return Ok(true),
                };
                *bytes += p.size();
                q.push_back(p);
                if *bytes > MAX_PARKED {
                    return Err(decode_error(io::Error::other("flujos demasiado separados en el archivo")));
                }
            }
            Demuxed::StreamEnd(i) => {
                self.open_streams = self.open_streams.saturating_sub(1);
                if let Some(v) = self.video.as_mut().filter(|v| v.stream == i) {
                    v.finished = true;
                }
                if let Some(a) = self.audio.as_mut().filter(|a| a.stream == i) {
                    a.finished = true;
                }
            }
            Demuxed::FormatChanged(i) => {
                if let Some(v) = self.video.as_mut().filter(|v| v.stream == i) {
                    // Lo aparcado aun es de la configuracion anterior: se cambia tras decodificarlo.
                    match &self.demux {
                        Source::Mse(_) => v.switch = Some(v.parked.len()),
                        // El demultiplexador del sistema avisa cuando ya toca: por software.
                        Source::File(_) => v.dec = VDec::Local(self.demux.video_decoder(i).map_err(decode_error)?),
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
        let filled = self.video.as_ref().is_none_or(|v| v.drained || !self.visible || v.ready.len() >= VIDEO_AHEAD - 1)
            && self.audio.as_ref().is_none_or(|a| a.drained || a.ring.free() < a.ring.queued());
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
    if let VDec::Gpu(r) = &mut v.dec {
        r.close();
        // Sus fotogramas se iban con su flujo.
        v.ready.clear();
        v.before = None;
        if let Ok(d) = open_video(demux, v.stream, o.player, &o.chan, o.gpu.as_ref(), true, &o.control) {
            v.dec = d;
            return Ok(());
        }
    }
    v.dec = demux.local_video(v.stream).map_err(decode_error)?;
    Ok(())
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

/// Tamano natural: la zona visible con la relacion de aspecto del pixel aplicada.
fn display_size(f: &VideoFormat) -> (u32, u32) {
    let w = u64::from(f.width) * u64::from(f.par.0) / u64::from(f.par.1.max(1));
    ((w.clamp(1, u64::from(MAX_VIDEO_SIDE))) as u32, f.height)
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

    /// Un reproductor entero con el navegador y el proceso de GPU de mentira: la GPU devuelve en
    /// el acto cada muestra anterior al primer salto.
    struct Fake {
        control: Arc<Control<Arc<Shm>>>,
        cache: Arc<Cache>,
        shared: Arc<remote::Shared>,
        tx: mpsc::Sender<Cmd>,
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
            let (mine, browser) = Channel::pair().unwrap();
            let mine = Arc::new(mine);
            let shm = |len| Shm(rsm_sys::ipc::SharedMemory::create(len).unwrap());
            let control = Arc::new(Control(Arc::new(shm(rsm_media::shared::CONTROL_LEN))));
            control.set_clock(clock, false);
            let cache = Arc::new(Cache::new(1, Some(data.len() as u64), true, mine.clone(), control.clone()));
            cache.push(0, 0, &data);
            cache.end(0, data.len() as u64, false);
            let shared = Arc::new(remote::Shared::default());
            shared.ready();
            let (tx, rx) = mpsc::channel();
            let (tell, told) = mpsc::channel();
            let gpu = shared.clone();
            std::thread::spawn(move || {
                let mut frame = 0;
                while let Ok(b) = browser.recv() {
                    match FromMedia::decode(&b) {
                        Ok(FromMedia::GpuOpen { .. }) => gpu.opened(true),
                        Ok(FromMedia::GpuPacket { generation, time, duration, .. }) if generation == 0 => {
                            frame += 1;
                            gpu.frame(remote::GpuFrame { generation, frame, time, duration, width: 320, height: 180 });
                        }
                        Ok(FromMedia::GpuDrain { generation, .. }) => gpu.drained(generation),
                        Ok(FromMedia::GpuPacket { .. } | FromMedia::GpuShow { .. } | FromMedia::GpuRelease { .. }) => {}
                        Ok(m) => {
                            if tell.send(m).is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                }
            });
            let o = Opened {
                player: 1,
                container: Container::Mp4,
                mse: None,
                cache: cache.clone(),
                control: control.clone(),
                audio: shm(rsm_media::shared::ring_len(1 << 12)),
                chan: mine,
                rx,
                pulse: Arc::default(),
                gpu: Some(shared.clone()),
            };
            let player = Some(std::thread::spawn(move || run(o)));
            Fake { control, cache, shared, tx, told, player }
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
