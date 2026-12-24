//! Los `AudioContext` en tiempo real: el grafo que suena, su reloj y el hilo que lo calcula.
//!
//! Hay un hilo de audio por proceso de renderizado (un proceso sirve a un solo sitio), que se crea
//! con el primer contexto y duerme sin despertares mientras no haya ninguno en marcha. Cada contexto
//! lleva dos grafos con las mismas llamadas: el de los scripts, que responde al momento y no se
//! calcula, y el [`Sound`], que recibe cada llamada en cuanto se hace ([`Live::commit`]) y la aplica
//! antes del cuanto siguiente, como Chrome: el reloj (`currentTime`, la trama que se calcula a
//! continuacion) avanza tambien dentro de una tarea, y lo que se programa respecto a el suena alli.
//! Las muestras salen por el hilo sin pasar por el de los scripts.
//!
//! Sin hilo (un `Host` sin `audio_thread`), el hilo de los scripts calcula el mismo [`Sound`] con
//! [`Sound::drive`].

use crate::audio::{LEAD, MAX_BATCH_BYTES, MAX_BATCH_CALLS, MAX_CATCH_UP, MAX_PUMP, RENDER_WORK};
use rsm_webapi_host::host::AudioStream;
use rsm_webaudio::{Graph, NodeId, QUANTUM, ScriptBlock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Lo que duerme el hilo de audio entre dos vueltas; si la vuelta tardo mas, duerme lo que tardo,
/// asi que ningun grafo le deja usar mas de medio nucleo.
const TICK: Duration = Duration::from_millis(5);
/// Con un `ScriptProcessor` esperando su respuesta se mira cada tan poco si ya llego: el calculo
/// no puede pasar de ese bloque sin ella, y un bloque de 256 tramas dura lo mismo que una vuelta.
const ANSWER_POLL: Duration = Duration::from_millis(1);
/// Vueltas entre dos cuentas de la memoria del grafo sin cambios (buses y lineas de retardo que
/// crecen al calcular).
const COUNT_EVERY: u32 = 32;
/// Paso de `outputLatency`: el de Chrome sin permiso de microfono, para no distinguir equipos mas
/// que el.
const LATENCY_STEP: f64 = 0.008;
/// Calculos medidos antes de dar una `outputLatency`, y tope de cada medida (s).
const LATENCY_SAMPLES: u32 = 10;
const MAX_LATENCY: f64 = 0.5;
/// Con un `ScriptProcessor` esperando respuesta, el calculo solo sigue sin ella cuando quedan
/// menos segundos que estos por sonar: antes seria silencio que aun se puede evitar.
pub(crate) const SCRIPT_FLOOR: f64 = 0.01;

/// Despierta al bucle de la pagina.
pub(crate) type Waker = Box<dyn Fn() + Send + Sync>;

/// Una llamada al grafo que suena, o un cambio de su reloj (con el instante en ms en que se aplica).
pub(crate) type Op = Box<dyn FnOnce(&mut Sound, f64) + Send>;

/// Las llamadas entregadas y aun sin aplicar.
#[derive(Default)]
struct Inbox {
    ops: Vec<Op>,
    /// Lo que el grafo puede crecer desde ellas, y lo que retienen.
    room: usize,
    held: usize,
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
    /// Fuentes que acabaron y cuyo `ended` no ha salido (como en Chrome, sale en cuanto se calculan).
    ended: Vec<NodeId>,
    /// Reloj del dispositivo, si la salida lo tiene: trama del grafo de lo primero que acepto, y
    /// tramas que no cupieron (no suenan, pero el grafo ya las calculo).
    device_start: Option<u64>,
    dropped: u64,
    /// Tramas sonadas segun el dispositivo en la ultima consulta, y cuando fue (ms).
    device_played: Option<u64>,
    synced_ms: f64,
    /// Adelanto medio de lo calculado sobre lo oido (s), medidas que lleva, y el que ven los
    /// scripts (`outputLatency`).
    lead: f64,
    leads: u32,
    latency: f64,
}

/// Un calculo a medias: hasta donde llega, con que trabajo empezo, donde empezo y cuanto iba por
/// delante de lo oido.
#[derive(Clone, Copy)]
struct Run {
    first: u64,
    target: u64,
    work: u64,
    ahead: u64,
    /// Desde esta trama no se calcula lo que dependa de una respuesta que falta.
    hold: u64,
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
            ended: Vec::new(),
            device_start: None,
            dropped: 0,
            device_played: None,
            synced_ms: 0.0,
            lead: 0.0,
            leads: 0,
            latency: 0.0,
        }
    }

    /// Pregunta a la salida cuanto ha sonado: con dispositivo, ese es el reloj.
    pub(crate) fn sync(&mut self, now: f64, dev: Option<&mut dyn Device>) {
        let (Some(dev), true) = (dev, self.running) else { return };
        // Antes de lo primero que acepte, no ha sonado nada del grafo.
        let start = self.device_start.unwrap_or(self.graph.current_frame());
        let rate = f64::from(self.graph.sample_rate());
        self.device_played =
            dev.position().filter(|p| p.is_finite() && *p >= 0.0).map(|p| start.saturating_add((p * rate) as u64).saturating_add(self.dropped));
        self.synced_ms = now;
    }

    /// La trama que se oye y hace cuantos ms era esa (`getOutputTimestamp`).
    pub(crate) fn stamp(&self, now_ms: f64) -> (u64, f64) {
        let age = if self.running && self.device_played.is_some() { (now_ms - self.synced_ms).max(0.0) } else { 0.0 };
        (self.played(now_ms).min(self.graph.current_frame()), age)
    }

    /// `outputLatency`, en s.
    pub(crate) fn latency(&self) -> f64 {
        self.latency
    }

    /// Anota lo que iba por delante antes y despues de un calculo (la media es lo que un script
    /// ve entre `currentTime` y lo que oye). Sin nada por delante es un arranque o un hueco.
    fn measure(&mut self, ahead: u64, now: f64) {
        if ahead == 0 {
            return;
        }
        let after = self.graph.current_frame().saturating_sub(self.played(now));
        let sample = ((ahead + after) as f64 / 2.0 / f64::from(self.graph.sample_rate())).min(MAX_LATENCY);
        self.leads = self.leads.saturating_add(1);
        self.lead += (sample - self.lead) / f64::from(self.leads.min(20));
        // Con holgura, para que no salte entre dos pasos.
        if self.leads >= LATENCY_SAMPLES && (self.lead - self.latency).abs() > 0.75 * LATENCY_STEP {
            self.latency = (self.lead / LATENCY_STEP).round() * LATENCY_STEP;
        }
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
        let played = self.played(now);
        let target = (played + (LEAD * rate) as u64).min(first + (MAX_PUMP * rate) as u64);
        self.scratch.clear();
        let hold = played.saturating_add((SCRIPT_FLOOR * rate) as u64);
        Some(Run { first, target, work: self.graph.work(), ahead: first.saturating_sub(played), hold })
    }

    /// Un cuanto del calculo `run`; falso cuando ya no quedan.
    fn quantum(&mut self, run: Run, keep: bool) -> bool {
        if !self.running || self.graph.current_frame() >= run.target || self.graph.work() - run.work >= RENDER_WORK {
            return false;
        }
        if self.graph.current_frame() >= run.hold && self.graph.awaits_script() {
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
        self.ended.extend(self.graph.take_ended());
        true
    }

    /// Entrega lo calculado desde `begin`.
    fn finish(&mut self, run: Run, now: f64, dev: Option<&mut dyn Device>) {
        self.measure(run.ahead, now);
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
            self.finish(run, now, dev.as_mut().map(|d| &mut **d as &mut dyn Device));
        }
    }

    /// Las fuentes que acabaron desde la consulta anterior.
    pub(crate) fn due(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.ended)
    }
}

