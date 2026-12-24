//! El proceso de captura, del lado del navegador: se lanza cuando hay algo que leer o que abrir,
//! en otro hilo, y se le habla sin esperar en el hilo que llama, con una sola lectura de la lista
//! a la vez. Se mata al cerrar el ultimo flujo, si lleva un rato sin hacer falta, y si no
//! arranca, no contesta o no suelta a tiempo un flujo que se le manda cerrar.

use crate::Device;
use rsm_media::shared::ring_len;
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, FromCapture, MAX_CAPTUREPROC_MESSAGE, MAX_OPEN_STREAMS, ToCapture};
use rsm_sys::ipc::{AsyncChannel, Limits, SharedAccess, SharedMemory};
use rsm_sys::sandbox::{self, SandboxedProcess};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Con que arranca el proceso de captura el ejecutable del navegador (`rsm-captureproc`, que no
/// es dependencia).
const ARG: &str = "--captura";
const ENV: &str = "RSM_CAPTURA";
/// Tramas que caben en el anillo de un flujo: un segundo a 48 kHz.
const RING_FRAMES: usize = 48_000;
/// Memoria que puede usar el proceso.
const MEMORY_LIMIT: usize = 256 << 20;
/// Sin nada que hacer durante este tiempo, el proceso muere.
const IDLE: Duration = Duration::from_secs(30);
/// Tras un fallo no se lanza otro proceso hasta que pasa esto; con cada fallo seguido, el doble,
/// hasta [`MAX_DOUBLINGS`] veces. Si la lista de aparatos cambia, se puede probar ya.
const COOLDOWN: Duration = Duration::from_secs(5);
const MAX_DOUBLINGS: u32 = 6;
/// CPU del hijo que cuenta como que su arranque avanza.
const PROGRESS: Duration = Duration::from_millis(20);

/// Plazos del proceso de captura.
#[derive(Clone, Copy, Debug)]
pub struct Deadlines {
    /// El arranque (hasta el saludo) se juzga por la CPU del hijo y no por el reloj, que en un
    /// equipo cargado no dice nada: falla si pasa esto sin avanzar...
    pub start_stall: Duration,
    /// ...o si gasta esta CPU sin llegar a saludar.
    pub start_cpu: Duration,
    /// Desde que se le pide la lista o abrir un flujo, ya saludado. Un controlador colgado no
    /// gasta CPU.
    pub read: Duration,
    /// Desde que se le pide cerrar un flujo mientras quedan otros: si no lo confirma, se le mata,
    /// que es la unica forma segura de que deje de escribir.
    pub close: Duration,
}

impl Default for Deadlines {
    fn default() -> Deadlines {
        Deadlines { start_stall: Duration::from_secs(60), start_cpu: Duration::from_secs(60), read: Duration::from_secs(30), close: Duration::from_secs(5) }
    }
}

/// De donde lee el proceso de captura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Los aparatos del equipo.
    System,
    /// La lista inventada de las pruebas (solo la conoce un hijo compilado con ellas).
    Fake,
}

impl Source {
    /// Si se puede capturar de ella. De los aparatos del equipo aun no esta escrito.
    pub fn captures(self) -> bool {
        self == Source::Fake
    }
}

/// Con que se avisa de que hay algo que recoger con [`Broker::poll`]. Se llama desde otro hilo.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

enum Received {
    Message(FromCapture),
    /// El proceso ya no responde o mando algo que no se entiende.
    Gone,
}

struct Running {
    process: SandboxedProcess,
    chan: AsyncChannel,
    received: Receiver<Received>,
    greeted: bool,
    /// Mientras no saluda: la CPU que llevaba y cuando se vio avanzar por ultima vez.
    cpu: Duration,
    progressed: Instant,
}

impl Running {
    fn send(&self, message: &ToCapture) -> bool {
        self.chan.send(message.encode()).is_ok()
    }

    /// Si el arranque, que aun no ha saludado, se da por perdido.
    fn stuck(&mut self, deadlines: Deadlines) -> bool {
        let cpu = self.process.cpu_time().unwrap_or(self.cpu);
        if cpu >= self.cpu + PROGRESS {
            (self.cpu, self.progressed) = (cpu, Instant::now());
        }
        cpu >= deadlines.start_cpu || self.progressed.elapsed() >= deadlines.start_stall
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Cortar no depende de que el hijo colabore.
        let _ = self.process.kill();
    }
}

