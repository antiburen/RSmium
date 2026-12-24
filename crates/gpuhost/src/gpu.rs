//! El proceso de GPU visto desde el navegador: lanzarlo, vigilarlo y caer a software.
//!
//! - Se lanza en segundo plano al arrancar si el ajuste «Usar aceleracion por hardware cuando
//!   este disponible» esta activado. Mientras no esta listo, las ventanas se pintan por GDI.
//! - Latido: un `Ping` por segundo; sin `Pong` en [`HANG_TIMEOUT`] se mata.
//! - Cada caida (muerte, cuelgue, mensaje invalido, dispositivo perdido) se cuenta: con
//!   [`MAX_CRASHES`] en [`CRASH_WINDOW`] la GPU queda desactivada hasta reiniciar el navegador.
//!   Nunca se relaja el aislamiento: sin GPU, todo sigue por software como antes.
//! - Sin dispositivo de hardware (escritorio remoto sin GPU, solo WARP) o con el controlador en la
//!   [`BLOCKLIST`], no se usa y no cuenta como caida.
//!
//! Todo lo que dice el proceso de GPU se valida como hostil: mensajes que no se decodifican, o
//! respuestas a algo que no se pidio, lo expulsan. Los handles que nombra se duplican desde el
//! y solo se usan si el sistema los acepta como superficie de composicion.

use rsm_gpuproc::gpu as child;
use rsm_host_base::hang::{self, Silence};
use rsm_host_base::inbox::Waker;
use rsm_protocol::gpu::{FromGpu, GPU_PROTOCOL_VERSION, GlLayer, MAX_SURFACE_SIDE, ToGpu, VideoLayer};
use rsm_protocol::{Bytes, Rect};
use rsm_sys::gpu::SurfaceView;
use rsm_sys::ipc::{AsyncChannel, IpcError, SharedAccess, SharedMemory};
use rsm_sys::sandbox::{self, SandboxedProcess};
use rsm_sys::window::{Rect as SRect, Window};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::os::windows::io::AsHandle;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// Sin respuesta al latido durante este tiempo: colgado. Como el vigilante de Chrome, 10 s: con
/// el equipo saturado un proceso sano puede tardar segundos en tener turno, y cada falsa caida
/// acerca la GPU a quedar desactivada. La interfaz no lo nota: nunca espera mas que
/// [`PRESENT_TIMEOUT`] por fotograma. Es el plazo de [`Silence`]: no cuenta el tiempo dormido, y
/// uno que gasta poca CPU sin estar parado tiene varios.
pub const HANG_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// Arranque (ver [`rsm_host_base::startup`]): sin avanzar en [`START_STALL`], o gastados
/// [`START_CPU_LIMIT`] de CPU propia sin terminar, es una caida. Normalmente el arranque gasta
/// menos de 1 s.
const START_STALL: Duration = Duration::from_secs(15);
const START_CPU_LIMIT: Duration = Duration::from_secs(60);
/// Intentos de lanzar un proceso que muere al nacer (sin saludar) antes de contarlo como caida:
/// con el equipo saturado el sistema a veces no puede cargarlo (0xC0000142). El proceso no llego
/// a hacer nada: no dice nada de la GPU.
const BIRTH_ATTEMPTS: u32 = 3;
/// Espera antes de cada reintento, por intento.
const BIRTH_RETRY: Duration = Duration::from_millis(500);
/// Lo que se espera a una superficie antes de dejar de esperarla (sin bloquear la interfaz).
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Superficies pedidas que se dejaron de esperar y cuya respuesta aun no llego.
const MAX_ABANDONED: usize = 64;
/// Latidos sin contestar que se recuerdan (pasado el plazo de [`HANG_TIMEOUT`] el proceso muere).
const MAX_PINGS: usize = 64;
/// Lo que la interfaz espera a que se suba un fotograma. Pasado este tiempo la ventana vuelve a
/// GDI en el acto (el latido decide aparte si el proceso esta colgado): como mucho un instante
/// sin pintar.
pub const PRESENT_TIMEOUT: Duration = Duration::from_millis(300);
/// Sin confirmar una presentacion en este tiempo, la ventana vuelve a GDI.
const STALL_LIMIT: Duration = Duration::from_secs(2);
/// Cuanto se espera una lectura de lo presentado antes de darla por fallida.
#[cfg(feature = "pruebas")]
const READBACK_TIMEOUT: Duration = Duration::from_secs(60);
/// Caidas que desactivan la GPU hasta reiniciar, y en cuanto tiempo.
pub const MAX_CRASHES: usize = 3;
pub const CRASH_WINDOW: Duration = Duration::from_secs(300);
/// Memoria comprometida maxima del proceso de GPU.
const MEMORY_LIMIT: usize = 3 << 30;

/// Controladores que no se usan: (fabricante, dispositivo o `None` para todos, version maxima
/// del controlador afectada o `None` para todas). Empieza vacia: se llena con lo que fallen las
/// pruebas y los usuarios.
pub const BLOCKLIST: &[(u32, Option<u32>, Option<u64>)] = &[];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Como se lanza el proceso de GPU.
#[derive(Clone, Debug, Default)]
pub struct GpuConfig {
    /// El ajuste del usuario.
    pub enabled: bool,
    /// Argumentos y entorno que sustituyen a los normales (pruebas con su propio binario).
    pub launch_args: Option<Vec<OsString>>,
    pub launch_env: Vec<(OsString, OsString)>,
    /// Pruebas: cuanto puede pasar el arranque sin avanzar (por omision [`START_STALL`]).
    pub start_stall: Option<Duration>,
    /// Pruebas: CPU que puede gastar el arranque (por omision [`START_CPU_LIMIT`]).
    pub start_cpu_limit: Option<Duration>,
    /// Pruebas: cuanto cuentan las caidas para desactivar la GPU (por omision [`CRASH_WINDOW`]).
    pub crash_window: Option<Duration>,
    /// Entradas de lista de bloqueo anadidas (pruebas).
    pub extra_blocklist: Vec<(u32, Option<u32>, Option<u64>)>,
    /// El proceso de las ventanas de incognito (su propio AppContainer).
    pub incognito: bool,
}

/// Adaptador que usa el proceso de GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub description: String,
    pub vendor: u32,
    pub device: u32,
    pub driver: u64,
    pub dxva_h264: bool,
    /// HEVC Main por hardware (la unica forma en que se reproduce HEVC).
    pub dxva_hevc: bool,
    /// Mayor tamano de VP9 perfil 0 y perfil 2 por hardware, `(0, 0)` si no hay.
    pub dxva_vp9: (u32, u32),
    pub dxva_vp9_10: (u32, u32),
}

/// Estado visible (pagina de estado y pruebas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuStatus {
    /// Apagada en la configuracion.
    Off,
    /// Activada pero sin lanzar: se lanza cuando la primera ventana la necesita (incognito).
    Idle,
    Starting,
    Running(AdapterInfo),
    /// No disponible en esta sesion, y por que.
    Unavailable(String),
}

pub(crate) fn blocked(list: &[(u32, Option<u32>, Option<u64>)], vendor: u32, device: u32, driver: u64) -> bool {
    list.iter().any(|(v, d, max)| *v == vendor && d.is_none_or(|d| d == device) && max.is_none_or(|m| driver <= m))
}

/// Version del controlador como la escribe Windows: 32.0.16.2147.
pub fn driver_text(v: u64) -> String {
    format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xFFFF, (v >> 16) & 0xFFFF, v & 0xFFFF)
}

/// A quien van las respuestas de los contextos WebGL: (contexto, respuesta). Si el proceso de
/// GPU muere, cada contexto abierto recibe una respuesta de contexto perdido.
pub type GlSink = Arc<dyn Fn(u32, Vec<u8>) + Send + Sync>;

/// Un contexto WebGL en el proceso de GPU: a quien van sus respuestas (`None` si ya se cerro) y
/// cuantas faltan.
struct GlCtx {
    sink: Option<GlSink>,
    pending: u32,
}

/// Respuestas que debe el proceso de GPU: las de WebGL y las de video que alguien espera (abrir un
/// decodificador, vaciarlo). El proceso atiende sus mensajes uno tras otro en un solo hilo y
/// contesta cada una en el acto: las de WebGL llegan en el orden de las peticiones, y un latido
/// contestado despues de una peticion la tiene ya contestada. Asi, sin plazos de reloj, se ve el
/// proceso que deja a alguien esperando para siempre (un renderer, un reproductor) mientras
/// contesta a los demas o al latido.
#[derive(Default)]
struct GlTable {
    ctxs: HashMap<u32, GlCtx>,
    /// Contexto de cada peticion en camino, en el orden en que se enviaron.
    order: VecDeque<u32>,
    /// Peticiones enviadas y respuestas recibidas desde que arranco el proceso.
    sent: u64,
    answered: u64,
    /// Latidos en camino: su numero y las peticiones (de WebGL y de video) enviadas antes que el.
    pings: VecDeque<(u32, u64, u64)>,
    /// Flujos de video: si estan abiertos en el proceso y su generacion, aperturas y vaciados con
    /// respuesta pendiente, y cuantas respuestas de video se pidieron y llegaron.
    streams: HashMap<u32, VideoState>,
    video_sent: u64,
    video_answered: u64,
}

