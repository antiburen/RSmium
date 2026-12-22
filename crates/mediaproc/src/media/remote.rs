//! Decodificador de video que vive en el proceso de GPU (DXVA).
//!
//! El reproductor sigue decidiendo aqui que se decodifica y cuando se muestra cada fotograma;
//! solo cambia donde se decodifica: las muestras comprimidas van, por el navegador, al proceso
//! de GPU, y vuelven numeros de fotograma con su tiempo. Los pixeles no pasan nunca por la CPU.
//! Si el proceso de GPU falla, el reproductor sigue por software ([`super::player`]).

use rsm_protocol::Bytes;
use rsm_protocol::media::FromMedia;
use rsm_sys::ipc::Channel;
use rsm_sys::media::Packet;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Muestras enviadas cuyo fotograma aun no ha vuelto. Con menos margen que un bufer de imagenes,
/// el decodificador se quedaria esperando entrada para siempre (el flujo no siempre dice cuanto
/// reordena). El proceso de GPU guarda los fotogramas contando con este tope.
const MAX_IN_FLIGHT: usize = rsm_protocol::gpu::MAX_VIDEO_IN_FLIGHT;
// Abrir y vaciar esperan su respuesta sin plazo de reloj (con el equipo cargado, cualquier plazo
// perdia videos sanos): el navegador garantiza que llega, o que llega [`Shared::lost`]. Contesta que
// no si no hay proceso de GPU, avisa si el proceso muere o se cuelga (latido) y lo mata si deja
// sin respuesta una apertura o un vaciado mientras contesta a lo demas; y si el reproductor se
// cierra, tambien acaba la espera ([`Shared::close`], desde `Handle`, en `super`).
/// Un decodificador que no reordena (VP9) devuelve cada fotograma en cuanto lo decodifica: basta
/// con lo que el reproductor tiene por delante y dos de margen, uno decodificandose y otro en
/// camino. Cada fotograma retenido de mas es una textura en la GPU (12 MB a 2160p).
const IN_ORDER_HELD: usize = super::player::VIDEO_AHEAD + 2;
/// Fotogramas ocultos sueltos seguidos como mucho (VP9): no cuentan en el cupo, y sin tope un
/// flujo hecho solo de ellos llenaria la cola hacia el proceso de GPU. En WebM y MP4 van en una
/// supertrama con uno que se muestra.
const MAX_HIDDEN_RUN: usize = 24;
/// Con el cupo lleno y sin fotogramas durante este tiempo, el proceso de GPU no decodifica este
/// video: se sigue por software. Solo si hay software al que pasar: con HEVC (solo por hardware)
/// rendirse es romper el video, y un proceso de GPU lento por un equipo cargado no es uno que no
/// decodifica (si de verdad se cuelga, el navegador lo ve por su latido y llega [`Shared::lost`]).
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// Espera breve a que el proceso de GPU conteste algo cuando no hay otra cosa que hacer (sin ella
/// el reproductor giraria en vacio).
const PATIENCE: Duration = Duration::from_millis(20);

/// Lo que da [`Remote::pull`] y cualquier decodificador de video.
pub enum Pulled<T> {
    Frame(T),
    /// Hace falta mas entrada.
    Input,
    /// El proceso de GPU aun no contesto (abrir o vaciar): no se espera aqui, que el sonido sigue.
    Waiting,
}

/// Fotograma decodificado en el proceso de GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFrame {
    pub generation: u32,
    pub frame: u32,
    pub time: i64,
    pub duration: i64,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct State {
    opened: Option<bool>,
    frames: VecDeque<GpuFrame>,
    drained: Option<u32>,
    lost: bool,
    /// Se cerro el reproductor ([`Shared::close`]): para siempre, aunque se vuelva a abrir.
    closed: bool,
    /// El navegador avisa de que ya se puede usar el proceso de GPU.
    ready: bool,
}

