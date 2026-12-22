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

use crate::gpu as child;
use crate::inbox::Waker;
use rsm_protocol::gpu::{FromGpu, GPU_PROTOCOL_VERSION, ToGpu, VideoLayer};
use rsm_protocol::{Bytes, Rect};
use rsm_sys::gpu::SurfaceView;
use rsm_sys::ipc::{AsyncChannel, SharedAccess, SharedMemory};
use rsm_sys::sandbox::{self, SandboxedProcess};
use rsm_sys::window::{Rect as SRect, Window};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::windows::io::AsHandle;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// Sin respuesta al latido durante este tiempo: colgado. Como el vigilante de Chrome, 10 s: con
/// el equipo saturado un proceso sano puede tardar segundos en tener turno, y cada falsa caida
/// acerca la GPU a quedar desactivada. La interfaz no lo nota: nunca espera mas que
/// [`PRESENT_TIMEOUT`] por fotograma.
pub const HANG_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// Arranque: mientras avance (mensajes o tiempo de CPU) no es una caida, aunque tarde (equipo
/// saturado, antivirus). Sin avanzar en [`START_STALL`], o pasado [`START_LIMIT`], si lo es.
const START_STALL: Duration = Duration::from_secs(15);
const START_LIMIT: Duration = Duration::from_secs(180);
/// Tiempo de CPU que cuenta como avance.
const START_PROGRESS: Duration = Duration::from_millis(20);
/// Lo que se espera a una superficie antes de dejar de esperarla (sin bloquear la interfaz).
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Lo que la interfaz espera a que se suba un fotograma. Pasado este tiempo la ventana vuelve a
/// GDI en el acto (el latido decide aparte si el proceso esta colgado): como mucho un instante
/// sin pintar.
pub const PRESENT_TIMEOUT: Duration = Duration::from_millis(300);
/// Sin confirmar una presentacion en este tiempo, la ventana vuelve a GDI.
const STALL_LIMIT: Duration = Duration::from_secs(2);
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

/// Video de un reproductor que el proceso de GPU decodifica (ver [`GpuHost::set_video_sink`]).
pub type VideoSink = Arc<dyn Fn(FromGpu) + Send + Sync>;

pub(crate) struct Proc {
    process: SandboxedProcess,
    chan: AsyncChannel,
    dead: AtomicBool,
    last_pong: Mutex<Instant>,
    /// Superficies pedidas y aun sin respuesta, y las que ya tienen handle.
    asked: Mutex<HashSet<u32>>,
    ready: Mutex<HashMap<u32, u64>>,
    presented: Mutex<HashMap<u32, u32>>,
    cv: Condvar,
    /// Flujos de video abiertos y a quien van sus mensajes.
    videos: Mutex<HashMap<u32, VideoSink>>,
    /// Contextos WebGL abiertos y a quien van sus respuestas.
    gl: Mutex<HashMap<u32, GlSink>>,
}

impl Proc {
    fn send(&self, m: &ToGpu) -> bool {
        !self.dead.load(Ordering::Acquire) && self.chan.send(m.encode()).is_ok()
    }

    pub fn alive(&self) -> bool {
        !self.dead.load(Ordering::Acquire)
    }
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