#[derive(Default)]
struct VideoState {
    open: bool,
    generation: u32,
    opening: u32,
    draining: u32,
}

impl GlTable {
    /// Anota una peticion para `context` (con `sink` como destino de su respuesta).
    fn ask(&mut self, context: u32, sink: GlSink) {
        let c = self.ctxs.entry(context).or_insert(GlCtx { sink: None, pending: 0 });
        c.sink = Some(sink);
        c.pending += 1;
        self.order.push_back(context);
        self.sent += 1;
    }

    /// Cierra `context`: sus respuestas en camino se descartaran. Falso si no estaba abierto.
    fn close(&mut self, context: u32) -> bool {
        match self.ctxs.get_mut(&context) {
            Some(c) if c.sink.is_some() => {
                c.sink = None;
                if c.pending == 0 {
                    self.ctxs.remove(&context);
                }
                true
            }
            _ => false,
        }
    }

    /// Respuesta para `context`: `Ok(Some(destino))`, `Ok(None)` si el contexto ya se cerro (se
    /// descarta) o `Err` si no es la respuesta que tocaba (nadie la pidio, o se salto otra).
    fn reply(&mut self, context: u32) -> Result<Option<GlSink>, &'static str> {
        match self.order.front() {
            Some(&c) if c == context => {}
            Some(_) => return Err("respuesta de WebGL fuera de orden"),
            None => return Err("respuesta de WebGL que nadie pidio"),
        }
        self.order.pop_front();
        self.answered += 1;
        let Some(c) = self.ctxs.get_mut(&context) else { return Ok(None) };
        c.pending = c.pending.saturating_sub(1);
        let sink = c.sink.clone();
        if sink.is_none() && c.pending == 0 {
            self.ctxs.remove(&context);
        }
        Ok(sink)
    }

    /// Anota un latido enviado ahora.
    fn ping(&mut self, seq: u32) {
        if self.pings.len() >= MAX_PINGS {
            self.pings.pop_front();
        }
        self.pings.push_back((seq, self.sent, self.video_sent));
    }

    /// Llego la respuesta al latido `seq`: falso si deja atras una peticion sin contestar.
    fn pong(&mut self, seq: u32) -> bool {
        while let Some((s, sent, video)) = self.pings.pop_front() {
            if s == seq {
                return self.answered >= sent && self.video_answered >= video;
            }
        }
        true
    }

    /// Orden de video que se va a enviar: anota la respuesta que se le debe, si se le debe una.
    fn video_order(&mut self, m: &ToGpu) {
        match m {
            ToGpu::VideoOpen { stream, .. } => {
                let s = self.streams.entry(*stream).or_default();
                (s.open, s.generation) = (false, 0);
                s.opening += 1;
                self.video_sent += 1;
            }
            ToGpu::VideoFlush { stream, generation } => {
                if let Some(s) = self.streams.get_mut(stream) {
                    s.generation = *generation;
                }
            }
            // Solo contesta si el flujo esta abierto alli y es su generacion.
            ToGpu::VideoDrain { stream, generation } => {
                if let Some(s) = self.streams.get_mut(stream)
                    && s.open
                    && s.generation == *generation
                {
                    s.draining += 1;
                    self.video_sent += 1;
                }
            }
            ToGpu::VideoClose { stream } => {
                if let Some(s) = self.streams.get_mut(stream) {
                    s.open = false;
                }
            }
            _ => {}
        }
        self.streams.retain(|_, s| s.open || s.opening > 0 || s.draining > 0);
    }

    /// Respuesta de video recibida: se descuenta si se debia.
    fn video_reply(&mut self, m: &FromGpu) {
        match m {
            FromGpu::VideoOpened { stream, ok, .. } => {
                if let Some(s) = self.streams.get_mut(stream)
                    && s.opening > 0
                {
                    s.opening -= 1;
                    s.open = *ok && s.opening == 0;
                    self.video_answered += 1;
                }
            }
            FromGpu::VideoDrained { stream, .. } => {
                if let Some(s) = self.streams.get_mut(stream)
                    && s.draining > 0
                {
                    s.draining -= 1;
                    self.video_answered += 1;
                }
            }
            _ => {}
        }
    }
}

/// Video de un reproductor que el proceso de GPU decodifica (ver [`GpuHost::set_video_sink`]).
pub type VideoSink = Arc<dyn Fn(FromGpu) + Send + Sync>;

/// Superficies de ventana en camino. Todo bajo un mismo cerrojo: el hilo lector nunca ve una
/// superficie a medio pasar de pedida a abandonada.
#[derive(Default)]
struct Surfaces {
    /// Pedidas y aun sin respuesta.
    asked: HashSet<u32>,
    /// Pedidas que la ventana dejo de esperar: su respuesta aun llegara (el proceso contesta
    /// siempre, `SurfaceReady` o `SurfaceFailed`, y en orden) y se descarta. Acotado por
    /// [`MAX_ABANDONED`]: solo se acumulan si el proceso deja de contestar.
    abandoned: HashSet<u32>,
    /// Con respuesta y aun sin recoger: el handle, o `None` si el proceso no pudo crearla.
    answered: HashMap<u32, Option<u64>>,
}

pub(crate) struct Proc {
    process: SandboxedProcess,
    chan: AsyncChannel,
    dead: AtomicBool,
    /// No cupo una orden ni en la reserva de control: no lee.
    stuck: AtomicBool,
    /// Respuestas recibidas (`Pong` y `Presented`): el latido mira si avanzan.
    replies: AtomicU64,
    surfaces: Mutex<Surfaces>,
    presented: Mutex<HashMap<u32, u32>>,
    cv: Condvar,
    /// La lectura pedida de una superficie.
    #[cfg(feature = "pruebas")]
    reading: Mutex<Option<Reading>>,
    #[cfg(feature = "pruebas")]
    read_cv: Condvar,
    /// Flujos de video abiertos y a quien van sus mensajes.
    videos: Mutex<HashMap<u32, VideoSink>>,
    /// Contextos WebGL abiertos, y los cerrados que aun esperan respuestas en camino.
    gl: Mutex<GlTable>,
}

/// Lo que va llegando de una `ReadSurface`.
#[cfg(feature = "pruebas")]
struct Reading {
    surface: u32,
    width: u32,
    height: u32,
    /// BGRA, filas seguidas.
    pixels: Vec<u8>,
    failed: bool,
}

#[cfg(feature = "pruebas")]
impl Reading {
    fn complete(&self) -> bool {
        self.pixels.len() == self.width as usize * self.height as usize * 4
    }

    /// Anota un trozo. Falso si no es lo que se pidio.
    fn add(&mut self, surface: u32, y: u32, width: u32, height: u32, data: &[u8]) -> bool {
        if surface != self.surface || self.complete() {
            return false;
        }
        if self.failed {
            return true;
        }
        if data.is_empty() {
            self.failed = true;
            return true;
        }
        let next = self.pixels.len() / (self.width as usize * 4);
        // La superficie no llego al tamano pedido (no se pudo cambiar): no hay que leer.
        if (width, height) != (self.width, self.height) {
            self.failed = true;
            return true;
        }
        if y as usize != next {
            return false;
        }
        self.pixels.extend_from_slice(data);
        true
    }
}

impl Proc {
    /// Encola `m` sin bloquear; lo que no se puede perder ([`must_arrive`]), con la reserva de
    /// control. Falso si no salio. Si ni la reserva tiene sitio, el proceso no lee: el latido lo
    /// retira (aqui puede haber cerrojos suyos tomados).
    fn send(&self, m: &ToGpu) -> bool {
        if self.dead.load(Ordering::Acquire) {
            return false;
        }
        let bytes = m.encode();
        let sent = if must_arrive(m) { self.chan.send_control(bytes) } else { self.chan.send(bytes) };
        if matches!(sent, Err(IpcError::Unresponsive)) {
            self.stuck.store(true, Ordering::Release);
        }
        sent.is_ok()
    }

    pub fn alive(&self) -> bool {
        !self.dead.load(Ordering::Acquire)
    }
}