enum State {
    /// Sin proceso.
    Down,
    /// Otro hilo lo esta creando. Si se deja de esperar, el proceso muere al llegar.
    Launching(Receiver<io::Result<Running>>),
    Up(Running),
}

/// Una lectura en curso.
struct Read {
    request: u32,
    generation: u64,
    /// Cuando se le pidio al hijo; `None` mientras arranca.
    sent: Option<Instant>,
}

/// Lo que se ha leido.
#[derive(Debug)]
pub struct Reading {
    /// [`Broker::generation`] cuando se pidio.
    pub generation: u64,
    /// `None` si el proceso murio, no arranco o no contesto.
    pub devices: Option<Vec<Device>>,
}

/// Lo que le pasa a un flujo abierto con [`Broker::open`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    /// Ya esta capturando.
    Started,
    /// No se llego a abrir; `denied`: el sistema no lo permite.
    Failed { denied: bool },
    /// Dejo de capturar sin que se le pidiera (desenchufado, fallo del proceso).
    Ended,
}

struct Stream {
    memory: SharedMemory,
    device: String,
    /// Cuando se le pidio al hijo; `None` mientras arranca.
    sent: Option<Instant>,
    started: bool,
}

pub struct Broker {
    source: Source,
    /// Argumentos del hijo si no son los del ejecutable del navegador (pruebas).
    args: Option<Vec<OsString>>,
    deadlines: Deadlines,
    state: State,
    reading: Option<Read>,
    streams: HashMap<u32, Stream>,
    /// Flujos que se mando cerrar y aun no lo ha confirmado: cuando.
    closing: HashMap<u32, Instant>,
    events: Vec<(u32, StreamEvent)>,
    last_stream: u32,
    /// Lectura que no se llego a intentar: se cuenta en el siguiente [`Broker::poll`].
    refused: Option<u64>,
    /// El ultimo fallo, mientras no haya una lectura buena: (cuando, generacion).
    failure: Option<(Instant, u64)>,
    /// Fallos seguidos.
    failures: u32,
    used_at: Instant,
    requests: u32,
    /// Camaras de la fuente de prueba, y cuantas veces han cambiado.
    cameras: Option<u32>,
    simulated: u64,
    /// Pruebas: se llama en el hilo que lanza, antes de lanzar.
    #[cfg(feature = "pruebas")]
    before_launch: Option<Waker>,
}

impl Broker {
    /// `args`: con los que arranca el hijo si no es el ejecutable del navegador.
    pub fn new(source: Source, args: Option<Vec<OsString>>) -> Broker {
        Broker {
            source,
            args,
            deadlines: Deadlines::default(),
            state: State::Down,
            reading: None,
            streams: HashMap::new(),
            closing: HashMap::new(),
            events: Vec::new(),
            last_stream: 0,
            refused: None,
            failure: None,
            failures: 0,
            used_at: Instant::now(),
            requests: 0,
            cameras: None,
            simulated: 0,
            #[cfg(feature = "pruebas")]
            before_launch: None,
        }
    }

    /// Cambia cuando puede haber cambiado la lista.
    pub fn generation(&self) -> u64 {
        match self.source {
            Source::System => rsm_sys::capture::changes(),
            Source::Fake => self.simulated,
        }
    }

    /// Pruebas: cambia las camaras de la fuente inventada.
    pub fn simulate_cameras(&mut self, count: u32) {
        self.cameras = Some(count);
        self.simulated += 1;
        if let State::Up(r) = &self.state
            && !r.send(&ToCapture::SimulateCameras { count })
        {
            self.state = State::Down;
        }
    }

    /// Pruebas: otros plazos.
    #[cfg(feature = "pruebas")]
    pub fn set_deadlines(&mut self, deadlines: Deadlines) {
        self.deadlines = deadlines;
    }

    /// Pruebas: un freno para el hilo que lanza el proceso.
    #[cfg(feature = "pruebas")]
    pub fn before_launch(&mut self, hook: Waker) {
        self.before_launch = Some(hook);
    }

