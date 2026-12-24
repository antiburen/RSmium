//! Sensores: que documento lee cual y cada cuanto ([`Sensing`]) y el hilo que habla con el
//! proveedor, que puede tardar. Solo se lee lo que alguien a la vista pide, y lo leido se redondea
//! aqui, antes de salir del navegador, como Chrome.

#[cfg(any(test, feature = "pruebas"))]
pub mod fake;
#[cfg(test)]
mod tests;

use rsm_protocol::devices::DeviceEvent;
use rsm_protocol::{DocumentId, PageId};
use rsm_sys::sensors::Subscription;
pub use rsm_sys::sensors::{Kind, Reading, Sensors};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

/// Lo que hay que mandar a un renderer: su proceso, su pagina, su documento y la novedad.
pub type Out = (u32, PageId, DocumentId, DeviceEvent);

pub const KINDS: [Kind; 4] = [Kind::Accelerometer, Kind::Gyroscope, Kind::AbsoluteOrientation, Kind::RelativeOrientation];

/// Como mucho 60 lecturas por segundo, como Chrome.
pub const MIN_INTERVAL_MS: u32 = 16;
const MIN_PERIOD: Duration = Duration::from_micros(16_667);
/// Lecturas pedidas a la vez, entre todos los documentos.
const MAX_READERS: usize = 1024;

/// Lo que dice el hilo de una lectura.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Said {
    /// El equipo no tiene ese sensor.
    Missing,
    Read(Reading),
}

struct Reader {
    host: u32,
    page: PageId,
    doc: DocumentId,
    kind: u8,
    /// Lo que pidio y cuando puede recibir la siguiente.
    interval: Duration,
    next: Option<Instant>,
    /// Ya se le dijo que no hay sensor.
    told_missing: bool,
}

#[derive(Default)]
struct Stream {
    /// El intervalo con el que esta abierto y cuantas veces se ha abierto.
    open: Option<u32>,
    generation: u64,
    last: Option<Said>,
}

/// Una orden al hilo: abrir (o cerrar) un sensor.
type Command = (usize, u64, Option<u32>);

#[derive(Default)]
pub struct Sensing {
    readers: Vec<Reader>,
    streams: [Stream; 4],
    worker: Option<Sender<Command>>,
    out: Vec<Out>,
}

/// El multiplo de `step` mas cercano: sin esto las lecturas identifican al aparato.
fn round(v: f64, step: f64) -> f64 {
    let r = (v / step).round() * step;
    if r.is_finite() { r } else { 0.0 }
}

/// 0,1 m/s^2, 0,1 grados por segundo y, en las orientaciones, unas decimas de grado.
fn rounded(kind: Kind, r: Reading) -> Reading {
    let step = match kind {
        Kind::Accelerometer => 0.1,
        Kind::Gyroscope => 0.1_f64.to_radians(),
        Kind::AbsoluteOrientation | Kind::RelativeOrientation => 0.001,
    };
    Reading { x: round(r.x, step), y: round(r.y, step), z: round(r.z, step), w: round(r.w, step) }
}

fn event(kind: u8, said: Said) -> DeviceEvent {
    let (available, r) = match said {
        Said::Missing => (false, Reading::default()),
        Said::Read(r) => (true, r),
    };
    DeviceEvent::Sensed { kind, available, x: r.x, y: r.y, z: r.z, w: r.w }
}