/// Ordenes pequenas que el proceso de GPU no puede perder: perdida, se queda ocupado uno de sus
/// decodificadores (`VideoClose`), una imagen del decodificador (`VideoRelease`), una superficie
/// (`DestroySurface`) o un contexto WebGL (la orden vacia); se mezclan los fotogramas de antes y
/// de despues de un salto (`VideoFlush`); o el reproductor espera un final que no llega
/// (`VideoDrain`). Lo demas es grande (ordenes, muestras), tiene via de fallo (abrir, presentar,
/// pedir superficie) o es el latido, que esta para notar la cola parada.
fn must_arrive(m: &ToGpu) -> bool {
    match m {
        ToGpu::VideoClose { .. } | ToGpu::VideoRelease { .. } | ToGpu::VideoFlush { .. } | ToGpu::VideoDrain { .. } | ToGpu::DestroySurface { .. } => true,
        ToGpu::GlCommands { data, .. } => data.0.is_empty(),
        _ => false,
    }
}

/// Envia y, solo si salio, anota, con el cerrojo de la tabla: su orden es el del canal y el hilo
/// lector no ve la respuesta antes de que este anotada. Lo que no salio no se anota: nadie lo va a
/// contestar, y el siguiente latido daria por sordo a un proceso sano.
fn send_then_note(table: &Mutex<GlTable>, send: impl FnOnce() -> bool, note: impl FnOnce(&mut GlTable)) -> bool {
    let mut g = lock(table);
    let sent = send();
    if sent {
        note(&mut g);
    }
    sent
}

/// Que hacer con la GPU tras perder un proceso suyo.
#[derive(Debug, PartialEq, Eq)]
enum AfterLoss {
    /// No se lanza otro.
    Stay,
    /// Demasiadas caidas: desactivada hasta reiniciar.
    Disable,
    Relaunch,
}

/// Se decide con el estado en la mano. `crashes`: las caidas que cuentan.
fn after_loss(status: &GpuStatus, crashes: usize) -> AfterLoss {
    match status {
        GpuStatus::Off | GpuStatus::Unavailable(_) => AfterLoss::Stay,
        _ if crashes >= MAX_CRASHES => AfterLoss::Disable,
        // Se cerro (`shutdown`) entre que se noto la perdida y ahora.
        GpuStatus::Idle => AfterLoss::Stay,
        GpuStatus::Starting | GpuStatus::Running(_) => AfterLoss::Relaunch,
    }
}

/// Apunta el motivo de una perdida (se guardan las ultimas).
fn log_loss(g: &mut State, why: &str) {
    if g.crash_log.len() >= 16 {
        g.crash_log.remove(0);
    }
    g.crash_log.push(why.chars().take(200).collect());
}

/// Con el estado en la mano: toma el lanzamiento. Falso si no toca (hay proceso, esta
/// desactivada o ya hay uno en curso).
fn claim_launch(g: &mut State) -> bool {
    if g.proc.as_ref().is_some_and(|p| p.alive()) || matches!(g.status, GpuStatus::Unavailable(_)) {
        return false;
    }
    // Tambien con un lanzamiento ya en curso: si se pidio cerrar mientras arrancaba
    // ([`GpuHost::shutdown`]) y se vuelve a pedir, ya no esta en reposo.
    g.status = GpuStatus::Starting;
    !std::mem::replace(&mut g.launching, true)
}

/// Por que no arranco el proceso de GPU.
struct LaunchFailure {
    reason: String,
    /// Cuenta como caida (si no, no hay GPU que usar: sin dispositivo, bloqueada).
    crash: bool,
    /// Murio al nacer, sin saludar: se reintenta antes de contarlo.
    unborn: bool,
}

struct State {
    status: GpuStatus,
    proc: Option<Arc<Proc>>,
    crashes: Vec<Instant>,
    /// Motivo de cada caida (las ultimas), para diagnosticar.
    crash_log: Vec<String>,
    /// Hay un lanzamiento en curso.
    launching: bool,
    /// Se pidio cerrarlo mientras arrancaba: al terminar de arrancar se cierra.
    shut_pending: bool,
}

pub(crate) struct Inner {
    cfg: Mutex<GpuConfig>,
    state: Mutex<State>,
    waker: Waker,
    next_surface: AtomicU32,
    /// Cambia cada vez que muere un proceso: las ventanas vuelven a GDI.
    epoch: AtomicU32,
    /// La espera mas larga de la interfaz a este proceso (ms) desde que se leyo.
    max_wait: AtomicU64,
    /// Vaciados de video que algun proceso quedo debiendo contestar.
    drains: AtomicU32,
}

/// El proceso de GPU del navegador (se clona barato: todos los clones son el mismo).
#[derive(Clone)]
pub struct GpuHost {
    inner: Arc<Inner>,
}

impl GpuHost {
    /// `start`: lanzarlo ya (perfil normal) o solo cuando haga falta ([`Self::ensure_started`],
    /// incognito, que tiene su propio proceso).
    pub fn new(cfg: GpuConfig, waker: Waker, start: bool) -> GpuHost {
        let status = match (cfg.enabled, start) {
            (false, _) => GpuStatus::Off,
            (true, true) => GpuStatus::Starting,
            (true, false) => GpuStatus::Idle,
        };
        let inner = Arc::new(Inner {
            cfg: Mutex::new(cfg),
            state: Mutex::new(State { status, proc: None, crashes: Vec::new(), crash_log: Vec::new(), launching: false, shut_pending: false }),
            waker,
            next_surface: AtomicU32::new(1),
            epoch: AtomicU32::new(0),
            max_wait: AtomicU64::new(0),
            drains: AtomicU32::new(0),
        });
        if start {
            Inner::start(&inner);
        }
        GpuHost { inner }
    }

    /// Lo lanza si esta activado y aun no se ha intentado.
    pub fn ensure_started(&self) {
        let idle = {
            let mut g = lock(&self.inner.state);
            g.shut_pending = false;
            g.proc.is_none()
        };
        if idle {
            Inner::start(&self.inner);
        }
    }

    /// Lleva algun interruptor de pruebas en el arranque del proceso.
    #[doc(hidden)]
    pub fn test_switched(&self) -> bool {
        let c = lock(&self.inner.cfg);
        !c.launch_env.is_empty() || !c.extra_blocklist.is_empty() || c.start_cpu_limit.is_some()
    }

    pub fn status(&self) -> GpuStatus {
        lock(&self.inner.state).status.clone()
    }

    /// Ya se sabe si hay proceso de GPU y que decodifica: ni sin lanzar ni arrancando.
    pub fn decided(&self) -> bool {
        !matches!(lock(&self.inner.state).status, GpuStatus::Idle | GpuStatus::Starting)
    }

    /// La espera mas larga del hilo de la interfaz a este proceso desde la ultima llamada (la
    /// unica es la de cada fotograma, acotada por [`PRESENT_TIMEOUT`]).
    pub fn take_max_wait(&self) -> Duration {
        Duration::from_millis(self.inner.max_wait.swap(0, Ordering::AcqRel))
    }

    /// Motivos de las ultimas caidas.
    pub fn crash_log(&self) -> Vec<String> {
        lock(&self.inner.state).crash_log.clone()
    }

    /// El ajuste del usuario.
    pub fn enabled(&self) -> bool {
        lock(&self.inner.cfg).enabled
    }

    /// Cambia el ajuste. Se aplica al reiniciar, como en Chrome: aqui solo se recuerda (salvo
    /// que al apagarlo no se vuelve a lanzar si muere).
    pub fn set_enabled(&self, on: bool) {
        lock(&self.inner.cfg).enabled = on;
    }

