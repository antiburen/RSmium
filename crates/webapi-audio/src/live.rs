//! Los `AudioContext` en tiempo real: el grafo que suena, su reloj y el hilo que lo calcula.
//!
//! Hay un hilo de audio por proceso de renderizado (un proceso sirve a un solo sitio), que se crea
//! con el primer contexto y duerme sin despertares mientras no haya ninguno en marcha. Cada contexto
//! lleva dos grafos con las mismas llamadas: el de los scripts, que responde al momento y no se
//! calcula, y el [`Sound`], que recibe las llamadas en orden y agrupadas por tarea ([`Live::commit`])
//! y las aplica entre dos cuantos. Las muestras salen por el hilo sin pasar por el de los scripts.
//!
//! Sin hilo (un `Host` sin `audio_thread`), el hilo de los scripts calcula el mismo [`Sound`] con
//! [`Sound::drive`].

use crate::audio::{LEAD, MAX_CATCH_UP, MAX_PUMP, RENDER_WORK};
use rsm_webapi_host::host::AudioStream;
use rsm_webaudio::{Graph, NodeId, QUANTUM};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Lo que duerme el hilo de audio entre dos vueltas; si la vuelta tardo mas, duerme lo que tardo,
/// asi que ningun grafo le deja usar mas de medio nucleo.
const TICK: Duration = Duration::from_millis(5);
/// Vueltas entre dos cuentas de la memoria del grafo sin cambios (buses y lineas de retardo que
/// crecen al calcular).
const COUNT_EVERY: u32 = 32;

/// Una llamada al grafo que suena, o un cambio de su reloj (con el instante en ms en que se aplica).
pub(crate) type Op = Box<dyn FnOnce(&mut Sound, f64) + Send>;

/// Las llamadas de una tarea, y lo que el grafo puede crecer desde ellas.
struct Batch {
    ops: Vec<Op>,
    room: usize,
}

/// A donde van las muestras de un calculo.
pub(crate) trait Device {
    fn write(&mut self, samples: &[f32]) -> usize;
    fn position(&mut self) -> Option<f64>;
}

impl Device for Box<dyn AudioStream> {
    fn write(&mut self, samples: &[f32]) -> usize {
        (**self).write(samples)
    }
    fn position(&mut self) -> Option<f64> {
        (**self).position()
    }
}

/// El reloj del hilo de audio, en ms.
pub(crate) fn clock_ms() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64() * 1000.0
}

/// El grafo que suena de un contexto y su reloj.
pub(crate) struct Sound {
    pub graph: Graph,
    channels: usize,
    /// Salida para el hilo de audio (sin ella, o sin hilo, las muestras se descartan).
    pub stream: Option<Box<dyn AudioStream>>,
    running: bool,
    /// Reloj (ms) y tramas reproducidas en la ultima reanudacion.
    base_ms: f64,
    base_frames: u64,
    scratch: Vec<f32>,
    /// Fuentes que acabaron, con la trama del calculo en que acabaron: `ended` sale cuando el reloj
    /// llega alli (lo calculado por delante aun no ha sonado).
    ended: Vec<(u64, NodeId)>,
    /// Reloj del dispositivo, si la salida lo tiene: trama del grafo de lo primero que acepto, y
    /// tramas que no cupieron (no suenan, pero el grafo ya las calculo).
    device_start: Option<u64>,
    dropped: u64,
    /// Tramas sonadas segun el dispositivo en la ultima consulta.
    device_played: Option<u64>,
}

/// Un calculo a medias: hasta donde llega, con que trabajo empezo y donde empezo.
#[derive(Clone, Copy)]
struct Run {
    first: u64,
    target: u64,
    work: u64,
}

impl Sound {
    pub(crate) fn new(rate: f32, channels: u32) -> Sound {
        let mut graph = Graph::new(rate, channels);
        // Solo crece con el margen que llega con las llamadas.
        graph.set_headroom(0);
        let channels = channels as usize;
        Sound {
            graph,
            channels,
            stream: None,
            running: false,
            base_ms: 0.0,
            base_frames: 0,
            scratch: Vec::new(),
            ended: Vec::with_capacity(64),
            device_start: None,
            dropped: 0,
            device_played: None,
        }
    }

    /// Pregunta a la salida cuanto ha sonado: con dispositivo, ese es el reloj.
    pub(crate) fn sync(&mut self, dev: Option<&mut dyn Device>) {
        let (Some(dev), true) = (dev, self.running) else { return };
        // Antes de lo primero que acepte, no ha sonado nada del grafo.
        let start = self.device_start.unwrap_or(self.graph.current_frame());
        let rate = f64::from(self.graph.sample_rate());
        self.device_played =
            dev.position().filter(|p| p.is_finite() && *p >= 0.0).map(|p| start.saturating_add((p * rate) as u64).saturating_add(self.dropped));
    }

