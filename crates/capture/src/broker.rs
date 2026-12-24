//! El proceso de captura, del lado del navegador: se lanza cuando hay algo que leer, en otro
//! hilo, se le pregunta sin esperar en el hilo que llama, con una sola lectura a la vez, y se
//! mata en cuanto lleva un rato sin hacer falta, o si no arranca o no contesta.

use crate::Device;
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, FromCapture, MAX_CAPTUREPROC_MESSAGE, ToCapture};
use rsm_sys::ipc::{AsyncChannel, Limits};
use rsm_sys::sandbox::{self, SandboxedProcess};
use std::ffi::OsString;
use std::io;
use std::os::windows::io::AsHandle;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Con que arranca el proceso de captura el ejecutable del navegador (`rsm-captureproc`, que no
/// es dependencia).
const ARG: &str = "--captura";
const ENV: &str = "RSM_CAPTURA";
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
    /// Desde que se le pide la lista, ya saludado. Un controlador colgado no gasta CPU.
    pub read: Duration,
}

impl Default for Deadlines {
    fn default() -> Deadlines {
        Deadlines { start_stall: Duration::from_secs(15), start_cpu: Duration::from_secs(60), read: Duration::from_secs(30) }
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
        let cpu = rsm_sys::process::cpu_time(self.process.as_handle()).unwrap_or(self.cpu);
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

pub struct Broker {
    source: Source,
    /// Argumentos del hijo si no son los del ejecutable del navegador (pruebas).
    args: Option<Vec<OsString>>,
    deadlines: Deadlines,
    state: State,
    reading: Option<Read>,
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
        match &self.state {
            State::Down => match self.launch(waker.clone()) {
                Ok(launching) => self.state = State::Launching(launching),
                Err(_) => {
                    self.reading = None;
                    self.failed(generation);
                    self.refused = Some(generation);
                    waker();
                }
            },
            State::Up(_) => {
                if !self.ask() {
                    // El proceso se fue sin que aun se supiera: se cuenta en el siguiente sondeo.
                    waker();
                }
            }
            // Se le pide cuando salude.
            State::Launching(_) => {}
        }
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

    /// Manda la lectura pendiente a un proceso que ya saludo. `false` si no se pudo.
    fn ask(&mut self) -> bool {
        let State::Up(running) = &self.state else { return false };
        let Some(read) = &mut self.reading else { return true };
        if !running.greeted || read.sent.is_some() {
            return true;
        }
        read.sent = Some(Instant::now());
        running.send(&ToCapture::Enumerate { request: read.request })
    }

    /// Si hay una lectura pendiente de contestar.
    pub fn reading(&self) -> bool {
        self.reading.is_some() || self.refused.is_some()
    }

    /// Si hay un proceso de captura vivo, o arrancando.
    pub fn running(&self) -> bool {
        !matches!(self.state, State::Down)
    }

    /// Recoge la lectura que haya acabado y mata el proceso si sobra, no arranca o no contesta.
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
        while !gone && devices.is_none() {
            let State::Up(r) = &mut self.state else { break };
            let Ok(received) = r.received.try_recv() else { break };
            match received {
                Received::Message(FromCapture::Hello { version }) if !r.greeted && version == CAPTURE_PROTOCOL_VERSION => {
                    r.greeted = true;
                    gone = !self.ask();
                }
                Received::Message(FromCapture::Devices { request, devices: list })
                    if r.greeted && self.reading.as_ref().is_some_and(|read| read.sent.is_some() && read.request == request) =>
                {
                    devices = Some(list);
                }
                // Un saludo o una respuesta que no tocan, o un canal roto: deja de ser de fiar.
                _ => gone = true,
            }
        }
        if !gone && devices.is_none() {
            let deadlines = self.deadlines;
            gone = match &mut self.state {
                State::Up(r) if !r.greeted => r.stuck(deadlines),
                _ => self.reading.as_ref().and_then(|read| read.sent).is_some_and(|sent| sent.elapsed() > deadlines.read),
            };
        }
        if gone {
            self.state = State::Down;
            let generation = self.reading.as_ref().map_or_else(|| self.generation(), |read| read.generation);
            self.failed(generation);
        } else if devices.is_some() {
            self.failures = 0;
            self.failure = None;
        } else {
            if self.reading.is_none() && self.used_at.elapsed() > IDLE {
                self.state = State::Down;
            }
            return None;
        }
        self.used_at = Instant::now();
        self.reading.take().map(|read| Reading { generation: read.generation, devices })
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