    pub fn status(&self) -> GpuStatus {
        lock(&self.inner.state).status.clone()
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

    /// El proceso esta en marcha (no arrancando ni muerto).
    pub fn running(&self) -> bool {
        self.process().is_some()
    }

    /// Envia un mensaje al contexto WebGL `context`; la respuesta llega a `sink`. Falso si no
    /// hay proceso de GPU (el contexto se da por perdido).
    pub fn gl_send(&self, context: u32, data: Vec<u8>, sink: GlSink) -> bool {
        let Some(p) = self.process() else { return false };
        lock(&p.gl).insert(context, sink);
        p.send(&ToGpu::GlCommands { context, data: Bytes(data) })
    }

    /// Cierra un contexto WebGL (la pagina se fue).
    pub fn gl_close(&self, context: u32) {
        if let Some(p) = self.process()
            && lock(&p.gl).remove(&context).is_some()
        {
            p.send(&ToGpu::GlCommands { context, data: Bytes(Vec::new()) });
        }
    }

    /// Abre un decodificador de video en el proceso de GPU. Sus mensajes van a `sink`.
    pub fn open_video(&self, stream: u32, codec: u8, width: u32, height: u32, config: Vec<u8>, sink: VideoSink) -> bool {
        let Some(p) = self.process() else { return false };
        lock(&p.videos).insert(stream, sink);
        p.send(&ToGpu::VideoOpen { stream, codec, width, height, config: Bytes(config) })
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
        p.send(&m)
    }
}

impl Inner {
    fn start(self: &Arc<Self>) {
        if !lock(&self.cfg).enabled {
            return;
        }
        {
            let mut g = lock(&self.state);
            if g.launching || g.proc.as_ref().is_some_and(|p| p.alive()) || matches!(g.status, GpuStatus::Unavailable(_)) {
                return;
            }
            g.launching = true;
            g.status = GpuStatus::Starting;
        }
        let me = Arc::downgrade(self);
        let r = std::thread::Builder::new().name("gpu-arranque".into()).spawn(move || {
            let Some(me) = me.upgrade() else { return };
            let r = me.launch();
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
                Err((reason, crash)) => {
                    if crash {
                        drop(g);
                        me.crashed(&reason);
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

    /// Lanza el proceso y espera su saludo y su adaptador. El error dice si cuenta como caida.
    fn launch(self: &Arc<Self>) -> Result<(Arc<Proc>, AdapterInfo), (String, bool)> {
        let cfg = lock(&self.cfg).clone();
        let mut sc = if cfg.incognito { sandbox::gpu_incognito_config() } else { sandbox::gpu_config() };
        match &cfg.launch_args {
            Some(a) => {
                sc.args = a.clone();
                sc.env = vec![(child::ENV.into(), "1".into())];
                sc.env.extend(cfg.launch_env.iter().cloned());
            }
            None => {
                sc.args = vec![child::ARG.into()];
                sc.env = cfg.launch_env.clone();
            }
        }
        sc.memory_limit = MEMORY_LIMIT;
        sc.limits = child::channel_limits();
        let (process, chan) = sandbox::launch(&sc).map_err(|e| (format!("no se pudo lanzar: {e}"), false))?;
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
            .map_err(|e| (e.to_string(), true))?;
        let stall = cfg.start_stall.unwrap_or(START_STALL);
        let (start, mut last) = (Instant::now(), Instant::now());
        let mut cpu = rsm_sys::process::cpu_time(process.as_handle()).unwrap_or_default();
        let mut got = Vec::new();
        while got.len() < 2 {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(m) => {
                    got.push(m);
                    last = Instant::now();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if process.wait(Some(Duration::ZERO)).ok().flatten().is_some() {
                        break;
                    }
                    let now = rsm_sys::process::cpu_time(process.as_handle()).unwrap_or_default();
                    if now >= cpu + START_PROGRESS {
                        (cpu, last) = (now, Instant::now());
                    }
                    if last.elapsed() >= stall || start.elapsed() >= START_LIMIT {
                        break;
                    }
                }
            }
        }
        // Por que se dejo de esperar, para el registro de caidas.
        let waited = format!(
            "{} de 2 mensajes, {} ms de CPU, {} ms sin avanzar, {} ms en total",
            got.len(),
            cpu.as_millis(),
            last.elapsed().as_millis(),
            start.elapsed().as_millis()
        );
        let mut got = got.into_iter();
        let (hello, info) = (got.next().ok_or(()), got.next().ok_or(()));
        let (description, vendor, device, driver, software, dxva_h264, dxva_hevc, error) = match (hello, info) {
            (Ok(FromGpu::Hello { version }), Ok(FromGpu::Info { description, vendor, device, driver, software, dxva_h264, dxva_hevc, error }))
                if version == GPU_PROTOCOL_VERSION =>
            {
                (description, vendor, device, driver, software, dxva_h264, dxva_hevc, error)
            }
            _ => {
                let _ = process.kill();
                return Err((format!("el proceso de GPU no arranco ({waited})"), true));
            }
        };
        let refuse = |why: String| {
            let _ = process.kill();
            Err((why, false))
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
            last_pong: Mutex::new(Instant::now()),
            asked: Mutex::new(HashSet::new()),
            ready: Mutex::new(HashMap::new()),
            presented: Mutex::new(HashMap::new()),
            cv: Condvar::new(),
            videos: Mutex::new(HashMap::new()),
            gl: Mutex::new(HashMap::new()),
        });
        *lock(&slot) = Some(Arc::downgrade(&p));
        self.heartbeat(&p);
        Ok((p, AdapterInfo { description, vendor, device, driver, dxva_h264, dxva_hevc }))
    }

    fn heartbeat(self: &Arc<Self>, p: &Arc<Proc>) {
        let (me, p) = (Arc::downgrade(self), Arc::downgrade(p));
        let _ = std::thread::Builder::new().name("gpu-latido".into()).spawn(move || {
            let mut seq = 0u32;
            loop {
                std::thread::sleep(PING_INTERVAL);
                let (Some(me), Some(p)) = (me.upgrade(), p.upgrade()) else { return };
                if !p.alive() {
                    return;
                }
                if lock(&p.last_pong).elapsed() > HANG_TIMEOUT {
                    me.gone(&p, "no responde");
                    return;
                }
                seq = seq.wrapping_add(1);
                p.send(&ToGpu::Ping { seq });
            }
        });
    }

    fn on_message(self: &Arc<Self>, p: &Arc<Proc>, m: FromGpu) {
        match m {
            FromGpu::Pong { .. } => *lock(&p.last_pong) = Instant::now(),
            FromGpu::SurfaceReady { surface, handle } => {
                if !lock(&p.asked).remove(&surface) {
                    return self.gone(p, "superficie que no se pidio");
                }
                lock(&p.ready).insert(surface, handle);
                p.cv.notify_all();
                (self.waker)();
            }
            FromGpu::Presented { surface, seq } => {
                lock(&p.presented).insert(surface, seq);
                *lock(&p.last_pong) = Instant::now();
                p.cv.notify_all();
            }
            FromGpu::DeviceLost { reason } => self.gone(p, &format!("dispositivo perdido: {reason}")),
            m @ (FromGpu::VideoOpened { .. } | FromGpu::VideoFrame { .. } | FromGpu::VideoError { .. } | FromGpu::VideoDrained { .. }) => {
                let stream = match &m {
                    FromGpu::VideoOpened { stream, .. }
                    | FromGpu::VideoFrame { stream, .. }
                    | FromGpu::VideoError { stream, .. }
                    | FromGpu::VideoDrained { stream, .. } => *stream,
                    _ => return,
                };
                let sink = lock(&p.videos).get(&stream).cloned();
                // Un flujo cerrado puede tener mensajes en camino; uno que nunca existio no.
                if let Some(sink) = sink {
                    sink(m);
                }
            }
            FromGpu::GlReply { context, data } => {
                let sink = lock(&p.gl).get(&context).cloned();
                match sink {
                    Some(s) => s(context, data.0),
                    // Un contexto que el navegador nunca abrio: el proceso de GPU miente.
                    None => self.gone(p, "respuesta de WebGL de un contexto desconocido"),
                }
            }
            FromGpu::Hello { .. } | FromGpu::Info { .. } => self.gone(p, "saludo repetido"),
        }
    }

    /// El proceso murio, se colgo o se porto mal: fuera, y a contar la caida.
    pub(crate) fn gone(self: &Arc<Self>, p: &Arc<Proc>, why: &str) {
        if !self.release(p) {
            return;
        }
        {
            let mut g = lock(&self.state);
            if g.proc.as_ref().is_some_and(|q| Arc::ptr_eq(q, p)) {
                g.proc = None;
            }
        }
        self.crashed(why);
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
        let gl: Vec<(u32, GlSink)> = lock(&p.gl).drain().collect();
        let lost = rsm_webgl::gl::remote::Reply::Lost.encode();
        for (c, s) in gl {
            s(c, lost.clone());
        }
        true
    }

    fn crashed(self: &Arc<Self>, why: &str) {
        let relaunch = {
            let mut g = lock(&self.state);
            let now = Instant::now();
            g.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            g.crashes.push(now);
            if g.crash_log.len() >= 16 {
                g.crash_log.remove(0);
            }
            g.crash_log.push(why.chars().take(200).collect());
            if g.crashes.len() >= MAX_CRASHES {
                g.status = GpuStatus::Unavailable(format!("desactivada tras {MAX_CRASHES} caidas (la ultima: {why})"));
                false
            } else {
                g.status = GpuStatus::Starting;
                true
            }
        };
        self.epoch.fetch_add(1, Ordering::AcqRel);
        (self.waker)();
        if relaunch {
            self.start();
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
    /// Pide una superficie para `win`. `None` si no hay proceso de GPU.
    pub fn request(host: &GpuHost, win: &Window) -> Option<GpuPending> {
        let p = host.process()?;
        let epoch = host.epoch();
        let id = host.inner.next_surface.fetch_add(1, Ordering::AcqRel);
        let (w, h) = win.inner_size();
        lock(&p.asked).insert(id);
        if !p.send(&ToGpu::CreateSurface { surface: id, width: w.max(1), height: h.max(1) }) {
            return None;
        }
        Some(GpuPending { host: host.inner.clone(), proc: p, epoch, id, since: Instant::now() })
    }

    /// Mira, sin esperar, si ya llego la superficie, y si es asi la pone sobre `win`.
    pub fn poll(self, win: &Window) -> PendingState {
        if !self.proc.alive() || self.host.epoch.load(Ordering::Acquire) != self.epoch {
            return PendingState::Failed;
        }
        let Some(handle) = lock(&self.proc.ready).remove(&self.id) else {
            // El latido decide si esta colgado; esta ventana deja de esperar en cualquier caso.
            return if self.since.elapsed() > REPLY_TIMEOUT { PendingState::Failed } else { PendingState::Waiting(self) };
        };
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
        if lock(&self.proc.asked).remove(&self.id) {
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

    /// Hay cambios sin presentar y ya se pueden subir: conviene repintar.
    pub fn wants_redraw(&self) -> bool {
        self.behind && self.waiting.is_none_or(|(seq, at)| self.confirmed(seq) || at.elapsed() >= STALL_LIMIT)
    }

    /// Como [`Window::draw`], y compone `videos` debajo. Si una presentacion no se confirma en
    /// [`PRESENT_TIMEOUT`], sigue en la GPU y sube los cambios al confirmar (sin parpadeo); sin
    /// confirmar en [`STALL_LIMIT`], fuera.
    pub fn draw(&mut self, width: u32, height: u32, changed: &[SRect], videos: &[VideoLayer], paint: impl FnOnce(&mut [u8])) -> std::io::Result<()> {
        if !self.alive() {
            return Err(std::io::Error::other("proceso de GPU terminado"));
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
        let len = width as usize * height as usize * 4;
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
        if !self.proc.send(&ToGpu::Present { surface: self.id, seq, width, height, full, damage, videos: videos.to_vec() }) {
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
}