/// Lo que comparte el hilo del canal (que recibe las respuestas) con el del reproductor.
#[derive(Default)]
pub struct Shared {
    st: Mutex<State>,
    cv: Condvar,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    pub fn opened(&self, ok: bool) {
        lock(&self.st).opened = Some(ok);
        self.cv.notify_all();
    }
    pub fn frame(&self, f: GpuFrame) {
        let mut g = lock(&self.st);
        // Lo que se acumula sin que el reproductor lo recoja lo limita el proceso de GPU, que
        // no guarda mas de una docena; aqui se acota igual.
        if g.frames.len() < 64 {
            g.frames.push_back(f);
        }
        drop(g);
        self.cv.notify_all();
    }
    pub fn drained(&self, generation: u32) {
        lock(&self.st).drained = Some(generation);
        self.cv.notify_all();
    }
    pub fn ready(&self) {
        lock(&self.st).ready = true;
        self.cv.notify_all();
    }

    /// Espera el aviso de [`Self::ready`] como mucho `timeout` (y lo consume). Cerrar el
    /// reproductor acaba la espera sin el.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut g = lock(&self.st);
        while !g.ready {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || g.closed {
                return false;
            }
            g = self.cv.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        g.ready = false;
        true
    }

    /// Si llego el aviso de [`Self::ready`] (y lo consume).
    pub fn take_ready(&self) -> bool {
        std::mem::take(&mut lock(&self.st).ready)
    }

    /// Se cerro el reproductor: las esperas en curso y las siguientes acaban.
    pub fn close(&self) {
        lock(&self.st).closed = true;
        self.cv.notify_all();
    }

    /// El navegador retira la GPU (o la perdio). Un aviso de [`Self::ready`] anterior queda sin
    /// efecto: lo que vale es el ultimo que dio el navegador (si no, uno repetido que llego con el
    /// video ya en la GPU lo devolveria alli en cuanto pasara a software).
    pub fn lost(&self) {
        let mut g = lock(&self.st);
        g.lost = true;
        g.ready = false;
        drop(g);
        self.cv.notify_all();
    }
}

/// Si se deja de esperar al proceso de GPU tras `idle` sin fotogramas.
fn gives_up(fallback: bool, idle: Duration) -> bool {
    fallback && idle > STALL_TIMEOUT
}

/// Si hay decodificador en el proceso de medios al que pasar: no para HEVC ni para VP9 de mas de
/// lo que se decodifica por software.
fn has_software(codec: u8, width: u32, height: u32) -> bool {
    match codec {
        rsm_protocol::gpu::VIDEO_CODEC_HEVC => false,
        rsm_protocol::gpu::VIDEO_CODEC_VP9 => rsm_media::vp9::software_ok(width, height),
        _ => true,
    }
}

/// Los codecs cuyo decodificador entrega en orden de decodificacion: hoy solo VP9 (H.264 y HEVC
/// reordenan).
fn in_order(codec: u8) -> bool {
    codec == rsm_protocol::gpu::VIDEO_CODEC_VP9
}

/// Si hay que esperar a que vuelvan fotogramas antes de mandar otra muestra. `in_flight`: muestras
/// cuyo fotograma no ha vuelto; `queued`: fotogramas que ya tiene el reproductor sin mostrar.
fn full(in_order: bool, in_flight: usize, queued: usize) -> bool {
    if in_order {
        // Sin nada en camino no hay que esperar a nada (y esperar seria no volver a decodificar).
        in_flight > 0 && in_flight + queued >= IN_ORDER_HELD
    } else {
        in_flight >= MAX_IN_FLIGHT
    }
}

fn lost_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "proceso de GPU perdido")
}

pub struct Remote {
    player: u32,
    chan: Arc<Channel>,
    shared: Arc<Shared>,
    generation: u32,
    in_flight: usize,
    /// VP9: no reordena, y no todos los paquetes devuelven fotograma.
    vp9: bool,
    /// VP9: el decodificador aun espera un fotograma clave (al abrir y tras un salto).
    need_key: bool,
    /// VP9: paquetes seguidos que se decodifican sin mostrar nada.
    hidden: usize,
    draining: bool,
    /// Ultima vez que volvio un fotograma, o que se mando una muestra sin ninguno pendiente.
    progress: Instant,
    /// Como `progress`, de una espera que un descarte ([`Self::skip`]) dejo a medias: sigue
    /// contando desde entonces.
    stalled_since: Option<Instant>,
    /// Aun sin respuesta a la apertura ([`Self::begin`]).
    opening: bool,
    /// Se puede esperar un momento ([`PATIENCE`]) a que conteste: el reproductor no tiene otra
    /// cosa que hacer.
    pub patient: bool,
    /// Ya se aviso del cierre ([`Self::close`]).
    closed: bool,
    /// Hay decodificador por software al que pasar si este se atasca ([`STALL_TIMEOUT`]).
    fallback: bool,
    pub width: u32,
    pub height: u32,
}