impl Sensing {
    pub fn is_empty(&self) -> bool {
        self.readers.is_empty()
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    /// El documento quiere el sensor `kind` cada `interval_ms`; 0, deja de quererlo.
    pub fn want(&mut self, host: u32, page: PageId, doc: DocumentId, kind: u8, interval_ms: u32) {
        if usize::from(kind) >= KINDS.len() {
            return;
        }
        self.readers.retain(|r| !(r.page == page && r.kind == kind));
        if interval_ms > 0 && self.readers.len() < MAX_READERS {
            let interval = Duration::from_millis(u64::from(interval_ms.max(MIN_INTERVAL_MS)));
            self.readers.push(Reader { host, page, doc, kind, interval, next: None, told_missing: false });
        }
    }

    /// Deja los que cumplan `keep`.
    pub fn retain(&mut self, keep: impl Fn(u32, PageId) -> bool) {
        self.readers.retain(|r| keep(r.host, r.page));
    }

    /// Abre lo que quiere alguien a la vista y cierra lo demas. `report` recibe, desde el hilo,
    /// el sensor, el numero de la apertura y lo que diga.
    pub fn update(&mut self, visible: &dyn Fn(PageId) -> bool, sensors: Option<&Arc<dyn Sensors>>, report: impl Fn(u8, u64, Said) + Send + Sync + 'static) {
        let Some(sensors) = sensors else { return };
        let report = Arc::new(report);
        for (index, stream) in self.streams.iter_mut().enumerate() {
            let wanted = self
                .readers
                .iter()
                .filter(|r| usize::from(r.kind) == index && visible(r.page))
                .map(|r| u32::try_from(r.interval.as_millis()).unwrap_or(u32::MAX))
                .min();
            if wanted == stream.open {
                continue;
            }
            stream.open = wanted;
            stream.generation += 1;
            stream.last = None;
            let worker = self.worker.get_or_insert_with(|| start(sensors.clone(), report.clone()));
            let _ = worker.send((index, stream.generation, wanted));
        }
        self.tell(visible, Instant::now());
    }

    /// Lo que dice el hilo del sensor `kind`, abierto por `generation` vez.
    pub fn sample(&mut self, kind: u8, generation: u64, said: Said) {
        if let Some(s) = self.streams.get_mut(usize::from(kind))
            && s.open.is_some()
            && s.generation == generation
        {
            s.last = Some(match said {
                Said::Read(r) => Said::Read(rounded(KINDS[usize::from(kind)], r)),
                Said::Missing => Said::Missing,
            });
        }
    }

    /// Manda lo ultimo a quien le toque.
    fn tell(&mut self, visible: &dyn Fn(PageId) -> bool, now: Instant) {
        for r in &mut self.readers {
            let Some(said) = self.streams[usize::from(r.kind)].last else { continue };
            if !visible(r.page) || (said == Said::Missing && r.told_missing) {
                continue;
            }
            // Nunca mas de lo pedido ni de 60 por segundo, aunque el proveedor corra mas: cada una
            // abre el turno siguiente, con medio periodo de holgura porque no es puntual.
            let period = r.interval.max(MIN_PERIOD);
            if said != Said::Missing && r.next.is_some_and(|at| now + period / 2 < at) {
                continue;
            }
            r.next = Some(r.next.map_or(now, |at| at.max(now - period / 2)) + period);
            r.told_missing = said == Said::Missing;
            self.out.push((r.host, r.page, r.doc, event(r.kind, said)));
        }
    }
}

/// El hilo de los sensores: abre y cierra segun le manden. Acaba al soltar quien manda.
fn start(sensors: Arc<dyn Sensors>, report: Arc<dyn Fn(u8, u64, Said) + Send + Sync>) -> Sender<Command> {
    let (send, commands) = channel::<Command>();
    // Sin hilo no hay lecturas.
    let _ = std::thread::Builder::new().name("rsm-sensores".into()).spawn(move || {
        let mut open: [Option<Box<dyn Subscription>>; 4] = Default::default();
        for (index, generation, interval) in commands {
            open[index] = None;
            let Some(interval) = interval else { continue };
            let kind = u8::try_from(index).unwrap_or(0);
            let on = report.clone();
            open[index] = sensors.watch(KINDS[index], interval, Box::new(move |r| on(kind, generation, Said::Read(r))));
            if open[index].is_none() {
                report(kind, generation, Said::Missing);
            }
        }
    });
    send
}