    /// Tramas que ya deberian haber sonado.
    pub(crate) fn played(&self, now_ms: f64) -> u64 {
        if !self.running {
            return self.base_frames;
        }
        if let Some(d) = self.device_played {
            return d;
        }
        let elapsed = ((now_ms - self.base_ms).max(0.0) / 1000.0 * f64::from(self.graph.sample_rate())) as u64;
        self.base_frames.saturating_add(elapsed)
    }

    /// `resume()`: el reloj corre desde `now`.
    pub(crate) fn start(&mut self, now: f64) {
        (self.running, self.base_ms, self.base_frames) = (true, now, self.graph.current_frame());
        self.device_played = None;
    }

    /// `suspend()`: el reloj se queda donde va.
    pub(crate) fn stop(&mut self, now: f64) {
        if self.running {
            self.base_frames = self.played(now).min(self.graph.current_frame());
            self.running = false;
        }
    }

    /// Empieza un calculo hasta `LEAD` por delante del reloj (`None` si esta parado).
    fn begin(&mut self, now: f64) -> Option<Run> {
        if !self.running {
            return None;
        }
        let rate = f64::from(self.graph.sample_rate());
        if self.device_played.is_none() && self.played(now) > self.graph.current_frame() + (MAX_CATCH_UP * rate) as u64 {
            (self.base_ms, self.base_frames) = (now, self.graph.current_frame());
        }
        let first = self.graph.current_frame();
        let target = (self.played(now) + (LEAD * rate) as u64).min(first + (MAX_PUMP * rate) as u64);
        self.scratch.clear();
        Some(Run { first, target, work: self.graph.work() })
    }

    /// Un cuanto del calculo `run`; falso cuando ya no quedan.
    fn quantum(&mut self, run: Run, keep: bool) -> bool {
        if !self.running || self.graph.current_frame() >= run.target || self.graph.work() - run.work >= RENDER_WORK {
            return false;
        }
        let q = self.graph.render_quantum();
        if keep {
            for i in 0..QUANTUM {
                for k in 0..self.channels {
                    self.scratch.push(q.get(k).and_then(|x| x.get(i)).copied().unwrap_or(0.0));
                }
            }
        }
        let at = self.graph.current_frame();
        self.ended.extend(self.graph.take_ended().into_iter().map(|id| (at, id)));
        true
    }

    /// Entrega lo calculado desde `begin`.
    fn finish(&mut self, run: Run, dev: Option<&mut dyn Device>) {
        if let Some(dev) = dev
            && !self.scratch.is_empty()
        {
            let frames = self.scratch.len() / self.channels.max(1);
            let taken = dev.write(&self.scratch).min(frames);
            self.device_start.get_or_insert(run.first);
            self.dropped += (frames - taken) as u64;
        }
    }

    /// Calcula y entrega de una vez (sin hilo de audio).
    pub(crate) fn drive(&mut self, now: f64, mut dev: Option<&mut dyn Device>) {
        if let Some(run) = self.begin(now) {
            while self.quantum(run, dev.is_some()) {}
            self.finish(run, dev.as_mut().map(|d| &mut **d as &mut dyn Device));
        }
    }

    /// Las fuentes cuyo final ya alcanzo el reloj.
    pub(crate) fn due(&mut self, now: f64) -> Vec<NodeId> {
        let played = self.played(now);
        let mut due = Vec::new();
        self.ended.retain(|&(at, id)| {
            let ready = at <= played;
            if ready {
                due.push(id);
            }
            !ready
        });
        due
    }
}

/// Un contexto en tiempo real visto por los dos hilos.
pub(crate) struct Live {
    sound: Mutex<Sound>,
    /// Llamadas de tareas ya terminadas que aun no se aplicaron, en orden.
    inbox: Mutex<Vec<Batch>>,
    pending: AtomicBool,
    /// Memoria propia del grafo que suena, en la ultima cuenta.
    bytes: AtomicUsize,
    /// El contexto se cerro o su documento ya no esta.
    dead: AtomicBool,
    ticks: AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    pub(crate) fn new(rate: f32, channels: u32) -> Arc<Live> {
        Arc::new(Live {
            sound: Mutex::new(Sound::new(rate, channels)),
            inbox: Mutex::new(Vec::new()),
            pending: AtomicBool::new(false),
            bytes: AtomicUsize::new(0),
            dead: AtomicBool::new(false),
            ticks: AtomicUsize::new(0),
        })
    }

