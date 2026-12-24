//! Mandos de juego: que documentos los quieren ([`Gamepads`]) y el hilo que los lee ([`Poller`]).
//! Como en Chrome, un documento no sabe nada de ningun mando hasta que el usuario pulsa un boton
//! estando el a la vista, y solo se leen mientras alguno que los quiera este a la vista.

#[cfg(any(test, feature = "pruebas"))]
pub mod fake;
#[cfg(test)]
mod tests;

use rsm_protocol::devices::{DeviceEvent, PadState};
use rsm_protocol::{DocumentId, PageId};
pub use rsm_sys::gamepad::{Pad, Pads, SLOTS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Lo que hay en cada puesto.
pub type Snapshot = [Option<Pad>; SLOTS];

/// Lo que hay que mandar a un renderer: su proceso, su pagina, su documento y la novedad.
pub type Out = (u32, PageId, DocumentId, DeviceEvent);

/// Documentos que los quieren a la vez.
const MAX_WATCHERS: usize = 1024;
/// Vibracion mas larga, contando la espera (como Chrome).
pub const MAX_RUMBLE_MS: u32 = 5000;
/// Gatillo hundido a partir del cual cuenta como boton.
const TRIGGER_PRESSED: u8 = 30;

struct Watcher {
    host: u32,
    page: PageId,
    doc: DocumentId,
    /// Vio pulsar un boton: desde ahora se le dice lo que hay.
    exposed: bool,
    sent: Snapshot,
}

#[derive(Default)]
pub struct Gamepads {
    watchers: Vec<Watcher>,
    latest: Snapshot,
    out: Vec<Out>,
    /// El hilo que lee, mientras haga falta, y cuantas veces se ha arrancado: distingue lo que
    /// dice uno anterior.
    poller: Option<Poller>,
    generation: u64,
    /// El hilo anterior, que quiza aun este parando los motores: el siguiente lo espera.
    retired: Option<JoinHandle<()>>,
}

fn pressed(pad: &Pad) -> bool {
    pad.buttons != 0 || pad.left_trigger > TRIGGER_PRESSED || pad.right_trigger > TRIGGER_PRESSED
}

fn state(slot: usize, p: Pad) -> PadState {
    PadState {
        slot: slot as u8,
        buttons: p.buttons,
        left_trigger: p.left_trigger,
        right_trigger: p.right_trigger,
        left_x: i32::from(p.left_x),
        left_y: i32::from(p.left_y),
        right_x: i32::from(p.right_x),
        right_y: i32::from(p.right_y),
    }
}

impl Gamepads {
    pub fn is_empty(&self) -> bool {
        self.watchers.is_empty()
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    /// El documento `doc` de `page`, que puede tenerlos, los quiere.
    pub fn watch(&mut self, host: u32, page: PageId, doc: DocumentId) {
        if self.watchers.iter().any(|w| w.page == page && w.doc == doc) {
            return;
        }
        self.watchers.retain(|w| w.page != page);
        if self.watchers.len() < MAX_WATCHERS {
            self.watchers.push(Watcher { host, page, doc, exposed: false, sent: Snapshot::default() });
        }
    }

    /// Deja los documentos cuyo proceso y pagina cumplan `keep`.
    pub fn retain(&mut self, keep: impl Fn(u32, PageId) -> bool) {
        self.watchers.retain(|w| keep(w.host, w.page));
    }

    /// El documento quiere vibrar: solo si ya ve los mandos y esta a la vista.
    pub fn rumble(&mut self, page: PageId, doc: DocumentId, order: Order, visible: &dyn Fn(PageId) -> bool) {
        let may = self.watchers.iter().any(|w| w.page == page && w.doc == doc && w.exposed && visible(page));
        if let Some(poller) = self.poller.as_ref().filter(|_| may) {
            poller.rumble(page, order);
        }
    }

    /// Lo que dice el hilo de la lectura `generation`.
    pub fn sample(&mut self, generation: u64, snapshot: Snapshot) {
        if self.poller.is_some() && generation == self.generation {
            self.latest = snapshot;
        }
    }

    /// Manda a los que estan a la vista lo que les falte, y lee los mandos o deja de hacerlo.
    /// `report` recibe, desde el hilo, el numero de la lectura y lo que haya.
    pub fn update(&mut self, visible: &dyn Fn(PageId) -> bool, pads: Option<&Arc<dyn Pads>>, report: impl Fn(u64, Snapshot) + Send + 'static) {
        if !self.tell(visible) {
            if let Some(poller) = self.poller.take() {
                self.retired = poller.stop();
            }
            return;
        }
        match (&self.poller, pads) {
            (Some(poller), _) => poller.silence(visible),
            (None, Some(pads)) => {
                self.generation += 1;
                let generation = self.generation;
                let previous = self.retired.take();
                self.poller = Some(Poller::start(pads.clone(), previous, move |snapshot| report(generation, snapshot)));
            }
            (None, None) => {}
        }
    }

    /// Si se estan leyendo (pruebas y diagnostico).
    pub fn polling(&self) -> bool {
        self.poller.is_some()
    }

    /// Manda a los que estan a la vista lo que les falte. Dice si hay alguno.
    fn tell(&mut self, visible: &dyn Fn(PageId) -> bool) -> bool {
        let mut wanted = false;
        for w in &mut self.watchers {
            if !visible(w.page) {
                continue;
            }
            wanted = true;
            w.exposed |= self.latest.iter().flatten().any(pressed);
            if w.exposed && w.sent != self.latest {
                w.sent = self.latest;
                let pads = self.latest.iter().enumerate().filter_map(|(i, p)| p.map(|p| state(i, p))).collect();
                self.out.push((w.host, w.page, w.doc, DeviceEvent::Pads { pads }));
            }
        }
        // Lo leido deja de valer: un boton que se pulso entonces no es uno de ahora.
        if !wanted {
            self.latest = Snapshot::default();
        }
        wanted
    }
}

/// Una vibracion que pide un documento: a los `delay_ms`, el puesto `slot` durante `duration_ms`.
#[derive(Clone, Copy, Debug)]
pub struct Order {
    pub slot: usize,
    pub delay_ms: u32,
    pub duration_ms: u32,
    pub strong: u16,
    pub weak: u16,
}

/// Una orden de vibracion de un puesto.
#[derive(Clone, Copy)]
struct Rumble {
    owner: PageId,
    from: Instant,
    until: Instant,
    strong: u16,
    weak: u16,
}

type Motors = Arc<Mutex<[Option<Rumble>; SLOTS]>>;

/// Cada cuanto se leen los mandos conectados (como Chrome).
const TICK: Duration = Duration::from_millis(16);
/// Los puestos vacios se miran una de cada tantas veces: preguntar por ellos es lento.
const EMPTY_EVERY: u32 = 60;

/// El hilo que lee los mandos, mientras viva esto. Al soltarlo, los motores paran.
struct Poller {
    stop: Arc<AtomicBool>,
    motors: Motors,
    thread: Option<JoinHandle<()>>,
}

impl Poller {
    /// `report` recibe desde el hilo lo que hay, al empezar y cada vez que cambia. El hilo nuevo
    /// no toca los mandos hasta que `previous` acaba: asi su parada de motores no llega despues de
    /// una orden de este.
    fn start(pads: Arc<dyn Pads>, previous: Option<JoinHandle<()>>, report: impl Fn(Snapshot) + Send + 'static) -> Poller {
        let (stop, motors) = (Arc::new(AtomicBool::new(false)), Motors::default());
        let (stopped, wanted) = (stop.clone(), motors.clone());
        // Sin hilo no hay mandos, que es lo que ve quien no tiene ninguno.
        let thread = std::thread::Builder::new().name("rsm-mandos".into()).spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            run(&*pads, &report, &stopped, &wanted);
        });
        Poller { stop, motors, thread: thread.ok() }
    }

    /// Manda parar, sin esperar, y devuelve el hilo.
    fn stop(mut self) -> Option<JoinHandle<()>> {
        self.thread.take()
    }

    /// Vibra por cuenta de `owner`.
    fn rumble(&self, owner: PageId, order: Order) {
        let Order { slot, delay_ms, duration_ms, strong, weak } = order;
        let mut motors = self.motors.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(motor) = motors.get_mut(slot) else { return };
        let delay = delay_ms.min(MAX_RUMBLE_MS);
        let duration = duration_ms.min(MAX_RUMBLE_MS - delay);
        let from = Instant::now() + Duration::from_millis(u64::from(delay));
        *motor = (duration > 0).then(|| Rumble { owner, from, until: from + Duration::from_millis(u64::from(duration)), strong, weak });
    }

    /// Calla las vibraciones de las paginas que ya no se ven.
    fn silence(&self, visible: &dyn Fn(PageId) -> bool) {
        let mut motors = self.motors.lock().unwrap_or_else(PoisonError::into_inner);
        for motor in motors.iter_mut() {
            if motor.is_some_and(|r| !visible(r.owner)) {
                *motor = None;
            }
        }
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn run(pads: &dyn Pads, report: &dyn Fn(Snapshot), stop: &AtomicBool, motors: &Motors) {
    let mut now_on = Snapshot::default();
    let mut applied = [(0, 0); SLOTS];
    let mut tick = 0u32;
    while !stop.load(Ordering::Acquire) {
        let mut read = now_on;
        for (slot, pad) in read.iter_mut().enumerate() {
            if pad.is_some() || tick.is_multiple_of(EMPTY_EVERY) {
                *pad = pads.read(slot);
            }
        }
        if tick == 0 || read != now_on {
            now_on = read;
            report(read);
        }
        let wanted = *motors.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        for (slot, motor) in wanted.iter().enumerate() {
            let speed = motor.filter(|r| r.from <= now && now < r.until).map_or((0, 0), |r| (r.strong, r.weak));
            if speed != applied[slot] {
                applied[slot] = speed;
                pads.rumble(slot, speed.0, speed.1);
            }
        }
        tick = tick.wrapping_add(1);
        std::thread::sleep(TICK);
    }
    for (slot, speed) in applied.iter().enumerate() {
        if *speed != (0, 0) {
            pads.rumble(slot, 0, 0);
        }
    }
}