/// Un contexto en tiempo real visto por los dos hilos.
pub(crate) struct Live {
    sound: Mutex<Sound>,
    /// Llamadas entregadas que aun no se aplicaron, en orden.
    inbox: Mutex<Inbox>,
    pending: AtomicBool,
    /// Trama que se calcula a continuacion (`currentTime`): se lee sin tomar el grafo, para que un
    /// script que mira el reloj sin parar no frene al hilo.
    frame: AtomicU64,
    /// Memoria propia del grafo que suena, en la ultima cuenta.
    bytes: AtomicUsize,
    /// El contexto se cerro o su documento ya no esta.
    dead: AtomicBool,
    ticks: AtomicUsize,
    /// La vuelta acabo a falta de la respuesta de un `ScriptProcessor`.
    awaiting: AtomicBool,
    /// Hay bloques de `ScriptProcessor` sin recoger, y como avisar a la pagina.
    waiting: AtomicBool,
    waker: OnceLock<Waker>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    pub(crate) fn new(rate: f32, channels: u32) -> Arc<Live> {
        Arc::new(Live {
            sound: Mutex::new(Sound::new(rate, channels)),
            inbox: Mutex::new(Inbox::default()),
            pending: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            awaiting: AtomicBool::new(false),
            waker: OnceLock::new(),
            frame: AtomicU64::new(0),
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
        let Inbox { ops, room, .. } = std::mem::take(&mut *lock(&self.inbox));
        // Ya se admitieron en el grafo de los scripts: aqui entran todas.
        s.graph.set_headroom(usize::MAX);
        for op in ops {
            op(s, now);
        }
        s.graph.set_headroom(room);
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

    /// Entrega llamadas, que retienen `held` bytes: se aplican juntas, antes del cuanto
    /// siguiente. Cierto si ya se juntan demasiadas sin aplicar.
    pub(crate) fn commit(&self, ops: Vec<Op>, room: usize, held: usize) -> bool {
        let mut inbox = lock(&self.inbox);
        inbox.ops.extend(ops);
        inbox.room = room;
        inbox.held = inbox.held.saturating_add(held);
        self.pending.store(true, Ordering::Release);
        inbox.ops.len() >= MAX_BATCH_CALLS || inbox.held >= MAX_BATCH_BYTES
    }

    pub(crate) fn set_waker(&self, waker: impl FnOnce() -> Option<Waker>) {
        if self.waker.get().is_none()
            && let Some(w) = waker()
        {
            let _ = self.waker.set(w);
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    /// Se esperaba una respuesta y hay algo entregado.
    fn answered(&self) -> bool {
        self.awaiting.load(Ordering::Acquire) && self.pending.load(Ordering::Acquire)
    }

    /// El bloque lleno mas antiguo.
    pub(crate) fn take_block(&self, now: f64) -> Option<ScriptBlock> {
        let mut s = self.sound(now);
        let b = s.graph.take_script_block();
        // Con el grafo tomado: el hilo de audio pone la bandera tambien asi.
        if !s.graph.has_script_blocks() {
            self.waiting.store(false, Ordering::Release);
        }
        b
    }

    fn blocks_ready(&self, s: &Sound) {
        if s.graph.has_script_blocks()
            && !self.waiting.swap(true, Ordering::AcqRel)
            && let Some(wake) = self.waker.get()
        {
            wake();
        }
    }

    /// La trama que se calcula a continuacion.
    pub(crate) fn frame(&self) -> u64 {
        self.frame.load(Ordering::Acquire)
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Publica el reloj y cuenta de nuevo la memoria (tras calcular sin hilo).
    pub(crate) fn recount(&self, s: &mut Sound) {
        self.frame.store(s.graph.current_frame(), Ordering::Release);
        self.count(s);
        self.blocks_ready(s);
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
            s.sync(clock_ms(), stream.as_mut().map(|d| d as &mut dyn Device));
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
            self.frame.store(s.graph.current_frame(), Ordering::Release);
            self.blocks_ready(&s);
        }
        let mut s = lock(&self.sound);
        self.awaiting.store(s.graph.awaits_script(), Ordering::Release);
        let mut stream = s.stream.take();
        s.finish(run, clock_ms(), stream.as_mut().map(|d| d as &mut dyn Device));
        s.stream = stream;
        if (self.ticks.fetch_add(1, Ordering::Relaxed) as u32).is_multiple_of(COUNT_EVERY) {
            self.count(&mut s);
        }
        true
    }
}

/// Duerme entre dos vueltas: al menos lo que tardo la anterior (`worked`) y hasta `TICK`, salvo
/// que antes llegue una respuesta que se esperaba.
fn rest(alive: &[Arc<Live>], worked: Duration) {
    if !alive.iter().any(|l| l.awaiting.load(Ordering::Acquire)) {
        return std::thread::sleep(TICK.max(worked));
    }
    let start = Instant::now();
    std::thread::sleep(worked);
    while start.elapsed() < TICK && !alive.iter().any(|l| l.answered()) {
        std::thread::sleep(ANSWER_POLL);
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
        // `unpark` antes de dormir no se pierde: la vuelta siguiente lo ve.
        if busy {
            rest(&alive, start.elapsed())
        } else {
            std::thread::park()
        }
        drop(alive);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_webaudio::NodeKind;

    /// Con un `ScriptProcessor` sin responder el calculo no pasa del bloque que necesita la
    /// respuesta mientras quede audio por sonar; sin audio, sigue.
    #[test]
    fn a_script_block_is_waited_for_while_there_is_audio_left() {
        let live = Live::new(48_000.0, 1);
        let mut s = live.sound(0.0);
        s.graph.set_headroom(1 << 20);
        let sp = s.graph.create(NodeKind::ScriptProcessor { size: 256, inputs: 1, outputs: 1 }).unwrap();
        assert!(s.graph.connect(sp, 0, Graph::DESTINATION, 0));
        s.start(0.0);
        s.drive(0.0, None);
        // Los 10 ms primeros salen ya; el bloque 2 no se completa sin la respuesta del 1.
        assert_eq!(s.graph.current_frame(), 640);
        s.drive(0.0, None);
        assert_eq!(s.graph.current_frame(), 640);
        while let Some(b) = s.graph.take_script_block() {
            s.graph.script_output(b.node, b.input);
        }
        s.drive(0.0, None);
        assert_eq!(s.graph.current_frame(), 896);
        // A los 20 ms ya no queda audio por sonar.
        s.drive(20.0, None);
        assert!(s.graph.current_frame() >= 960 + 480, "{}", s.graph.current_frame());
    }

    /// Lo entregado entra antes del cuanto siguiente, en orden, y el reloj es la trama calculada.
    #[test]
    fn calls_apply_in_order_before_the_next_quantum() {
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
        assert!(!live.commit(ops, 1 << 20, 0));
        let mut s = live.sound(0.0);
        s.drive(0.0, None);
        live.recount(&mut s);
        assert_eq!(live.frame(), s.graph.current_frame());
        assert_eq!(s.graph.node_count(), 3);
        assert_eq!(s.graph.current_frame(), ((LEAD * 48_000.0) as u64).next_multiple_of(QUANTUM as u64));
        drop(s);
        assert!(live.bytes() > 0);
        assert!(live.commit(Vec::new(), 0, MAX_BATCH_BYTES));
    }
}