    /// Aplica lo entregado y aun no aplicado.
    fn apply(&self, s: &mut Sound, now: f64) {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return;
        }
        let batches = std::mem::take(&mut *lock(&self.inbox));
        for b in batches {
            // Ya se admitieron en el grafo de los scripts: aqui entran todas.
            s.graph.set_headroom(usize::MAX);
            for op in b.ops {
                op(s, now);
            }
            s.graph.set_headroom(b.room);
        }
        self.count(s);
    }

    fn count(&self, s: &mut Sound) {
        self.bytes.store(s.graph.own_bytes(), Ordering::Relaxed);
    }

    /// El grafo que suena, con todo lo entregado ya aplicado.
    pub(crate) fn sound(&self, now: f64) -> MutexGuard<'_, Sound> {
        let mut s = lock(&self.sound);
        self.apply(&mut s, now);
        s
    }

    /// Entrega las llamadas de una tarea: se aplican juntas, entre dos cuantos.
    pub(crate) fn commit(&self, ops: Vec<Op>, room: usize) {
        lock(&self.inbox).push(Batch { ops, room });
        self.pending.store(true, Ordering::Release);
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Cuenta de nuevo la memoria (tras calcular sin hilo).
    pub(crate) fn recount(&self, s: &mut Sound) {
        self.count(s);
    }

    pub(crate) fn kill(&self) {
        self.dead.store(true, Ordering::Release);
    }

    /// Una vuelta del hilo de audio: falso si no hay que volver a despertar por este contexto.
    fn tick(&self) -> bool {
        let run = {
            let mut s = self.sound(clock_ms());
            if s.stream.as_ref().is_some_and(|x| x.closed()) {
                self.kill();
                return false;
            }
            let s = &mut *s;
            if !s.running {
                return false;
            }
            let mut stream = s.stream.take();
            s.sync(stream.as_mut().map(|d| d as &mut dyn Device));
            s.stream = stream;
            s.begin(clock_ms())
        };
        let Some(run) = run else { return false };
        // Un cuanto por cada vez que se toma el grafo: los scripts leen de el entre dos.
        loop {
            let mut s = self.sound(clock_ms());
            let keep = s.stream.is_some();
            if self.dead.load(Ordering::Acquire) || !s.quantum(run, keep) {
                break;
            }
        }
        let mut s = lock(&self.sound);
        let mut stream = s.stream.take();
        s.finish(run, stream.as_mut().map(|d| d as &mut dyn Device));
        s.stream = stream;
        if (self.ticks.fetch_add(1, Ordering::Relaxed) as u32).is_multiple_of(COUNT_EVERY) {
            self.count(&mut s);
        }
        true
    }
}

/// El hilo de audio del proceso.
struct Mixer {
    lives: Arc<Mutex<Vec<Weak<Live>>>>,
    thread: std::thread::Thread,
}

static MIXER: OnceLock<Option<Mixer>> = OnceLock::new();

/// El hilo, creado la primera vez; `setup` es lo primero que ejecuta.
fn mixer(setup: fn()) -> Option<&'static Mixer> {
    MIXER
        .get_or_init(|| {
            let lives = Arc::new(Mutex::new(Vec::new()));
            let theirs = lives.clone();
            let thread = std::thread::Builder::new().name("rsm-audio".into());
            let t = thread.spawn(move || {
                setup();
                run(&theirs)
            });
            let t = t.ok()?;
            Some(Mixer { lives, thread: t.thread().clone() })
        })
        .as_ref()
}

/// Pone el contexto al cuidado del hilo de audio; falso si no se pudo crear el hilo.
pub(crate) fn attach(live: &Arc<Live>, setup: fn()) -> bool {
    let Some(m) = mixer(setup) else { return false };
    lock(&m.lives).push(Arc::downgrade(live));
    true
}

/// Despierta al hilo de audio: hay algo entregado.
pub(crate) fn wake() {
    if let Some(Some(m)) = MIXER.get() {
        m.thread.unpark();
    }
}

fn run(lives: &Mutex<Vec<Weak<Live>>>) {
    loop {
        let alive: Vec<Arc<Live>> = {
            let mut l = lock(lives);
            l.retain(|w| w.upgrade().is_some_and(|x| !x.dead.load(Ordering::Acquire)));
            l.iter().filter_map(Weak::upgrade).collect()
        };
        let start = Instant::now();
        let mut busy = false;
        for live in &alive {
            busy |= live.tick();
        }
        drop(alive);
        // `unpark` antes de dormir no se pierde: la vuelta siguiente lo ve.
        if busy { std::thread::sleep(TICK.max(start.elapsed())) } else { std::thread::park() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_webaudio::NodeKind;

    /// Las llamadas de una tarea entran juntas, entre dos cuantos, y en orden.
    #[test]
    fn a_batch_applies_as_a_whole() {
        let live = Live::new(48_000.0, 1);
        let ops: Vec<Op> = vec![
            Box::new(|s, _| {
                s.graph.create(NodeKind::ConstantSource);
            }),
            Box::new(|s, _| {
                s.graph.connect(2, 0, Graph::DESTINATION, 0);
            }),
            Box::new(|s, _| s.graph.start(2, 0.0, 0.0, None)),
            Box::new(|s, now| s.start(now)),
        ];
        live.commit(ops, 1 << 20);
        let mut s = live.sound(0.0);
        s.drive(0.0, None);
        assert_eq!(s.graph.node_count(), 3);
        assert_eq!(s.graph.current_frame(), ((LEAD * 48_000.0) as u64).next_multiple_of(QUANTUM as u64));
        drop(s);
        assert!(live.bytes() > 0);
    }
}