    /// Numero que cambia cada vez que el proceso muere o se relanza.
    pub fn epoch(&self) -> u32 {
        self.inner.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn process(&self) -> Option<Arc<Proc>> {
        let g = lock(&self.inner.state);
        g.proc.clone().filter(|p| p.alive() && matches!(g.status, GpuStatus::Running(_)))
    }

    /// Si hay decodificacion H.264 por hardware ahora mismo.
    pub fn dxva_h264(&self) -> bool {
        matches!(self.status(), GpuStatus::Running(AdapterInfo { dxva_h264: true, .. })) && self.process().is_some()
    }

    /// Si hay decodificacion HEVC por hardware ahora mismo.
    pub fn dxva_hevc(&self) -> bool {
        matches!(self.status(), GpuStatus::Running(AdapterInfo { dxva_hevc: true, .. })) && self.process().is_some()
    }

    /// Mayor tamano de VP9 (perfil 2 si `ten_bit`) que decodifica el hardware ahora mismo.
    pub fn dxva_vp9(&self, ten_bit: bool) -> Option<(u32, u32)> {
        match self.status() {
            GpuStatus::Running(a) if self.process().is_some() => Some(if ten_bit { a.dxva_vp9_10 } else { a.dxva_vp9 }).filter(|s| s.0 > 0),
            _ => None,
        }
    }

    /// Pid del proceso (pruebas).
    pub fn pid(&self) -> Option<u32> {
        self.process().map(|p| p.process.pid())
    }

    /// Lo cierra sin contarlo como caida (se cerro la ultima ventana de incognito): vuelve a
    /// `Idle` y [`Self::ensure_started`] lanza otro proceso, nuevo. Si esta arrancando, se cierra
    /// en cuanto termine de arrancar.
    pub fn shutdown(&self) {
        let p = {
            let mut g = lock(&self.inner.state);
            if g.launching {
                g.shut_pending = true;
            }
            if matches!(g.status, GpuStatus::Running(_) | GpuStatus::Starting) {
                g.status = GpuStatus::Idle;
            }
            g.proc.take()
        };
        if let Some(p) = p {
            self.inner.release(&p);
        }
        self.inner.epoch.fetch_add(1, Ordering::AcqRel);
        (self.inner.waker)();
    }

    /// Lo mata como si hubiera fallado (pruebas y pagina de estado).
    pub fn crash_for_test(&self) {
        if let Some(p) = self.process() {
            self.inner.gone(&p, "terminado a proposito");
        }
    }

    /// Hay WebGL: el ajuste esta activado y la GPU no se ha dado por imposible (puede estar
    /// arrancando; si no llega a arrancar, los contextos se pierden).
    pub fn webgl_available(&self) -> bool {
        self.enabled() && !matches!(self.status(), GpuStatus::Off | GpuStatus::Unavailable(_))
    }

    /// Superficies de ventana pedidas cuya respuesta aun no llego, esperadas o abandonadas
    /// (pruebas).
    pub fn surfaces_in_flight(&self) -> usize {
        self.process().map_or(0, |p| {
            let s = lock(&p.surfaces);
            s.asked.len() + s.abandoned.len()
        })
    }

    /// El proceso esta en marcha (no arrancando ni muerto).
    pub fn running(&self) -> bool {
        self.process().is_some()
    }

    /// Envia un mensaje al contexto WebGL `context`; la respuesta llega a `sink`. Falso si no
    /// hay proceso de GPU (el contexto se da por perdido).
    pub fn gl_send(&self, context: u32, data: Vec<u8>, sink: GlSink) -> bool {
        let Some(p) = self.process() else { return false };
        if data.is_empty() {
            // Sin datos seria el cierre, que no tiene respuesta: no es una peticion. El contexto
            // se cierra y se da por perdido.
            self.gl_close(context);
            return false;
        }
        let m = ToGpu::GlCommands { context, data: Bytes(data) };
        send_then_note(&p.gl, || p.send(&m), |g| g.ask(context, sink))
    }

    /// Contextos WebGL abiertos en el proceso de GPU actual (sin cerrar por [`Self::gl_close`]).
    #[doc(hidden)]
    pub fn gl_contexts(&self) -> usize {
        self.process().map_or(0, |p| lock(&p.gl).ctxs.values().filter(|c| c.sink.is_some()).count())
    }

    /// Cierra un contexto WebGL (la pagina se fue). Las respuestas que aun esten en camino se
    /// descartan al llegar; hasta entonces se recuerda cuantas faltan.
    pub fn gl_close(&self, context: u32) {
        let Some(p) = self.process() else { return };
        let closed = lock(&p.gl).close(context);
        if closed {
            p.send(&ToGpu::GlCommands { context, data: Bytes(Vec::new()) });
        }
    }

    /// Abre un decodificador de video en el proceso de GPU. Sus mensajes van a `sink`.
    /// `owner`: el renderer del video (el proceso de GPU reparte la memoria de video por el).
    #[allow(clippy::too_many_arguments)]
    pub fn open_video(&self, stream: u32, owner: u32, codec: u8, width: u32, height: u32, config: Vec<u8>, sink: VideoSink) -> bool {
        let Some(p) = self.process() else { return false };
        lock(&p.videos).insert(stream, sink);
        let m = ToGpu::VideoOpen { stream, owner, codec, width, height, config: Bytes(config) };
        let sent = send_then_note(&p.gl, || p.send(&m), |g| g.video_order(&m));
        if !sent {
            lock(&p.videos).remove(&stream);
        }
        sent
    }

    /// Flujos de video abiertos en este proceso (pagina de estado y pruebas).
    pub fn video_streams(&self) -> usize {
        self.process().map_or(0, |p| lock(&p.videos).len())
    }

    /// Orden de video para un flujo abierto con [`Self::open_video`].
    pub fn video(&self, m: ToGpu) -> bool {
        let Some(p) = self.process() else { return false };
        if let ToGpu::VideoClose { stream } = &m {
            lock(&p.videos).remove(stream);
        }
        let mut drain = false;
        let note = |g: &mut GlTable| {
            let owed = g.video_sent;
            g.video_order(&m);
            drain = matches!(m, ToGpu::VideoDrain { .. }) && g.video_sent > owed;
        };
        let sent = send_then_note(&p.gl, || p.send(&m), note);
        if drain {
            self.inner.drains.fetch_add(1, Ordering::AcqRel);
        }
        sent
    }

    /// Vaciados de video que sus procesos han quedado debiendo contestar (pruebas: que el vaciado
    /// del final de un video llego a la GPU y no acabo por software).
    pub fn video_drains(&self) -> u32 {
        self.inner.drains.load(Ordering::Acquire)
    }
}

impl Inner {
    fn start(self: &Arc<Self>) {
        if !lock(&self.cfg).enabled {
            return;
        }
        let claimed = claim_launch(&mut lock(&self.state));
        if claimed {
            self.spawn_launch();
        }
    }

    /// El hilo del lanzamiento tomado con [`claim_launch`].
    fn spawn_launch(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let r = std::thread::Builder::new().name("gpu-arranque".into()).spawn(move || {
            let Some(me) = me.upgrade() else { return };
            let mut attempt = 0;
            let r = loop {
                match me.launch(attempt) {
                    Err(f) if f.unborn && attempt + 1 < BIRTH_ATTEMPTS => {
                        attempt += 1;
                        std::thread::sleep(BIRTH_RETRY * attempt);
                    }
                    r => break r,
                }
            };
            let mut g = lock(&me.state);
            g.launching = false;
            let shut = r.is_ok() && std::mem::take(&mut g.shut_pending);
            match r {
                Ok((p, _)) if shut => {
                    g.status = GpuStatus::Idle;
                    drop(g);
                    me.release(&p);
                    me.epoch.fetch_add(1, Ordering::AcqRel);
                    (me.waker)();
                    return;
                }
                Ok((p, info)) => {
                    g.proc = Some(p);
                    g.status = GpuStatus::Running(info);
                }
                Err(LaunchFailure { reason, crash, .. }) => {
                    if crash {
                        me.crashed_locked(g, &reason);
                        return;
                    }
                    g.status = GpuStatus::Unavailable(reason);
                }
            }
            drop(g);
            me.epoch.fetch_add(1, Ordering::AcqRel);
            (me.waker)();
        });
        if r.is_err() {
            lock(&self.state).launching = false;
        }
    }

