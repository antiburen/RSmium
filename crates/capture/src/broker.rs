//! El proceso de captura, del lado del navegador: se lanza cuando hay algo que leer, se le
//! pregunta sin esperar en el hilo que llama, con una sola lectura a la vez, y se mata en cuanto
//! lleva un rato sin hacer falta, o si no contesta.

use crate::Device;
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, FromCapture, MAX_CAPTUREPROC_MESSAGE, ToCapture};
use rsm_sys::ipc::{AsyncChannel, Limits};
use rsm_sys::sandbox::{self, SandboxedProcess};
use std::ffi::OsString;
use std::io;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Con que arranca el proceso de captura el ejecutable del navegador (`rsm-captureproc`, que no
/// es dependencia).
const ARG: &str = "--captura";
const ENV: &str = "RSM_CAPTURA";
/// Memoria que puede usar el proceso.
const MEMORY_LIMIT: usize = 256 << 20;
/// Un controlador que tarda mas que esto en dar la lista se da por colgado.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Sin nada que hacer durante este tiempo, el proceso muere.
const IDLE: Duration = Duration::from_secs(30);
/// Tras un fallo no se lanza otro proceso hasta que pasa esto.
const COOLDOWN: Duration = Duration::from_secs(5);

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
}

impl Drop for Running {
    fn drop(&mut self) {
        // Cortar no depende de que el hijo colabore.
        let _ = self.process.kill();
    }
}

/// Una lectura en curso.
struct Read {
    request: u32,
    generation: u64,
    started: Instant,
}

/// Lo que se ha leido.
#[derive(Debug)]
pub struct Reading {
    /// [`Broker::generation`] cuando se pidio.
    pub generation: u64,
    /// `None` si el proceso murio, no contesto o no se pudo lanzar.
    pub devices: Option<Vec<Device>>,
}

pub struct Broker {
    source: Source,
    /// Argumentos del hijo si no son los del ejecutable del navegador (pruebas).
    args: Option<Vec<OsString>>,
    running: Option<Running>,
    reading: Option<Read>,
    /// Lectura que no llego a salir: se cuenta en el siguiente [`Broker::poll`].
    failed: Option<u64>,
    failed_at: Option<Instant>,
    used_at: Instant,
    requests: u32,
    /// Camaras de la fuente de prueba, y cuantas veces han cambiado.
    cameras: Option<u32>,
    simulated: u64,
}

impl Broker {
    /// `args`: con los que arranca el hijo si no es el ejecutable del navegador.
    pub fn new(source: Source, args: Option<Vec<OsString>>) -> Broker {
        Broker { source, args, running: None, reading: None, failed: None, failed_at: None, used_at: Instant::now(), requests: 0, cameras: None, simulated: 0 }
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
        if let Some(r) = &self.running
            && r.chan.send(ToCapture::SimulateCameras { count }.encode()).is_err()
        {
            self.running = None;
        }
    }

    /// Pide la lista, si no hay ya una lectura en curso. No espera: llega con [`Broker::poll`].
    pub fn read(&mut self, waker: &Waker) {
        if self.reading.is_some() || self.failed.is_some() {
            return;
        }
        let generation = self.generation();
        let cooling = self.failed_at.is_some_and(|at| at.elapsed() < COOLDOWN);
        if cooling || self.send_read(generation, waker).is_err() {
            self.running = None;
            self.failed = Some(generation);
            if !cooling {
                self.failed_at = Some(Instant::now());
            }
            waker();
        }
    }

    fn send_read(&mut self, generation: u64, waker: &Waker) -> io::Result<()> {
        if self.running.is_none() {
            let running = launch(self.source, self.args.as_deref(), waker.clone())?;
            if let Some(count) = self.cameras {
                running.chan.send(ToCapture::SimulateCameras { count }.encode()).map_err(|e| io::Error::other(e.to_string()))?;
            }
            self.running = Some(running);
        }
        let Some(running) = &self.running else { return Err(io::Error::other("sin proceso de captura")) };
        self.requests = self.requests.wrapping_add(1);
        let request = self.requests;
        running.chan.send(ToCapture::Enumerate { request }.encode()).map_err(|e| io::Error::other(e.to_string()))?;
        self.reading = Some(Read { request, generation, started: Instant::now() });
        self.used_at = Instant::now();
        Ok(())
    }

    /// Si hay una lectura pendiente de contestar.
    pub fn reading(&self) -> bool {
        self.reading.is_some() || self.failed.is_some()
    }

    /// Si hay un proceso de captura vivo.
    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Recoge la lectura que haya acabado y mata el proceso si sobra o no contesta. Hay que
    /// llamarlo de vez en cuando, ademas de al avisar el [`Waker`].
    pub fn poll(&mut self) -> Option<Reading> {
        if let Some(generation) = self.failed.take() {
            return Some(Reading { generation, devices: None });
        }
        let mut devices = None;
        let mut gone = false;
        while let Some(r) = &mut self.running {
            let Ok(received) = r.received.try_recv() else { break };
            match received {
                Received::Message(FromCapture::Hello { version }) if !r.greeted && version == CAPTURE_PROTOCOL_VERSION => r.greeted = true,
                Received::Message(FromCapture::Devices { request, devices: list })
                    if r.greeted && self.reading.as_ref().is_some_and(|read| read.request == request) =>
                {
                    devices = Some(list);
                    break;
                }
                // Un saludo o una respuesta que no tocan, o un canal roto: deja de ser de fiar.
                _ => {
                    gone = true;
                    break;
                }
            }
        }
        gone |= self.reading.as_ref().is_some_and(|read| devices.is_none() && read.started.elapsed() > READ_TIMEOUT);
        if gone {
            self.running = None;
            self.failed_at = Some(Instant::now());
        }
        if devices.is_none() && !gone {
            if self.reading.is_none() && self.used_at.elapsed() > IDLE {
                self.running = None;
            }
            return None;
        }
        self.used_at = Instant::now();
        self.reading.take().map(|read| Reading { generation: read.generation, devices })
    }
}

fn launch(source: Source, args: Option<&[OsString]>, waker: Waker) -> io::Result<Running> {
    let mut config = sandbox::capture_config();
    config.args = args.map_or_else(|| vec![ARG.into()], <[OsString]>::to_vec);
    let source = match source {
        Source::System => "sistema",
        Source::Fake => "prueba",
    };
    config.env = vec![(ENV.into(), source.into())];
    config.memory_limit = MEMORY_LIMIT;
    config.limits =
        Limits { max_message: MAX_CAPTUREPROC_MESSAGE, max_queued_bytes: 1 << 20, write_timeout: Some(Duration::from_secs(20)), read_timeout: None };
    let (process, chan) = sandbox::launch(&config)?;
    let (tx, received): (Sender<Received>, _) = mpsc::channel();
    let chan = chan.spawn(move |message| {
        let message = message.ok().and_then(|b| FromCapture::decode(&b).ok());
        // Sin nadie al otro lado ya no hay a quien avisar.
        if tx.send(message.map_or(Received::Gone, Received::Message)).is_ok() {
            waker();
        }
    })?;
    Ok(Running { process, chan, received, greeted: false })
}