    /// Pide la lista, si no hay ya una lectura en curso. No espera a nada: el proceso se lanza en
    /// otro hilo y la lista llega con [`Broker::poll`].
    pub fn read(&mut self, waker: &Waker) {
        if self.reading.is_some() || self.refused.is_some() {
            return;
        }
        let generation = self.generation();
        if self.cooling(generation) {
            self.refused = Some(generation);
            waker();
            return;
        }
        self.requests = self.requests.wrapping_add(1);
        self.reading = Some(Read { request: self.requests, generation, sent: None });
        self.used_at = Instant::now();
        if self.wake_child(waker).is_err() {
            self.reading = None;
            self.refused = Some(generation);
            waker();
        }
    }

    /// Lanza el proceso si no lo hay, o le manda lo pendiente si ya saludo.
    fn wake_child(&mut self, waker: &Waker) -> io::Result<()> {
        match &self.state {
            State::Down => match self.launch(waker.clone()) {
                Ok(launching) => self.state = State::Launching(launching),
                Err(e) => {
                    self.failed(self.generation());
                    return Err(e);
                }
            },
            State::Up(_) => {
                if !self.send_pending() {
                    // El proceso se fue sin que aun se supiera: se cuenta en el siguiente sondeo.
                    waker();
                }
            }
            // Se le manda cuando salude.
            State::Launching(_) => {}
        }
        Ok(())
    }