    /// Lanza el proceso (intento `attempt`, desde 0) y espera su saludo y su adaptador.
    fn launch(self: &Arc<Self>, attempt: u32) -> Result<(Arc<Proc>, AdapterInfo), LaunchFailure> {
        let fail = |reason: String, crash: bool| LaunchFailure { reason, crash, unborn: false };
        let cfg = lock(&self.cfg).clone();
        let mut sc = if cfg.incognito { sandbox::gpu_incognito_config() } else { sandbox::gpu_config() };
        match &cfg.launch_args {
            Some(a) => {
                sc.args = a.clone();
                sc.env = vec![(child::ENV.into(), "1".into())];
                sc.env.extend(cfg.launch_env.iter().cloned());
                if cfg.launch_env.iter().any(|(k, _)| k == child::ENV_TEST) {
                    sc.env.push((child::ENV_ATTEMPT.into(), attempt.to_string().into()));
                }
            }
            None => {
                sc.args = vec![child::ARG.into()];
                sc.env = cfg.launch_env.clone();
            }
        }
        sc.memory_limit = MEMORY_LIMIT;
        sc.limits = child::channel_limits();
        let (process, chan) = sandbox::launch(&sc).map_err(|e| fail(format!("no se pudo lanzar: {e}"), false))?;
        let (tx, rx) = std::sync::mpsc::channel::<FromGpu>();
        let weak: Weak<Inner> = Arc::downgrade(self);
        let slot: Arc<Mutex<Option<Weak<Proc>>>> = Arc::new(Mutex::new(None));
        let slot2 = slot.clone();
        let mut stage = 0u8;
        let chan = chan
            .spawn(move |r| {
                let m = r.ok().and_then(|b| FromGpu::decode(&b).ok());
                // Arranque: saludo y adaptador, en ese orden.
                if stage < 2 {
                    match (stage, m) {
                        (0, Some(m @ FromGpu::Hello { .. })) | (1, Some(m @ FromGpu::Info { .. })) => {
                            stage += 1;
                            let _ = tx.send(m);
                        }
                        _ => {
                            stage = 9;
                            let _ = tx.send(FromGpu::DeviceLost { reason: "arranque invalido".into() });
                        }
                    }
                    return;
                }
                let (Some(inner), Some(p)) = (weak.upgrade(), lock(&slot2).as_ref().and_then(Weak::upgrade)) else { return };
                match m {
                    Some(m) => inner.on_message(&p, m),
                    None => inner.gone(&p, "canal roto o mensaje invalido"),
                }
            })
            .map_err(|e| fail(e.to_string(), true))?;
        let stall = cfg.start_stall.unwrap_or(START_STALL);
        let cpu_limit = cfg.start_cpu_limit.unwrap_or(START_CPU_LIMIT);
        // Solo queda este hilo: se cerro el navegador (o incognito) mientras arrancaba. Sin
        // dejarlo aqui, los arranques abandonados se acumulan y con el equipo cargado se ahogan.
        let wanted = || Arc::strong_count(self) > 1;
        let (got, waited) = rsm_host_base::startup::wait(&rx, &process, 2, rsm_host_base::startup::Limits { stall, cpu_limit }, &wanted);
        if !wanted() {
            let _ = process.kill();
            return Err(fail("ya no hace falta".into(), false));
        }
        let said_hello = matches!(got.first(), Some(FromGpu::Hello { .. }));
        let mut got = got.into_iter();
        let (hello, info) = (got.next().ok_or(()), got.next().ok_or(()));
        let (description, vendor, device, driver, software, dxva_h264, dxva_hevc, dxva_vp9, dxva_vp9_10, error) = match (hello, info) {
            (
                Ok(FromGpu::Hello { version }),
                Ok(FromGpu::Info { description, vendor, device, driver, software, dxva_h264, dxva_hevc, dxva_vp9, dxva_vp9_10, error }),
            ) if version == GPU_PROTOCOL_VERSION => (description, vendor, device, driver, software, dxva_h264, dxva_hevc, dxva_vp9, dxva_vp9_10, error),
            _ => {
                // Codigo de salida si ya termino (con el canal roto, termina enseguida): dice si fue
                // el propio proceso (sus codigos de salida) o el sistema al cargarlo.
                let code = process.wait(Some(Duration::from_millis(500))).ok().flatten();
                let exit = code.map_or(String::new(), |c| format!(", salida 0x{c:08X}"));
                let _ = process.kill();
                // Termino sin saludar: murio al nacer (se reintenta); uno vivo que no saluda (colgado
                // o dormido) no.
                let unborn = !said_hello && code.is_some();
                return Err(LaunchFailure { reason: format!("el proceso de GPU no arranco ({waited}{exit})"), crash: true, unborn });
            }
        };
        let refuse = |why: String| {
            let _ = process.kill();
            Err(fail(why, false))
        };
        if !error.is_empty() {
            return refuse(format!("sin dispositivo de hardware: {error}"));
        }
        if software {
            return refuse("solo hay un adaptador por software (sin GPU o escritorio remoto)".into());
        }
        if blocked(BLOCKLIST, vendor, device, driver) || blocked(&cfg.extra_blocklist, vendor, device, driver) {
            return refuse(format!("controlador en la lista de bloqueo ({description}, {})", driver_text(driver)));
        }
        let p = Arc::new(Proc {
            process,
            chan,
            dead: AtomicBool::new(false),
            stuck: AtomicBool::new(false),
            replies: AtomicU64::new(0),
            surfaces: Mutex::new(Surfaces::default()),
            presented: Mutex::new(HashMap::new()),
            cv: Condvar::new(),
            #[cfg(feature = "pruebas")]
            reading: Mutex::new(None),
            #[cfg(feature = "pruebas")]
            read_cv: Condvar::new(),
            videos: Mutex::new(HashMap::new()),
            gl: Mutex::new(GlTable::default()),
        });
        *lock(&slot) = Some(Arc::downgrade(&p));
        self.heartbeat(&p);
        Ok((p, AdapterInfo { description, vendor, device, driver, dxva_h264, dxva_hevc, dxva_vp9, dxva_vp9_10 }))
    }

    fn heartbeat(self: &Arc<Self>, p: &Arc<Proc>) {
        let (me, p) = (Arc::downgrade(self), Arc::downgrade(p));
        let _ = std::thread::Builder::new().name("gpu-latido".into()).spawn(move || {
            let mut seq = 0u32;
            let (mut seen, mut silence) = (0, Silence::new(Instant::now()));
            loop {
                std::thread::sleep(PING_INTERVAL);
                let (Some(me), Some(p)) = (me.upgrade(), p.upgrade()) else { return };
                if !p.alive() {
                    return;
                }
                if p.stuck.load(Ordering::Acquire) {
                    me.unresponsive(&p);
                    return;
                }
                let (replies, now) = (p.replies.load(Ordering::Acquire), Instant::now());
                if replies != seen {
                    (seen, silence) = (replies, Silence::new(now));
                } else {
                    silence.look(now, hang::cpu(&p.process));
                }
                if silence.hung(HANG_TIMEOUT) {
                    me.gone(&p, "no responde");
                    return;
                }
                seq = seq.wrapping_add(1);
                send_then_note(&p.gl, || p.send(&ToGpu::Ping { seq }), |g| g.ping(seq));
            }
        });
    }

    fn on_message(self: &Arc<Self>, p: &Arc<Proc>, m: FromGpu) {
        match m {
            FromGpu::Pong { seq } => {
                p.replies.fetch_add(1, Ordering::AcqRel);
                let in_order = lock(&p.gl).pong(seq);
                if !in_order {
                    self.gone(p, "deja sin respuesta a WebGL o al video");
                }
            }
            FromGpu::SurfaceReady { surface, handle } => self.surface_answer(p, surface, Some(handle)),
            FromGpu::SurfaceFailed { surface } => self.surface_answer(p, surface, None),
            FromGpu::Presented { surface, seq } => {
                lock(&p.presented).insert(surface, seq);
                p.replies.fetch_add(1, Ordering::AcqRel);
                p.cv.notify_all();
            }
            FromGpu::DeviceLost { reason } => self.gone(p, &format!("dispositivo perdido: {reason}")),
            #[cfg(not(feature = "pruebas"))]
            FromGpu::SurfacePixels { .. } => self.gone(p, "pixeles que no se pidieron"),
            #[cfg(feature = "pruebas")]
            FromGpu::SurfacePixels { surface, y, width, height, data } => {
                let asked = lock(&p.reading).as_mut().is_some_and(|r| r.add(surface, y, width, height, &data.0));
                if asked {
                    p.read_cv.notify_all();
                } else {
                    self.gone(p, "pixeles que no se pidieron");
                }
            }
            m @ (FromGpu::VideoOpened { .. } | FromGpu::VideoFrame { .. } | FromGpu::VideoError { .. } | FromGpu::VideoDrained { .. }) => {
                let stream = match &m {
                    FromGpu::VideoOpened { stream, .. }
                    | FromGpu::VideoFrame { stream, .. }
                    | FromGpu::VideoError { stream, .. }
                    | FromGpu::VideoDrained { stream, .. } => *stream,
                    _ => return,
                };
                lock(&p.gl).video_reply(&m);
                let sink = lock(&p.videos).get(&stream).cloned();
                // Un flujo cerrado puede tener mensajes en camino; uno que nunca existio no.
                if let Some(sink) = sink {
                    sink(m);
                }
            }
            FromGpu::GlReply { context, data } => {
                // La de un contexto cerrado entre medias se descarta; una que no toca (nadie la
                // pidio, o se salta otra) es que el proceso de GPU miente.
                let delivery = lock(&p.gl).reply(context);
                match delivery {
                    Ok(Some(s)) => s(context, data.0),
                    Ok(None) => {}
                    Err(why) => self.gone(p, why),
                }
            }
            FromGpu::Hello { .. } | FromGpu::Info { .. } => self.gone(p, "saludo repetido"),
        }
    }