impl Remote {
    /// Abre el decodificador en el proceso de GPU y espera su respuesta.
    pub fn open(player: u32, chan: Arc<Channel>, shared: Arc<Shared>, codec: u8, width: u32, height: u32, config: Vec<u8>) -> io::Result<Remote> {
        let mut r = Remote::begin(player, chan, shared, codec, width, height, config)?;
        let shared = r.shared.clone();
        let mut g = lock(&shared.st);
        while g.opened.is_none() && !g.lost && !g.closed {
            g = shared.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        drop(g);
        r.poll_open()?;
        Ok(r)
    }

    /// Pide el decodificador sin esperar la respuesta, que se mira con [`Self::poll_open`].
    pub fn begin(player: u32, chan: Arc<Channel>, shared: Arc<Shared>, codec: u8, width: u32, height: u32, config: Vec<u8>) -> io::Result<Remote> {
        {
            // Lo de una apertura anterior no cuenta; el cierre del reproductor, si: si llego antes
            // de empezar, no se espera a nada.
            let mut g = lock(&shared.st);
            let closed = g.closed;
            *g = State { closed, ..State::default() };
            if closed {
                return Err(lost_error());
            }
        }
        chan.send(&FromMedia::GpuOpen { player, codec, width, height, config: Bytes(config) }.encode()).map_err(|_| lost_error())?;
        let fallback = has_software(codec, width, height);
        Ok(Remote {
            player,
            chan,
            shared,
            generation: 0,
            in_flight: 0,
            vp9: in_order(codec),
            need_key: true,
            hidden: 0,
            draining: false,
            progress: Instant::now(),
            stalled_since: None,
            opening: true,
            patient: true,
            closed: false,
            fallback,
            width,
            height,
        })
    }

    /// Si el proceso de GPU ya lo abrio. Error: no lo abre o se perdio.
    pub fn poll_open(&mut self) -> io::Result<bool> {
        if !self.opening {
            return Ok(true);
        }
        let g = lock(&self.shared.st);
        if g.lost || g.closed {
            return Err(lost_error());
        }
        match g.opened {
            Some(true) => self.opening = false,
            Some(false) => return Err(io::Error::new(io::ErrorKind::Unsupported, "el proceso de GPU no abre este video")),
            None => return Ok(false),
        }
        Ok(true)
    }

    /// Como [`Self::poll_open`], dandole antes un momento si no hay otra cosa que hacer.
    fn wait_open(&mut self) -> io::Result<bool> {
        if self.poll_open()? {
            return Ok(true);
        }
        if self.patient {
            let g = lock(&self.shared.st);
            if g.opened.is_none() {
                drop(self.shared.cv.wait_timeout(g, PATIENCE).unwrap_or_else(|e| e.into_inner()));
            }
        }
        self.poll_open()
    }

    /// El navegador retiro el proceso de GPU o lo perdio: el error que darian `push` y `pull`.
    pub fn lost(&self) -> Option<io::Error> {
        lock(&self.shared.st).lost.then(lost_error)
    }

    /// Sin fotogramas de vuelta desde hace [`STALL_TIMEOUT`], y con otro decodificador al que pasar.
    fn stalled(&self) -> bool {
        gives_up(self.fallback, self.progress.elapsed())
    }

    fn send(&self, m: FromMedia) -> io::Result<()> {
        self.chan.send(&m.encode()).map_err(|_| lost_error())
    }

    /// Entrega una muestra. `false`: hay que recoger fotogramas antes de repetirla. `queued`:
    /// fotogramas de este decodificador que el reproductor tiene sin mostrar.
    pub fn push(&mut self, p: &Packet, queued: usize) -> io::Result<bool> {
        if !self.wait_open()? {
            return Ok(false);
        }
        {
            let mut g = lock(&self.shared.st);
            if g.lost || g.closed {
                return Err(lost_error());
            }
            let full = full(self.vp9, self.in_flight, queued);
            if full && g.frames.is_empty() {
                // Espera breve a que vuelva algo, si no hay otra cosa que hacer.
                if self.patient {
                    g = self.shared.cv.wait_timeout(g, PATIENCE).unwrap_or_else(|e| e.into_inner()).0;
                }
                if g.frames.is_empty() {
                    if self.stalled() {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "el proceso de GPU no entrega fotogramas"));
                    }
                    return Ok(false);
                }
            }
            if full {
                if g.frames.is_empty() && self.stalled() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "el proceso de GPU no entrega fotogramas"));
                }
                return Ok(false);
            }
        }
        let data = p.to_vec()?;
        if data.is_empty() {
            return Ok(true);
        }
        if data.len() > rsm_protocol::gpu::MAX_GPU_PACKET {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "muestra de video demasiado grande"));
        }
        // Un fotograma oculto suelto, o lo anterior al primer fotograma clave, no devuelve nada:
        // contarlo llenaria el cupo para siempre.
        let returns_frame = !self.vp9 || rsm_media::vp9::header::returns_picture(&data, &mut self.need_key);
        if returns_frame {
            self.hidden = 0;
        } else if !self.need_key {
            self.hidden += 1;
            if self.hidden > MAX_HIDDEN_RUN {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "demasiados fotogramas ocultos seguidos"));
            }
        }
        self.send(FromMedia::GpuPacket {
            player: self.player,
            generation: self.generation,
            time: p.time.max(0),
            duration: p.duration(),
            key: p.keyframe,
            data: Bytes(data),
        })?;
        if returns_frame {
            if self.in_flight == 0 {
                // El atasco se cuenta desde que se espera algo: tras una pausa o sin datos, lo
                // anterior es viejo y se daria por atascado al llenar el cupo. Salvo que la espera
                // venga de antes de un descarte.
                self.progress = self.stalled_since.take().unwrap_or_else(Instant::now);
            }
            self.in_flight += 1;
        }
        Ok(true)
    }

    /// Siguiente fotograma ya decodificado, si lo hay.
    pub fn pull(&mut self) -> io::Result<Pulled<GpuFrame>> {
        if !self.wait_open()? {
            return Ok(Pulled::Waiting);
        }
        let mut g = lock(&self.shared.st);
        let mut patient = self.patient;
        loop {
            if g.lost || g.closed {
                return Err(lost_error());
            }
            while let Some(f) = g.frames.pop_front() {
                // Tambien uno de antes de un descarte dice que el proceso de GPU sigue.
                (self.progress, self.stalled_since) = (Instant::now(), None);
                if f.generation == self.generation {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    return Ok(Pulled::Frame(f));
                }
            }
            // Vaciando: lo retenido sale antes del aviso de fin.
            if !self.draining || g.drained == Some(self.generation) {
                return Ok(Pulled::Input);
            }
            if !std::mem::take(&mut patient) {
                return Ok(Pulled::Waiting);
            }
            g = self.shared.cv.wait_timeout(g, PATIENCE).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    pub fn drain(&mut self) {
        self.draining = true;
        let _ = self.send(FromMedia::GpuDrain { player: self.player, generation: self.generation });
    }

    /// Como [`Self::flush`], pero por ir por detras del reloj y no por un salto: lo que se estaba
    /// esperando sigue contando para darlo por atascado, o un proceso de GPU parado pareceria
    /// avanzar con cada descarte.
    pub fn skip(&mut self) {
        let since = (self.in_flight > 0).then_some(self.progress).or(self.stalled_since);
        self.flush();
        self.stalled_since = since;
    }

    /// Descarta lo pendiente (tras un salto).
    pub fn flush(&mut self) {
        // Aun abriendose no se le ha mandado nada que descartar.
        if self.opening {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        (self.in_flight, self.draining, self.progress, self.stalled_since) = (0, false, Instant::now(), None);
        (self.need_key, self.hidden) = (true, 0);
        lock(&self.shared.st).frames.clear();
        let _ = self.send(FromMedia::GpuFlush { player: self.player, generation: self.generation });
    }

    pub fn show(&self, frame: u32) {
        let _ = self.send(FromMedia::GpuShow { player: self.player, frame });
    }

    pub fn release(&self, frame: u32) {
        let _ = self.send(FromMedia::GpuRelease { player: self.player, frame });
    }
}

impl Remote {
    /// Deja de usarlo sin avisar: el proceso de GPU ya se perdio y el aviso de cierre podria
    /// cerrar el decodificador que se pide despues.
    pub fn abandon(&mut self) {
        self.closed = true;
    }

    /// Cierra el flujo del proceso de GPU ya, antes de abrir otro para el mismo reproductor (el
    /// cierre al soltarlo llegaria despues y cerraria el nuevo).
    pub fn close(&mut self) {
        if !std::mem::replace(&mut self.closed, true) {
            let _ = self.send(FromMedia::GpuClose { player: self.player });
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VP9 no reordena: la GPU retiene como mucho lo que el reproductor tiene por delante y dos
    /// mas (cada uno, 12 MB a 2160p), no un bufer de imagenes de H.264 entero. Sin nada en camino
    /// nunca se espera, que no volveria nada.
    #[test]
    fn videos_in_order_hold_only_what_the_player_uses() {
        use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
        assert!(in_order(VIDEO_CODEC_VP9) && !in_order(VIDEO_CODEC_H264) && !in_order(VIDEO_CODEC_HEVC));
        let ahead = super::super::player::VIDEO_AHEAD;
        assert_eq!(IN_ORDER_HELD, ahead + 2);
        assert!(!full(true, 2, 0));
        assert!(!full(true, 2, ahead - 1 - 1));
        assert!(full(true, 3, ahead - 1));
        assert!(!full(true, 2, ahead - 1));
        assert!(full(true, ahead + 2, 0));
        assert!(!full(true, 0, ahead + 5));
        assert!(full(true, 1, ahead + 1));
        assert!(!full(true, 1, ahead));
        // Los que reordenan siguen con margen para un bufer entero, tenga lo que tenga el reproductor.
        assert!(!full(false, MAX_IN_FLIGHT - 1, ahead));
        assert!(full(false, MAX_IN_FLIGHT, 0));
    }

    /// Un reproductor de VP9 sin proceso de GPU: lo que manda se queda en el canal.
    fn vp9_remote() -> (Remote, Channel) {
        let (chan, peer) = Channel::pair().unwrap();
        let r = Remote {
            player: 1,
            chan: Arc::new(chan),
            shared: Arc::new(Shared::default()),
            generation: 0,
            in_flight: 0,
            vp9: true,
            need_key: true,
            hidden: 0,
            draining: false,
            progress: Instant::now(),
            stalled_since: None,
            opening: false,
            patient: true,
            closed: true,
            fallback: false,
            width: 64,
            height: 64,
        };
        (r, peer)
    }

    /// Marca de fotograma y perfil 0: 0x82 clave, 0x84 inter oculto, 0x86 inter visible.
    fn packet(b: u8) -> Packet {
        Packet::new(0, &[b, 0, 0, 0], 0, 1, false).unwrap()
    }

    /// Los paquetes de VP9 que no devuelven imagen (lo anterior al primer fotograma clave, un
    /// oculto suelto) no cuentan en el cupo, que si no se llenaria y el video se pararia. Los
    /// demas si, junto con lo que tiene el reproductor.
    #[test]
    fn vp9_packets_without_a_picture_do_not_fill_the_quota() {
        let (mut r, _peer) = vp9_remote();
        for _ in 0..MAX_HIDDEN_RUN + 1 {
            assert!(r.push(&packet(0x86), 0).unwrap(), "antes del fotograma clave");
        }
        assert_eq!(r.in_flight, 0);
        let queued = 2;
        assert!(r.push(&packet(0x82), queued).unwrap());
        for _ in 0..IN_ORDER_HELD * 2 {
            assert!(r.push(&packet(0x84), queued).unwrap());
        }
        assert_eq!(r.in_flight, 1);
        for _ in 1..IN_ORDER_HELD - queued {
            assert!(r.push(&packet(0x86), queued).unwrap());
        }
        assert!(!r.push(&packet(0x86), queued).unwrap());
        assert_eq!(r.in_flight, IN_ORDER_HELD - queued);
    }

    /// Un flujo de solo fotogramas ocultos no se manda sin fin a la GPU; uno que se muestra
    /// entre medias, o un salto, empiezan otra cuenta.
    #[test]
    fn endless_hidden_vp9_frames_are_refused() {
        let (mut r, _peer) = vp9_remote();
        assert!(r.push(&packet(0x82), 0).unwrap());
        for shown in [true, false] {
            for _ in 0..MAX_HIDDEN_RUN {
                assert!(r.push(&packet(0x84), 0).unwrap());
            }
            if shown {
                assert!(r.push(&packet(0x86), 0).unwrap());
            }
        }
        assert_eq!(r.push(&packet(0x84), 0).unwrap_err().kind(), io::ErrorKind::InvalidData);
        r.flush();
        assert!(r.push(&packet(0x82), 0).unwrap() && r.push(&packet(0x84), 0).unwrap());
    }

    /// El plazo de atasco empieza al esperar algo, no en el ultimo fotograma de antes de una
    /// pausa o de quedarse sin datos.
    #[test]
    fn the_stall_clock_starts_with_the_first_pending_frame() {
        let (mut r, _peer) = vp9_remote();
        let old = Instant::now().checked_sub(STALL_TIMEOUT * 2).expect("equipo recien arrancado");
        r.progress = old;
        assert!(r.push(&packet(0x82), 0).unwrap());
        let started = r.progress;
        assert!(started > old);
        // Con algo ya pendiente no se reinicia: asi se ve el atasco.
        r.progress = old;
        assert!(r.push(&packet(0x86), 0).unwrap());
        assert_eq!(r.progress, old);
    }

    /// Descartar lo atrasado no es avanzar: la espera sigue contando (un salto si la reinicia), y
    /// cualquier fotograma, tambien de antes del descarte, la acaba.
    #[test]
    fn skipping_late_video_keeps_the_stall_clock() {
        let (mut r, _peer) = vp9_remote();
        let old = Instant::now().checked_sub(STALL_TIMEOUT * 2).expect("equipo recien arrancado");
        assert!(r.push(&packet(0x82), 0).unwrap());
        r.progress = old;
        r.skip();
        r.skip();
        assert!(r.push(&packet(0x82), 0).unwrap());
        assert_eq!(r.progress, old, "la misma espera");
        r.shared.frame(GpuFrame { generation: 0, frame: 1, time: 0, duration: 1, width: 64, height: 64 });
        assert!(matches!(r.pull(), Ok(Pulled::Input)), "el de antes del descarte no se usa");
        assert!(r.progress > old, "pero el proceso de GPU sigue");
        r.progress = old;
        r.flush();
        assert!(r.push(&packet(0x82), 0).unwrap());
        assert!(r.progress > old, "tras un salto empieza de nuevo");
    }

    /// Un proceso de GPU que tarda (equipo cargado) solo hace pasar a software lo que tiene
    /// software: HEVC sigue esperando, que rendirse era romper el video.
    #[test]
    fn only_videos_with_software_give_up_on_a_slow_gpu_process() {
        assert!(!gives_up(true, Duration::from_secs(1)));
        assert!(gives_up(true, STALL_TIMEOUT + Duration::from_millis(1)));
        assert!(!gives_up(false, Duration::from_secs(600)));
        use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
        assert!(has_software(VIDEO_CODEC_H264, 3840, 2160));
        assert!(!has_software(VIDEO_CODEC_HEVC, 640, 360));
        assert!(has_software(VIDEO_CODEC_VP9, 1920, 1080));
        assert!(has_software(VIDEO_CODEC_VP9, 1080, 1920));
        assert!(!has_software(VIDEO_CODEC_VP9, 2560, 1440));
    }

    /// `GpuReady` repetido no cuenta dos veces, y uno anterior a `GpuLost` ya no vale.
    #[test]
    fn repeated_gpu_ready_is_idempotent_and_lost_revokes_it() {
        let s = Shared::default();
        s.ready();
        s.ready();
        assert!(s.take_ready());
        assert!(!s.take_ready(), "dos avisos seguidos son uno");
        s.ready();
        s.lost();
        assert!(!s.take_ready(), "retirado despues");
        s.lost();
        s.ready();
        assert!(s.take_ready(), "permitido otra vez despues");
    }
}