    /// Abre el microfono `device` (identificador del sistema). No espera: lo que pase llega con
    /// [`Broker::take_stream_events`] tras un [`Broker::poll`].
    pub fn open(&mut self, device: &str, waker: &Waker) -> io::Result<u32> {
        if self.cooling(self.generation()) {
            return Err(io::Error::other("el proceso de captura acaba de fallar"));
        }
        if self.streams.len() >= MAX_OPEN_STREAMS {
            return Err(io::Error::other("demasiados flujos de captura"));
        }
        let memory = SharedMemory::create(ring_len(RING_FRAMES))?;
        self.last_stream = self.last_stream.wrapping_add(1);
        let id = self.last_stream;
        self.streams.insert(id, Stream { memory, device: device.to_string(), sent: None, started: false });
        self.used_at = Instant::now();
        if let Err(e) = self.wake_child(waker) {
            self.streams.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    /// Deja de capturar en `stream`. No depende de que el proceso colabore: al cerrar el ultimo
    /// se le mata, y si quedan otros y no lo confirma a tiempo, tambien.
    pub fn close(&mut self, stream: u32) {
        let Some(closed) = self.streams.remove(&stream) else { return };
        self.events.retain(|(id, _)| *id != stream);
        self.used_at = Instant::now();
        if self.streams.is_empty() && self.reading.is_none() {
            self.state = State::Down;
            self.closing.clear();
        } else if closed.sent.is_some()
            && let State::Up(r) = &self.state
        {
            r.send(&ToCapture::Close { stream });
            self.closing.insert(stream, Instant::now());
        }
    }

    /// Flujos abiertos o abriendose.
    pub fn streams(&self) -> usize {
        self.streams.len()
    }

    /// Pruebas: cierres sin confirmar.
    #[cfg(feature = "pruebas")]
    pub fn closing(&self) -> usize {
        self.closing.len()
    }

    /// Lo que ha pasado con los flujos desde la ultima vez.
    pub fn take_stream_events(&mut self) -> Vec<(u32, StreamEvent)> {
        std::mem::take(&mut self.events)
    }

    /// El anillo de `stream` en `process`, de solo lectura: (handle valido alli, bytes). Solo de
    /// un flujo que ya captura.
    pub fn share(&self, stream: u32, process: &SandboxedProcess) -> Option<(u64, u64)> {
        let s = self.streams.get(&stream).filter(|s| s.started)?;
        let handle = process.share(&s.memory, SharedAccess::ReadOnly).ok()?;
        Some((handle.0, s.memory.len() as u64))
    }

    /// Pruebas: el anillo de `stream` en este mismo proceso, de solo lectura, como se le daria al
    /// renderer: (handle, bytes).
    #[cfg(feature = "pruebas")]
    pub fn share_here(&self, stream: u32) -> Option<(u64, usize)> {
        let memory = &self.streams.get(&stream)?.memory;
        let handle = memory.share_with(rsm_sys::process::current_process(), SharedAccess::ReadOnly).ok()?;
        Some((handle.0, memory.len()))
    }

    /// Pruebas: otra vista de solo lectura de cada anillo abierto, que sigue valiendo cuando su
    /// flujo se cierra: asi se ve si alguien sigue escribiendo en el.
    #[cfg(feature = "pruebas")]
    pub fn watch_rings(&self) -> Vec<SharedMemory> {
        self.streams
            .values()
            .filter_map(|s| {
                let handle = s.memory.share_with(rsm_sys::process::current_process(), SharedAccess::ReadOnly).ok()?;
                SharedMemory::open_received(handle, s.memory.len(), SharedAccess::ReadOnly).ok()
            })
            .collect()
    }

    /// Si tras el ultimo fallo aun no se puede lanzar otro proceso.
    fn cooling(&self, generation: u64) -> bool {
        matches!(self.state, State::Down)
            && self
                .failure
                .is_some_and(|(at, failed)| failed == generation && at.elapsed() < COOLDOWN * (1 << self.failures.saturating_sub(1).min(MAX_DOUBLINGS)))
    }

    fn failed(&mut self, generation: u64) {
        self.failure = Some((Instant::now(), generation));
        self.failures = self.failures.saturating_add(1);
    }

    fn launch(&self, waker: Waker) -> io::Result<Receiver<io::Result<Running>>> {
        let (tx, rx) = mpsc::channel();
        let (source, args) = (self.source, self.args.clone());
        #[cfg(feature = "pruebas")]
        let hook = self.before_launch.clone();
        std::thread::Builder::new().name("rsm-captura-arranque".into()).stack_size(256 << 10).spawn(move || {
            #[cfg(feature = "pruebas")]
            if let Some(hook) = hook {
                hook();
            }
            // Sin nadie esperando, el proceso se suelta aqui, y con eso muere.
            if tx.send(launch(source, args, waker.clone())).is_ok() {
                waker();
            }
        })?;
        Ok(rx)
    }

    /// Manda lo pendiente a un proceso que ya saludo. `false` si no se pudo.
    fn send_pending(&mut self) -> bool {
        let State::Up(running) = &self.state else { return false };
        if !running.greeted {
            return true;
        }
        if let Some(read) = &mut self.reading
            && read.sent.is_none()
        {
            read.sent = Some(Instant::now());
            if !running.send(&ToCapture::Enumerate { request: read.request }) {
                return false;
            }
        }
        for (&id, stream) in self.streams.iter_mut().filter(|(_, s)| s.sent.is_none()) {
            stream.sent = Some(Instant::now());
            let Ok(handle) = running.process.share(&stream.memory, SharedAccess::ReadWrite) else { return false };
            let open = ToCapture::Open { stream: id, device: stream.device.clone(), handle: handle.0, len: stream.memory.len() as u64 };
            if !running.send(&open) {
                return false;
            }
        }
        true
    }

    /// Si hay una lectura pendiente de contestar.
    pub fn reading(&self) -> bool {
        self.reading.is_some() || self.refused.is_some()
    }

    /// Si hay un proceso de captura vivo, o arrancando.
    pub fn running(&self) -> bool {
        !matches!(self.state, State::Down)
    }

    /// Recoge lo que haya llegado del proceso (la lectura acabada se devuelve; lo de los flujos
    /// queda para [`Broker::take_stream_events`]) y lo mata si sobra, no arranca o no contesta.
    /// Hay que llamarlo de vez en cuando, ademas de al avisar el [`Waker`].
    pub fn poll(&mut self) -> Option<Reading> {
        if let Some(generation) = self.refused.take() {
            return Some(Reading { generation, devices: None });
        }
        let mut gone = false;
        if let State::Launching(launching) = &self.state {
            match launching.try_recv() {
                Ok(Ok(running)) => {
                    gone = self.cameras.is_some_and(|count| !running.send(&ToCapture::SimulateCameras { count }));
                    self.state = State::Up(running);
                }
                Err(TryRecvError::Empty) => return None,
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => gone = true,
            }
        }
        let mut devices = None;
        while !gone {
            let State::Up(r) = &mut self.state else { break };
            let Ok(received) = r.received.try_recv() else { break };
            let greeted = r.greeted;
            match received {
                Received::Message(FromCapture::Hello { version }) if !greeted && version == CAPTURE_PROTOCOL_VERSION => {
                    r.greeted = true;
                    gone = !self.send_pending();
                }
                Received::Message(message) if greeted => gone = !self.on_message(message, &mut devices),
                // Algo antes de saludar, o un canal roto: deja de ser de fiar.
                _ => gone = true,
            }
        }
        if !gone {
            gone = self.overdue(devices.is_some());
        }
        if gone {
            self.lost();
        } else if devices.is_some() {
            self.failures = 0;
            self.failure = None;
        } else {
            if self.reading.is_none() && self.streams.is_empty() && self.closing.is_empty() && self.used_at.elapsed() > IDLE {
                self.state = State::Down;
            }
            return None;
        }
        self.used_at = Instant::now();
        self.reading.take().map(|read| Reading { generation: read.generation, devices })
    }

    /// Un mensaje de un proceso que ya saludo. `false` si no toca.
    fn on_message(&mut self, message: FromCapture, devices: &mut Option<Vec<Device>>) -> bool {
        match message {
            FromCapture::Devices { request, devices: list }
                if devices.is_none() && self.reading.as_ref().is_some_and(|read| read.sent.is_some() && read.request == request) =>
            {
                *devices = Some(list);
                true
            }
            FromCapture::Started { stream } => match self.streams.get_mut(&stream) {
                Some(s) if s.sent.is_some() && !s.started => {
                    s.started = true;
                    self.events.push((stream, StreamEvent::Started));
                    true
                }
                // Se mando cerrar antes de saber que habia abierto.
                _ => self.closing.contains_key(&stream),
            },
            FromCapture::Failed { stream, denied } => {
                if self.streams.get(&stream).is_some_and(|s| s.sent.is_some() && !s.started) {
                    self.streams.remove(&stream);
                    self.events.push((stream, StreamEvent::Failed { denied }));
                    true
                } else {
                    self.closing.contains_key(&stream)
                }
            }
            FromCapture::Ended { stream } => {
                if self.streams.get(&stream).is_some_and(|s| s.started) {
                    self.streams.remove(&stream);
                    self.events.push((stream, StreamEvent::Ended));
                    true
                } else {
                    // Se cruzo con nuestro `Close`: su contestacion llega despues.
                    self.closing.contains_key(&stream)
                }
            }
            FromCapture::Closed { stream } => self.closing.remove(&stream).is_some(),
            _ => false,
        }
    }

    /// Si el proceso lleva demasiado sin hacer algo que se le pidio (o sin arrancar).
    fn overdue(&mut self, just_read: bool) -> bool {
        let deadlines = self.deadlines;
        if let State::Up(r) = &mut self.state
            && !r.greeted
        {
            return r.stuck(deadlines);
        }
        let late = |sent: Option<Instant>, limit: Duration| sent.is_some_and(|at| at.elapsed() > limit);
        (!just_read && late(self.reading.as_ref().and_then(|read| read.sent), deadlines.read))
            || self.streams.values().any(|s| !s.started && late(s.sent, deadlines.read))
            || self.closing.values().any(|&at| late(Some(at), deadlines.close))
    }

    /// El proceso se da por perdido: se mata y sus flujos acaban.
    fn lost(&mut self) {
        self.state = State::Down;
        let generation = self.reading.as_ref().map_or_else(|| self.generation(), |read| read.generation);
        self.failed(generation);
        for (id, stream) in self.streams.drain() {
            self.events.push((id, if stream.started { StreamEvent::Ended } else { StreamEvent::Failed { denied: false } }));
        }
        self.closing.clear();
    }
}

/// Crea el proceso aislado. Cuesta decenas de milisegundos, o segundos con el equipo cargado.
fn launch(source: Source, args: Option<Vec<OsString>>, waker: Waker) -> io::Result<Running> {
    let mut config = sandbox::capture_config();
    config.args = args.unwrap_or_else(|| vec![ARG.into()]);
    let source = match source {
        Source::System => "sistema",
        Source::Fake => "prueba",
    };
    config.env = vec![(ENV.into(), source.into())];
    config.memory_limit = MEMORY_LIMIT;
    config.limits =
        Limits { max_message: MAX_CAPTUREPROC_MESSAGE, max_queued_bytes: 1 << 20, write_timeout: Some(Duration::from_secs(20)), read_timeout: None };
    let (process, chan) = sandbox::launch(&config)?;
    let (tx, received) = mpsc::channel();
    let chan = chan.spawn(move |message| {
        let message = message.ok().and_then(|b| FromCapture::decode(&b).ok());
        // Sin nadie al otro lado ya no hay a quien avisar.
        if tx.send(message.map_or(Received::Gone, Received::Message)).is_ok() {
            waker();
        }
    })?;
    Ok(Running { process, chan, received, greeted: false, cpu: Duration::ZERO, progressed: Instant::now() })
}