    /// Respuesta a una `CreateSurface`: el handle, o `None` si el proceso no pudo crearla.
    fn surface_answer(self: &Arc<Self>, p: &Arc<Proc>, surface: u32, handle: Option<u64>) {
        let (asked, abandoned) = {
            let mut s = lock(&p.surfaces);
            let asked = s.asked.remove(&surface);
            if asked {
                s.answered.insert(surface, handle);
            }
            // Una que se dejo de esperar (el proceso iba lento): si se creo, ya se pidio
            // destruirla.
            (asked, !asked && s.abandoned.remove(&surface))
        };
        if asked {
            p.cv.notify_all();
            (self.waker)();
        } else if !abandoned {
            self.gone(p, "superficie que no se pidio");
        }
    }

    /// El proceso murio, se colgo o se porto mal: fuera, y a contar la caida.
    pub(crate) fn gone(self: &Arc<Self>, p: &Arc<Proc>, why: &str) {
        if !self.release(p) {
            return;
        }
        let mut g = lock(&self.state);
        if g.proc.as_ref().is_some_and(|q| Arc::ptr_eq(q, p)) {
            g.proc = None;
        }
        self.crashed_locked(g, why);
    }

    /// El proceso no lee lo que se le manda (ni la reserva de control tiene sitio): fuera, y otro
    /// en su lugar. No es una caida: no acerca a desactivar la GPU.
    fn unresponsive(self: &Arc<Self>, p: &Arc<Proc>) {
        if !self.release(p) {
            return;
        }
        let mut g = lock(&self.state);
        if g.proc.as_ref().is_some_and(|q| Arc::ptr_eq(q, p)) {
            g.proc = None;
        }
        log_loss(&mut g, "no leia lo que se le mandaba (no cuenta como caida)");
        self.after_loss_locked(g);
    }

    /// Termina el proceso y avisa a sus flujos y contextos. Falso si ya estaba terminado.
    fn release(&self, p: &Arc<Proc>) -> bool {
        if p.dead.swap(true, Ordering::AcqRel) {
            return false;
        }
        let _ = p.process.kill();
        p.chan.close();
        p.cv.notify_all();
        let sinks: Vec<VideoSink> = lock(&p.videos).drain().map(|(_, s)| s).collect();
        for s in sinks {
            s(FromGpu::VideoError { stream: 0, message: "proceso de GPU terminado".into() });
        }
        let gl: Vec<(u32, GlSink)> = std::mem::take(&mut *lock(&p.gl)).ctxs.into_iter().filter_map(|(c, x)| x.sink.map(|s| (c, s))).collect();
        let lost = rsm_webgl::gl::remote::Reply::Lost.encode();
        for (c, s) in gl {
            s(c, lost.clone());
        }
        true
    }

    /// Cuenta una caida. Contar, decidir y tomar el relanzamiento van bajo el mismo cerrojo: un
    /// [`GpuHost::shutdown`] no se cuela entre medias.
    fn crashed_locked(self: &Arc<Self>, mut g: MutexGuard<'_, State>, why: &str) {
        let now = Instant::now();
        let window = lock(&self.cfg).crash_window.unwrap_or(CRASH_WINDOW);
        g.crashes.retain(|t| now.duration_since(*t) < window);
        g.crashes.push(now);
        log_loss(&mut g, why);
        self.after_loss_locked(g);
    }

    fn after_loss_locked(self: &Arc<Self>, mut g: MutexGuard<'_, State>) {
        let launch = match after_loss(&g.status, g.crashes.len()) {
            AfterLoss::Stay => false,
            AfterLoss::Disable => {
                let why = g.crash_log.last().cloned().unwrap_or_default();
                g.status = GpuStatus::Unavailable(format!("desactivada tras {MAX_CRASHES} caidas (la ultima: {why})"));
                false
            }
            AfterLoss::Relaunch => lock(&self.cfg).enabled && claim_launch(&mut g),
        };
        drop(g);
        self.epoch.fetch_add(1, Ordering::AcqRel);
        (self.waker)();
        if launch {
            self.spawn_launch();
        }
    }
}

/// La ventana del navegador presentada por el proceso de GPU. El navegador pinta la ventana
/// como siempre, en memoria; aqui solo se copian las zonas que cambian a la memoria compartida
/// y se piden presentar. Si algo falla, la ventana vuelve a GDI.
pub struct GpuWindow {
    host: Arc<Inner>,
    proc: Arc<Proc>,
    epoch: u32,
    id: u32,
    shm: Option<SharedMemory>,
    width: u32,
    height: u32,
    buf: Vec<u8>,
    seq: u32,
    /// Se presento entero con este tamano.
    complete: bool,
    /// Presentacion enviada que aun no se confirmo (numero y desde cuando): hasta entonces no
    /// se escribe la memoria compartida.
    waiting: Option<(u32, Instant)>,
    /// Hubo cambios que no se pudieron subir mientras se esperaba: falta una presentacion.
    behind: bool,
    _view: SurfaceView,
}

/// Superficie pedida al proceso de GPU y aun sin respuesta. Mientras tanto la ventana sigue
/// por GDI: el hilo de la interfaz nunca espera a que el proceso de GPU cree nada.
pub struct GpuPending {
    host: Arc<Inner>,
    proc: Arc<Proc>,
    epoch: u32,
    id: u32,
    since: Instant,
}

/// Resultado de [`GpuPending::poll`].
pub enum PendingState {
    Ready(GpuWindow),
    Waiting(GpuPending),
    Failed,
}

impl GpuPending {
    /// Pide una superficie para `win`. `None` si no hay proceso de GPU o la ventana es mas
    /// grande de lo que admite (sigue por GDI).
    pub fn request(host: &GpuHost, win: &Window) -> Option<GpuPending> {
        let (w, h) = win.inner_size();
        Self::request_size(host, w, h)
    }

    /// Como [`Self::request`], para una ventana de `w` x `h` (tambien pruebas: ventanas que el
    /// sistema no dejaria crear).
    pub fn request_size(host: &GpuHost, w: u32, h: u32) -> Option<GpuPending> {
        let p = host.process()?;
        let (w, h) = (w.max(1), h.max(1));
        // El proceso de GPU descartaria la orden sin poder contestar: ni se pide.
        if w > MAX_SURFACE_SIDE || h > MAX_SURFACE_SIDE {
            return None;
        }
        let epoch = host.epoch();
        let id = host.inner.next_surface.fetch_add(1, Ordering::AcqRel);
        lock(&p.surfaces).asked.insert(id);
        if !p.send(&ToGpu::CreateSurface { surface: id, width: w, height: h }) {
            // No salio: no llegara respuesta que esperar.
            lock(&p.surfaces).asked.remove(&id);
            return None;
        }
        Some(GpuPending { host: host.inner.clone(), proc: p, epoch, id, since: Instant::now() })
    }

    /// Si ya llego la respuesta, sin recogerla: si el proceso creo la superficie (pruebas).
    pub fn answered(&self) -> Option<bool> {
        lock(&self.proc.surfaces).answered.get(&self.id).map(Option::is_some)
    }

    /// Mira, sin esperar, si ya llego la superficie, y si es asi la pone sobre `win`.
    pub fn poll(self, win: &Window) -> PendingState {
        if !self.proc.alive() || self.host.epoch.load(Ordering::Acquire) != self.epoch {
            return PendingState::Failed;
        }
        let answer = lock(&self.proc.surfaces).answered.remove(&self.id);
        let Some(answer) = answer else {
            // El latido decide si esta colgado; esta ventana deja de esperar en cualquier caso.
            return if self.since.elapsed() > REPLY_TIMEOUT { PendingState::Failed } else { PendingState::Waiting(self) };
        };
        // El proceso no pudo crearla (sin memoria, demasiadas): la ventana sigue por GDI y
        // volvera a pedirla mas tarde. No es una caida.
        let Some(handle) = answer else { return PendingState::Failed };
        // El handle lo nombra un proceso hostil: se duplica desde el y solo vale si el sistema
        // lo acepta como superficie de composicion.
        let view = rsm_sys::gpu::receive_shared_handle(self.proc.process.as_handle(), handle).and_then(|h| SurfaceView::new(win, h.as_handle()));
        match view {
            Ok(v) => PendingState::Ready(GpuWindow {
                host: self.host.clone(),
                proc: self.proc.clone(),
                epoch: self.epoch,
                id: self.id,
                shm: None,
                width: 0,
                height: 0,
                buf: Vec::new(),
                seq: 0,
                complete: false,
                waiting: None,
                behind: false,
                _view: v,
            }),
            Err(_) => {
                self.host.gone(&self.proc, "superficie invalida");
                PendingState::Failed
            }
        }
    }
}

impl Drop for GpuPending {
    fn drop(&mut self) {
        // Si nunca llego a usarse, que el proceso de GPU la suelte (si ya se convirtio en
        // ventana, el id sigue vivo en ella y esta orden llegaria antes: no se manda).
        // Si aun no habia llegado, su respuesta llegara antes que esta orden y se descarta; si
        // llego sin que se recogiera, tambien se suelta.
        // Pasa de pedida a abandonada bajo el mismo cerrojo que mira el hilo lector.
        let (unanswered, created, too_many) = {
            let mut s = lock(&self.proc.surfaces);
            let unanswered = s.asked.remove(&self.id);
            if unanswered {
                s.abandoned.insert(self.id);
            }
            let created = s.answered.remove(&self.id).is_some_and(|h| h.is_some());
            (unanswered, created, s.abandoned.len() > MAX_ABANDONED)
        };
        if too_many {
            // Tantas sin respuesta: no es un proceso lento, es uno que no contesta.
            self.host.gone(&self.proc, "no entrega superficies");
            return;
        }
        if unanswered || created {
            self.proc.send(&ToGpu::DestroySurface { surface: self.id });
        }
    }
}

impl GpuWindow {
    /// Proceso que presenta esta ventana (pruebas).
    pub fn pid(&self) -> u32 {
        self.proc.process.pid()
    }

    /// Sigue valida: el proceso con el que se creo no ha muerto.
    pub fn alive(&self) -> bool {
        self.proc.alive() && self.host.epoch.load(Ordering::Acquire) == self.epoch
    }

    /// Como [`Window::has_surface`]: ya se presento entera con este tamano.
    pub fn has_surface(&self, width: u32, height: u32) -> bool {
        self.complete && (self.width, self.height) == (width, height)
    }

    fn confirmed(&self, seq: u32) -> bool {
        lock(&self.proc.presented).get(&self.id) == Some(&seq)
    }

    /// Suelta la copia propia de la ventana (4 bytes por pixel) mientras no se ve. Lo ya
    /// presentado sigue en la GPU; el siguiente [`Self::draw`] pinta y sube la ventana entera.
    pub fn release_copy(&mut self) {
        self.buf = Vec::new();
        (self.complete, self.behind) = (false, false);
    }

    /// Bytes de la copia propia de la ventana.
    pub fn copy_bytes(&self) -> usize {
        self.buf.capacity()
    }

    /// El proceso de GPU ya presento todo lo que se le pidio: no hay presentacion sin confirmar
    /// ni cambios sin subir (pruebas: lo que se ve es lo ultimo que se pinto).
    pub fn up_to_date(&self) -> bool {
        !self.behind && self.waiting.is_none_or(|(seq, _)| self.confirmed(seq))
    }

    /// Solo con la feature `pruebas`: lo ultimo que presento el proceso de GPU para
    /// esta ventana, en BGRA y filas seguidas, con su ancho y alto. Lee la cadena de intercambio:
    /// no depende de que Windows componga la ventana (con la sesion desconectada no siempre lo hace).
    /// Espera la respuesta.
    #[cfg(feature = "pruebas")]
    pub fn read_back(&self) -> std::io::Result<(u32, u32, Vec<u8>)> {
        let error = |m: &str| Err(std::io::Error::other(m.to_string()));
        let (width, height) = (self.width, self.height);
        let mut reading = lock(&self.proc.reading);
        *reading = Some(Reading { surface: self.id, width, height, pixels: Vec::new(), failed: false });
        if !self.proc.send(&ToGpu::ReadSurface { surface: self.id }) {
            return error("proceso de GPU terminado");
        }
        let until = Instant::now() + READBACK_TIMEOUT;
        loop {
            match reading.as_ref() {
                Some(r) if r.failed => return error("no hay nada presentado que leer"),
                Some(r) if r.complete() => break,
                Some(_) => {}
                None => return error("lectura abandonada"),
            }
            if !self.alive() || Instant::now() >= until {
                return error("el proceso de GPU no contesta a la lectura");
            }
            reading = self.proc.read_cv.wait_timeout(reading, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
        match reading.take() {
            Some(r) => Ok((width, height, r.pixels)),
            None => error("lectura abandonada"),
        }
    }

    /// Hay cambios sin presentar y ya se pueden subir: conviene repintar.
    pub fn wants_redraw(&self) -> bool {
        self.behind && self.waiting.is_none_or(|(seq, at)| self.confirmed(seq) || at.elapsed() >= STALL_LIMIT)
    }

    /// Como [`Window::draw`], y compone `videos` y los lienzos WebGL `gl` debajo. Si una presentacion no se confirma en
    /// [`PRESENT_TIMEOUT`], sigue en la GPU y sube los cambios al confirmar (sin parpadeo); sin
    /// confirmar en [`STALL_LIMIT`], fuera.
    pub fn draw(
        &mut self,
        width: u32,
        height: u32,
        changed: &[SRect],
        videos: &[VideoLayer],
        gl: &[GlLayer],
        paint: impl FnOnce(&mut [u8]),
    ) -> std::io::Result<()> {
        if !self.alive() {
            return Err(std::io::Error::other("proceso de GPU terminado"));
        }
        let len = width as usize * height as usize * 4;
        if (self.width, self.height) == (width, height) && self.buf.len() != len {
            // La copia se solto ([`Self::release_copy`]).
            self.buf = vec![0; len];
        }
        if let Some((seq, at)) = self.waiting {
            if self.confirmed(seq) {
                self.waiting = None;
            } else if at.elapsed() >= STALL_LIMIT {
                return Err(std::io::Error::other("el proceso de GPU no presenta"));
            } else if (self.width, self.height) == (width, height) {
                // Aun leyendo la memoria: se pinta en la copia propia y se sube despues entero.
                paint(&mut self.buf);
                (self.behind, self.complete) = (true, false);
                return Ok(());
            } else {
                return Err(std::io::Error::other("el proceso de GPU no presenta a tiempo"));
            }
        }
        self.behind = false;
        if (self.width, self.height) != (width, height) || self.shm.is_none() {
            let shm = SharedMemory::create(len)?;
            let h = shm.share_with(self.proc.process.as_handle(), SharedAccess::ReadOnly)?;
            if !self.proc.send(&ToGpu::Pixels { surface: self.id, handle: h.0, len: len as u64, width, height }) {
                return Err(std::io::Error::other("proceso de GPU terminado"));
            }
            self.shm = Some(shm);
            self.buf = vec![0; len];
            (self.width, self.height, self.complete) = (width, height, false);
        }
        paint(&mut self.buf);
        let bounds = SRect::new(0, 0, width as i32, height as i32);
        let full = !self.complete;
        let rects: Vec<SRect> = if full { vec![bounds] } else { changed.iter().filter_map(|r| r.intersect(&bounds)).collect() };
        let shm = self.shm.as_ref().expect("memoria creada arriba");
        let stride = width as usize * 4;
        for r in &rects {
            for y in r.y..r.y + r.height {
                let at = y as usize * stride + r.x as usize * 4;
                shm.write(at, &self.buf[at..at + r.width as usize * 4])?;
            }
        }
        let full = full || rects.len() > rsm_protocol::gpu::MAX_GPU_DAMAGE;
        let damage: Vec<Rect> = if full { Vec::new() } else { rects.iter().map(|r| Rect::new(r.x, r.y, r.width, r.height)).collect() };
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        if !self.proc.send(&ToGpu::Present { surface: self.id, seq, width, height, full, damage, videos: videos.to_vec(), gl: gl.to_vec() }) {
            return Err(std::io::Error::other("proceso de GPU terminado"));
        }
        // Se espera a que lo suba: hasta entonces no se puede volver a escribir la memoria.
        let start = Instant::now();
        let deadline = start + PRESENT_TIMEOUT;
        let p = &self.proc;
        let mut g = lock(&p.presented);
        let r = loop {
            if g.get(&self.id) == Some(&seq) {
                break Ok(true);
            }
            if !p.alive() {
                break Err(std::io::Error::other("proceso de GPU terminado"));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Ok(false);
            }
            g = p.cv.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        };
        drop(g);
        let waited = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.host.max_wait.fetch_max(waited, Ordering::AcqRel);
        if !r? {
            self.waiting = Some((seq, start));
        }
        self.complete = true;
        Ok(())
    }
}

impl Drop for GpuWindow {
    fn drop(&mut self) {
        self.proc.send(&ToGpu::DestroySurface { surface: self.id });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocklist_matching() {
        let list = [(0x10DE, Some(0x1F08), Some(0x0020_0000_0010_0000)), (0x1002, None, None)];
        assert!(blocked(&list, 0x10DE, 0x1F08, 0x0020_0000_0010_0000));
        assert!(!blocked(&list, 0x10DE, 0x1F08, 0x0020_0000_0010_0001));
        assert!(!blocked(&list, 0x10DE, 0x1F09, 0));
        assert!(blocked(&list, 0x1002, 7, u64::MAX));
        assert!(!blocked(BLOCKLIST, 0x10DE, 0x1F08, 0));
        assert_eq!(driver_text(0x0020_0000_0010_0863), "32.0.16.2147");
    }

    fn sink() -> GlSink {
        Arc::new(|_, _| {})
    }

    /// La reserva de control es para ordenes pequenas que nadie repite; lo demas va por la cola
    /// normal, con su tope.
    #[test]
    fn only_small_unrepeatable_orders_use_the_reserve() {
        for m in [
            ToGpu::VideoClose { stream: 1 },
            ToGpu::VideoRelease { stream: 1, frame: 2 },
            ToGpu::VideoFlush { stream: 1, generation: 2 },
            ToGpu::VideoDrain { stream: 1, generation: 2 },
            ToGpu::DestroySurface { surface: 1 },
            ToGpu::GlCommands { context: 1, data: Bytes(Vec::new()) },
        ] {
            assert!(must_arrive(&m));
        }
        assert!(!must_arrive(&ToGpu::GlCommands { context: 1, data: Bytes(vec![1]) }));
        assert!(!must_arrive(&ToGpu::Ping { seq: 1 }));
    }

    /// Lo que no cupo en la cola no se espera: el siguiente latido no da por sordo al proceso.
    #[test]
    fn a_request_that_did_not_go_out_is_not_awaited() {
        let t = Mutex::new(GlTable::default());
        assert!(!send_then_note(&t, || false, |g| g.ask(1, sink())));
        let open = ToGpu::VideoOpen { stream: 1, owner: 1, codec: 0, width: 64, height: 64, config: Bytes(Vec::new()) };
        assert!(!send_then_note(&t, || false, |g| g.video_order(&open)));
        let mut t = lock(&t);
        t.ping(1);
        assert!(t.pong(1));
        assert!(t.ctxs.is_empty() && t.order.is_empty() && t.streams.is_empty());
    }

    #[test]
    fn what_to_do_after_losing_the_process() {
        use AfterLoss::{Disable, Relaunch, Stay};
        assert_eq!(after_loss(&GpuStatus::Starting, 1), Relaunch);
        // Cerrada entre medias (la ultima ventana de incognito): no se relanza.
        assert_eq!(after_loss(&GpuStatus::Idle, 1), Stay);
        assert_eq!(after_loss(&GpuStatus::Idle, MAX_CRASHES), Disable);
        assert_eq!(after_loss(&GpuStatus::Starting, MAX_CRASHES), Disable);
        // Ya desactivada: nada la vuelve a encender.
        assert_eq!(after_loss(&GpuStatus::Unavailable(String::new()), 0), Stay);
    }

    /// Una caida que se atiende despues de `shutdown` (aqui, en reposo) no deja un proceso de GPU
    /// relanzado.
    #[test]
    fn a_crash_noticed_after_shutdown_does_not_relaunch() {
        let host = GpuHost::new(GpuConfig { enabled: true, ..GpuConfig::default() }, Arc::new(|| {}), false);
        host.inner.crashed_locked(lock(&host.inner.state), "prueba");
        assert_eq!(host.status(), GpuStatus::Idle);
        assert!(!lock(&host.inner.state).launching);
        assert_eq!(host.crash_log(), ["prueba"]);
    }

    /// Hostil: se pide y se cierra el contexto en el acto. Su respuesta, que llega despues, se
    /// descarta (antes se tomaba por una mentira del proceso de GPU y lo mataba).
    #[test]
    fn replies_of_closed_contexts_are_dropped() {
        let mut t = GlTable::default();
        t.ask(7, sink());
        assert!(t.close(7));
        assert!(!t.close(7), "cerrar dos veces no manda dos cierres");
        assert!(matches!(t.reply(7), Ok(None)));
        assert!(t.ctxs.is_empty() && t.order.is_empty(), "nada queda de el");
        // Despues, una respuesta mas para ese contexto ya no la pidio nadie.
        assert!(t.reply(7).is_err());
    }

    /// Un proceso que contesta lo que nadie pidio, o se salta una peticion, miente.
    #[test]
    fn replies_out_of_order_or_unasked_are_violations() {
        let mut t = GlTable::default();
        assert!(t.reply(1).is_err(), "contexto que nunca se abrio");
        t.ask(1, sink());
        t.ask(2, sink());
        assert!(t.reply(2).is_err(), "se salta la de 1");
        let mut t = GlTable::default();
        t.ask(1, sink());
        t.ask(2, sink());
        t.ask(1, sink());
        assert!(matches!(t.reply(1), Ok(Some(_))));
        assert!(matches!(t.reply(2), Ok(Some(_))));
        assert!(matches!(t.reply(1), Ok(Some(_))));
        assert!(t.reply(1).is_err(), "mas respuestas que peticiones");
    }

    /// Un proceso que contesta al latido pero no a una peticion anterior deja a su renderer
    /// esperando para siempre: se ve sin reloj, por el orden.
    #[test]
    fn a_pong_that_skips_a_gl_request_is_a_violation() {
        let mut t = GlTable::default();
        t.ping(1);
        assert!(t.pong(1), "sin nada en camino");
        t.ask(3, sink());
        t.ping(2);
        t.ask(4, sink());
        t.ping(3);
        assert!(t.reply(3).is_ok());
        assert!(t.pong(2), "la peticion anterior al latido 2 ya tenia respuesta");
        assert!(!t.pong(3), "la de 4, anterior al latido 3, sigue sin respuesta");
        // Contestada tambien por un contexto cerrado: la respuesta descartada cuenta.
        let mut t = GlTable::default();
        t.ask(5, sink());
        t.close(5);
        t.ping(1);
        assert!(t.reply(5).is_ok());
        assert!(t.pong(1));
    }

    /// Lo mismo con el video: abrir siempre se contesta y vaciar un flujo abierto de su generacion
    /// tambien; un latido contestado por delante deja al reproductor esperando para siempre.
    #[test]
    fn a_pong_that_skips_a_video_answer_is_a_violation() {
        let open = |stream| ToGpu::VideoOpen { stream, owner: 1, codec: 1, width: 2, height: 2, config: Bytes(Vec::new()) };
        let opened = |stream, ok| FromGpu::VideoOpened { stream, ok, message: String::new() };
        let mut t = GlTable::default();
        t.video_order(&open(1));
        t.ping(1);
        assert!(!t.pong(1), "apertura sin contestar");
        t.video_reply(&opened(1, true));
        t.ping(2);
        assert!(t.pong(2));
        // Vaciado de la generacion actual: se debe.
        t.video_order(&ToGpu::VideoFlush { stream: 1, generation: 3 });
        t.video_order(&ToGpu::VideoDrain { stream: 1, generation: 3 });
        t.ping(3);
        assert!(!t.pong(3), "vaciado sin contestar");
        t.video_reply(&FromGpu::VideoDrained { stream: 1, generation: 3 });
        t.ping(4);
        assert!(t.pong(4));
        // De otra generacion, de un flujo que no abrio o ya cerrado: el proceso no contesta y no se
        // le pide.
        t.video_order(&ToGpu::VideoDrain { stream: 1, generation: 2 });
        t.video_order(&open(2));
        t.video_reply(&opened(2, false));
        t.video_order(&ToGpu::VideoDrain { stream: 2, generation: 0 });
        t.video_order(&ToGpu::VideoClose { stream: 1 });
        t.video_order(&ToGpu::VideoDrain { stream: 1, generation: 3 });
        t.ping(5);
        assert!(t.pong(5));
        assert!(t.streams.is_empty(), "nada queda de los cerrados");
        // Una respuesta que nadie pidio no salda una que se debe.
        t.video_order(&open(3));
        t.video_reply(&opened(4, true));
        t.ping(6);
        assert!(!t.pong(6));
    }

    /// Se cierra mientras arranca (la ultima ventana de incognito) y se vuelve a pedir antes de que
    /// acabe: `ensure_started` deja el estado en `Starting`. En `Idle`, lo que espera al proceso se
    /// daria por perdido (`retry_gl`).
    #[test]
    fn asking_again_while_the_closed_one_still_launches_says_starting() {
        let host = GpuHost::new(GpuConfig { enabled: true, ..GpuConfig::default() }, Arc::new(|| {}), false);
        {
            // Un lanzamiento en curso, sin hilo ni proceso.
            let mut g = lock(&host.inner.state);
            g.launching = true;
            g.status = GpuStatus::Starting;
        }
        host.shutdown();
        assert_eq!(host.status(), GpuStatus::Idle);
        host.ensure_started();
        assert_eq!(host.status(), GpuStatus::Starting);
        assert!(!lock(&host.inner.state).shut_pending);
    }
}
