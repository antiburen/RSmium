//! Cache Storage del navegador: un motor `rsm_cache` por perfil (el normal, en disco y sellado con
//! DPAPI con su propia entropia; el de incognito, solo en memoria y con un tope) y la corriente de
//! cada documento o worker de los renderers.
//!
//! Cada motor vive en su propio hilo: sellar y escribir un cuerpo de 128 MiB, buscar o borrar datos
//! nunca detiene al broker (el hilo de la interfaz). Las peticiones le llegan en orden por un canal
//! y las atiende de una en una, asi que una lectura siempre ve las escrituras pedidas antes. Las
//! respuestas (y las violaciones, que expulsan al renderer) vuelven por otro canal y despiertan al
//! broker, que recoge como mucho [`MAX_DRAIN`] bytes por vuelta. Los bytes de cada respuesta
//! cuentan hasta que se entrega al renderer (se suelta su [`Credit`]): con [`MAX_HOST_OUT`] sin
//! entregar no se atiende mas a ese renderer, y con [`MAX_OUT`] entre todos solo a los que no
//! tienen nada pendiente (contrapresion: uno que no lee no hace crecer al navegador ni deja sin
//! servicio a los demas).
//!
//! Los limites de lo que manda un renderer (bytes a medias, corrientes y llamadas sin respuesta)
//! son del proceso, no de cada `ctx`, que elige el renderer.
//!
//! El renderer elige los numeros de sus peticiones, pero no su particion: la pone el navegador a
//! partir de lo que sabe del documento.

use rsm_cache::{DiskStore, Engine, Quota, Store, site_of};
use rsm_cache_wire::Call;
use rsm_idb::disk::Cipher;
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_idb::{Client, OriginKey};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Entropia de DPAPI de Cache Storage (distinta de la de IndexedDB).
const E_CACHE: &[u8] = b"rsmium-cache-storage-v1";
/// Cada cuanto guarda el hilo de E/S los indices cambiados (los cuerpos van a disco al momento).
const FLUSH_EVERY: Duration = Duration::from_secs(1);
/// Bytes a medias por renderer (una llamada grande que llega troceada), sumando sus corrientes.
const MAX_PARTIAL: usize = rsm_cache_wire::MAX_CALL + 8;
/// Corrientes abiertas por renderer como mucho (documentos y workers).
const MAX_STREAMS: usize = 4096;
/// Bytes de llamadas encoladas y sin atender por renderer: lo que promete el renderer y un margen
/// para los `Release`, que no tienen respuesta.
const MAX_QUEUED: usize = rsm_cache_wire::MAX_IN_FLIGHT + (1 << 20);
/// Bytes de respuestas sin entregar por motor: por encima, solo se atiende a los renderers que no
/// tienen ninguna pendiente.
pub const MAX_OUT: usize = 128 << 20;
/// Bytes de respuestas sin entregar de un renderer: por encima, su hilo deja de atenderle.
pub const MAX_HOST_OUT: usize = 32 << 20;
/// Bytes de respuestas que el broker recoge en cada vuelta como mucho.
pub const MAX_DRAIN: usize = 64 << 20;
/// Tope de incognito, que vive en memoria: los cuerpos cuentan.
pub const INCOGNITO_QUOTA: Quota = Quota { per_site: 256 << 20, total: 512 << 20 };

struct Dpapi;
impl Cipher for Dpapi {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::protect(plain, E_CACHE).ok()
    }
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::unprotect(sealed, E_CACHE).ok()
    }
}

/// Funcion que despierta al broker.
pub type Wake = Arc<dyn Fn() + Send + Sync>;
/// Que particiones borrar: (particion, origen, ultimo cambio).
type ClearPred = Box<dyn Fn(&str, &str, i64) -> bool + Send>;
/// Lo que vuelve a un cliente: la respuesta enmarcada o la violacion que lo expulsa.
type Out = (Client, Result<Vec<u8>, String>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Uso de cada particion por API, de un perfil: lo escriben IndexedDB (en el broker) y Cache
/// Storage (en su hilo), y cada una cuenta el de la otra en la cuota del sitio.
#[derive(Clone, Default)]
pub struct SharedUsage(Arc<Mutex<Usage>>);

#[derive(Default)]
struct Usage {
    /// Por particion: su sitio y sus bytes.
    idb: HashMap<OriginKey, (String, u64)>,
    cache: HashMap<OriginKey, (String, u64)>,
}

fn site_sum(m: &HashMap<OriginKey, (String, u64)>, site: &str) -> u64 {
    m.values().filter(|(s, _)| s == site).map(|(_, u)| *u).sum()
}

fn put_usage(m: &mut HashMap<OriginKey, (String, u64)>, k: &OriginKey, bytes: u64) {
    if bytes == 0 {
        m.remove(k);
    } else if let Some(e) = m.get_mut(k) {
        e.1 = bytes;
    } else {
        m.insert(k.clone(), (site_of(&k.1), bytes));
    }
}

impl SharedUsage {
    /// Uso de IndexedDB de un origen (0 lo quita).
    pub fn set_idb(&self, k: &OriginKey, bytes: u64) {
        put_usage(&mut lock(&self.0).idb, k, bytes);
    }

    /// Todo el uso de IndexedDB (al abrir el perfil o tras borrar datos).
    pub fn replace_idb(&self, all: Vec<(OriginKey, u64)>) {
        let mut m = HashMap::new();
        for (k, b) in all {
            put_usage(&mut m, &k, b);
        }
        lock(&self.0).idb = m;
    }

    #[cfg(test)]
    pub(crate) fn set_cache(&self, k: &OriginKey, bytes: u64) {
        put_usage(&mut lock(&self.0).cache, k, bytes);
    }

    /// Como `set_cache`, si el motor que escribe sigue vivo (lo mira con el cerrojo tomado, asi
    /// que nada escribe despues de [`SharedUsage::retire`]).
    fn set_cache_if(&self, alive: &AtomicBool, k: &OriginKey, bytes: u64) {
        let mut u = lock(&self.0);
        if alive.load(Ordering::Relaxed) {
            put_usage(&mut u.cache, k, bytes);
        }
    }

    /// El motor de `alive` deja de escribir y se olvida todo.
    fn retire(&self, alive: &AtomicBool) {
        let mut u = lock(&self.0);
        alive.store(false, Ordering::Relaxed);
        *u = Usage::default();
    }

    /// IndexedDB de una particion (para `navigator.storage.estimate()`).
    pub fn idb_of(&self, k: &OriginKey) -> u64 {
        lock(&self.0).idb.get(k).map_or(0, |e| e.1)
    }

    /// IndexedDB del sitio (para Cache Storage).
    pub fn idb_of_site(&self, site: &str) -> u64 {
        site_sum(&lock(&self.0).idb, site)
    }

    /// Cache Storage del sitio de un origen (para IndexedDB).
    pub fn cache_of_site(&self, origin: &str) -> u64 {
        site_sum(&lock(&self.0).cache, &site_of(origin))
    }
}

enum Job {
    Handle(Client, OriginKey, Item, usize),
    Gone(Vec<Client>),
    Clear(ClearPred),
    /// Guardar los indices; con canal, se avisa al terminar.
    Flush(Option<Sender<()>>),
    /// El broker entrego respuestas (o cierra): quiza se puede seguir.
    Drained,
}

/// Estado compartido entre el broker y el hilo de un motor.
#[derive(Default)]
struct Flow {
    /// Respuestas sin entregar: bytes (en total y por renderer) y cuantas siguen en el canal.
    out_bytes: usize,
    unsent: HashMap<u32, usize>,
    out_items: usize,
    /// Bytes de llamadas encoladas sin atender, por renderer.
    queued: HashMap<u32, usize>,
    /// Los mismos bytes por cliente: al irse un cliente ([`CacheHub::gone`]) se descuentan en el
    /// acto, como hace el renderer, sin esperar a que el hilo de E/S llegue a `Job::Gone`.
    by_client: HashMap<Client, usize>,
    /// El hilo tiene llamadas esperando a que se entreguen respuestas.
    waiting: bool,
    /// Terminar sin atender lo que quede en la cola.
    closing: bool,
}

type FlowRef = Arc<(Mutex<Flow>, Condvar)>;

/// Se puede atender una llamada del renderer `host`: con nada pendiente, siempre.
fn may_serve(f: &Flow, host: u32) -> bool {
    f.unsent.get(&host).is_none_or(|&n| n < MAX_HOST_OUT && f.out_bytes <= MAX_OUT)
}

/// Bytes de una respuesta que el motor cuenta como no entregados hasta que se suelta esto.
pub struct Credit {
    flow: FlowRef,
    jobs: Option<Sender<Job>>,
    host: u32,
    bytes: usize,
}

impl Drop for Credit {
    fn drop(&mut self) {
        let waiting = {
            let mut f = lock(&self.flow.0);
            f.out_bytes = f.out_bytes.saturating_sub(self.bytes);
            if let Some(n) = f.unsent.get_mut(&self.host) {
                *n = n.saturating_sub(self.bytes);
                if *n == 0 {
                    f.unsent.remove(&self.host);
                }
            }
            f.waiting
        };
        if waiting && let Some(tx) = &self.jobs {
            let _ = tx.send(Job::Drained);
        }
    }
}

/// Respuesta enmarcada (con su vale) o violacion que expulsa al renderer.
pub type Delivery = Result<(Vec<u8>, Credit), String>;

/// Descuenta `size` bytes atendidos de `client`, si sigue (si se fue, ya se desconto todo).
fn unqueue(f: &mut Flow, client: Client, size: usize) {
    let Some(c) = f.by_client.get_mut(&client) else { return };
    let n = size.min(*c);
    *c -= n;
    if *c == 0 {
        f.by_client.remove(&client);
    }
    if let Some(q) = f.queued.get_mut(&client.host) {
        *q = q.saturating_sub(n);
    }
}

/// Llamadas de un tramo de la cola: por cliente, en orden, y se atienden por turnos entre
/// renderers y, dentro de cada uno, entre sus clientes (documentos y workers, que elige el
/// renderer): las lecturas grandes de una pestana no dejan sin servicio a las demas, y abrir muchos
/// `ctx` no da mas turnos.
#[derive(Default)]
struct Segment {
    turn: VecDeque<u32>,
    clients: HashMap<u32, VecDeque<Client>>,
    calls: HashMap<Client, VecDeque<(OriginKey, Item, usize)>>,
    /// Borrado que va despues de todas las llamadas del tramo (y antes de las siguientes).
    barrier: Option<ClearPred>,
}

/// Cola del hilo: tramos separados por borrados, que hacen de barrera.
#[derive(Default)]
struct Sched {
    segs: VecDeque<Segment>,
}

enum Step {
    Call(Client, OriginKey, Item, usize),
    Clear(ClearPred),
}

impl Sched {
    fn push_call(&mut self, c: Client, call: (OriginKey, Item, usize)) {
        if self.segs.back().is_none_or(|s| s.barrier.is_some()) {
            self.segs.push_back(Segment::default());
        }
        let seg = self.segs.back_mut().expect("tramo");
        let q = seg.calls.entry(c).or_default();
        if q.is_empty() {
            let cs = seg.clients.entry(c.host).or_default();
            if cs.is_empty() {
                seg.turn.push_back(c.host);
            }
            cs.push_back(c);
        }
        q.push_back(call);
    }

    /// Un borrado: ahora mismo si no hay nada delante (`Some`), o detras de lo encolado.
    fn push_clear(&mut self, pred: ClearPred) -> Option<ClearPred> {
        match self.segs.back_mut() {
            None => Some(pred),
            Some(s) if s.barrier.is_none() => {
                s.barrier = Some(pred);
                None
            }
            Some(_) => {
                self.segs.push_back(Segment { barrier: Some(pred), ..Default::default() });
                None
            }
        }
    }

    /// Quita las llamadas de clientes que ya no existen; devuelve sus bytes por renderer.
    fn drop_clients(&mut self, cs: &[Client]) {
        for seg in &mut self.segs {
            for c in cs {
                seg.calls.remove(c);
                if let Some(l) = seg.clients.get_mut(&c.host) {
                    l.retain(|x| x != c);
                    if l.is_empty() {
                        seg.clients.remove(&c.host);
                        seg.turn.retain(|h| *h != c.host);
                    }
                }
            }
        }
    }

    /// Hay algo que hacer: una llamada de un renderer al que se puede atender, o un borrado sin
    /// llamadas delante.
    fn runnable(&self, may: impl Fn(u32) -> bool) -> bool {
        self.segs.front().is_some_and(|s| s.turn.is_empty() || s.turn.iter().any(|&h| may(h)))
    }

    /// Lo siguiente que toca: la llamada del primer renderer por turno al que `may` deja atender,
    /// o un borrado que no tenga llamadas delante.
    fn next(&mut self, may: impl Fn(u32) -> bool) -> Option<Step> {
        loop {
            let seg = self.segs.front_mut()?;
            if !seg.turn.is_empty() {
                let i = seg.turn.iter().position(|&h| may(h))?;
                let h = seg.turn.remove(i)?;
                let cs = seg.clients.get_mut(&h).expect("clientes del renderer");
                let c = cs.pop_front().expect("cliente");
                let q = seg.calls.get_mut(&c).expect("cola del cliente");
                let (part, item, size) = q.pop_front().expect("llamada");
                if q.is_empty() {
                    seg.calls.remove(&c);
                } else {
                    cs.push_back(c);
                }
                if cs.is_empty() {
                    seg.clients.remove(&h);
                } else {
                    seg.turn.push_back(h);
                }
                return Some(Step::Call(c, part, item, size));
            }
            let barrier = seg.barrier.take();
            self.segs.pop_front();
            if let Some(b) = barrier {
                return Some(Step::Clear(b));
            }
        }
    }

    /// Los borrados pendientes, en orden, sin las llamadas (al cerrar: lo que se pidio borrar se
    /// borra aunque no se atienda lo demas).
    fn take_clears(&mut self) -> Vec<ClearPred> {
        self.segs.drain(..).filter_map(|s| s.barrier).collect()
    }

    fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }
}

/// Un motor en su hilo.
struct Worker {
    tx: Option<Sender<Job>>,
    rx: Receiver<Out>,
    memory: Arc<AtomicU64>,
    flow: FlowRef,
    /// Mientras sea cierto, el motor cuenta su uso en el uso compartido.
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn run(mut engine: Engine, jobs: Receiver<Job>, out: Sender<Out>, memory: Arc<AtomicU64>, flow: FlowRef, wake: Arc<Mutex<Option<Wake>>>) {
    let wake = || {
        if let Some(w) = lock(&wake).as_ref() {
            w();
        }
    };
    let mut sched = Sched::default();
    loop {
        // Lo que haya llegado: sin esperar si hay trabajo que se puede hacer ya.
        let ready = {
            let f = lock(&flow.0);
            sched.runnable(|h| may_serve(&f, h))
        };
        let first = if ready {
            jobs.try_recv().ok()
        } else {
            match jobs.recv_timeout(FLUSH_EVERY) {
                Ok(j) => Some(j),
                Err(RecvTimeoutError::Timeout) => {
                    if engine.dirty() {
                        engine.flush();
                    }
                    None
                }
                Err(RecvTimeoutError::Disconnected) => {
                    for p in sched.take_clears() {
                        engine.clear(p);
                    }
                    engine.flush();
                    return;
                }
            }
        };
        for job in first.into_iter().chain(std::iter::from_fn(|| jobs.try_recv().ok())) {
            match job {
                Job::Handle(c, part, item, size) => sched.push_call(c, (part, item, size)),
                // Sus bytes ya se descontaron en `CacheHub::gone`.
                Job::Gone(cs) => {
                    sched.drop_clients(&cs);
                    engine.clients_gone(|c| cs.contains(c));
                }
                Job::Clear(pred) => {
                    if let Some(p) = sched.push_clear(pred) {
                        engine.clear(p);
                    }
                }
                // Guardar no espera a la cola ni a que el broker recoja respuestas.
                Job::Flush(done) => {
                    engine.flush();
                    if let Some(d) = done {
                        let _ = d.send(());
                    }
                }
                Job::Drained => {}
            }
        }
        if lock(&flow.0).closing {
            for p in sched.take_clears() {
                engine.clear(p);
            }
            engine.flush();
            return;
        }
        // Un paso: una llamada (de un renderer sin demasiado pendiente de entregar) o un borrado.
        let step = {
            let mut f = lock(&flow.0);
            let step = sched.next(|h| may_serve(&f, h));
            f.waiting = step.is_none() && !sched.is_empty();
            step
        };
        match step {
            Some(Step::Call(client, part, item, size)) => {
                let r = match engine.handle(client, &part, &item) {
                    Ok(Some(reply)) => {
                        let mut bytes = Vec::new();
                        frame(&reply, &mut bytes);
                        Some(Ok(bytes))
                    }
                    Ok(None) => None,
                    Err(v) => Some(Err(format!("Cache Storage: {}", v.0))),
                };
                let mut f = lock(&flow.0);
                unqueue(&mut f, client, size);
                if let Some(r) = r {
                    let n = r.as_ref().map_or(0, Vec::len);
                    if n > 0 {
                        f.out_bytes += n;
                        *f.unsent.entry(client.host).or_default() += n;
                    }
                    f.out_items += 1;
                    drop(f);
                    let _ = out.send((client, r));
                    wake();
                }
            }
            Some(Step::Clear(p)) => engine.clear(p),
            None => {}
        }
        memory.store(engine.memory(), Ordering::Relaxed);
    }
}

impl Worker {
    fn start(mut engine: Engine, usage: &SharedUsage, wake: Arc<Mutex<Option<Wake>>>) -> Worker {
        let alive = Arc::new(AtomicBool::new(true));
        let (u1, u2, u3, a) = (usage.clone(), usage.clone(), usage.clone(), alive.clone());
        engine.set_other_usage(Box::new(move |site| u1.idb_of_site(site)));
        engine.set_idb_usage(Box::new(move |k| u3.idb_of(k)));
        engine.set_usage_sink(Box::new(move |k, b| u2.set_cache_if(&a, k, b)));
        let (tx, jobs) = channel();
        let (out, rx) = channel();
        let memory = Arc::new(AtomicU64::new(0));
        let flow: FlowRef = Arc::default();
        let (m, f) = (memory.clone(), flow.clone());
        let thread = std::thread::Builder::new().name("rsm-cache-io".into()).spawn(move || run(engine, jobs, out, m, f, wake)).ok();
        Worker { tx: Some(tx), rx, memory, flow, alive, thread }
    }

    fn send(&self, job: Job) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
    }

    #[cfg(test)]
    fn queued(&self, host: u32) -> usize {
        lock(&self.flow.0).queued.get(&host).copied().unwrap_or(0)
    }

    fn pending(&self) -> bool {
        lock(&self.flow.0).out_items > 0
    }

    /// Saca respuestas del canal hasta `budget` bytes; devuelve los bytes sacados.
    fn drain(&self, budget: usize, into: &mut Vec<(Client, Delivery)>) -> usize {
        let mut taken = 0;
        while taken < budget {
            let Ok((client, r)) = self.rx.try_recv() else { break };
            taken += r.as_ref().map_or(0, Vec::len);
            let mut f = lock(&self.flow.0);
            f.out_items = f.out_items.saturating_sub(1);
            drop(f);
            let r = r.map(|bytes| {
                let credit = Credit { flow: self.flow.clone(), jobs: self.tx.clone(), host: client.host, bytes: bytes.len() };
                (bytes, credit)
            });
            into.push((client, r));
        }
        taken
    }

    /// Para el hilo sin esperarlo: descarta su cola y deja de contar su uso.
    fn retire(mut self, usage: &SharedUsage) -> Option<JoinHandle<()>> {
        usage.retire(&self.alive);
        lock(&self.flow.0).closing = true;
        self.send(Job::Drained);
        self.tx = None;
        self.thread.take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // El hilo guarda lo pendiente, descarta la cola y termina; se le espera (al cerrar).
        lock(&self.flow.0).closing = true;
        self.send(Job::Drained);
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Corriente de un cliente y la particion que se le fijo al empezar.
struct ClientStream {
    st: Stream,
    part: OriginKey,
}

pub struct CacheHub {
    /// El perfil normal: en memoria hasta que se abre el disco.
    normal: Worker,
    incognito: Worker,
    streams: HashMap<(bool, Client), ClientStream>,
    wake: Arc<Mutex<Option<Wake>>>,
    usage: [SharedUsage; 2],
    incognito_quota: Quota,
    /// Hilos de incognito retirados que aun no han terminado (no se les espera en la interfaz).
    retired: Vec<JoinHandle<()>>,
}

impl Default for CacheHub {
    fn default() -> Self {
        CacheHub::new()
    }
}

fn memory_engine(q: Quota) -> Engine {
    let mut e = Engine::new();
    e.set_quota(q);
    e
}

impl CacheHub {
    /// Los dos perfiles en memoria (hasta que se abra el del disco).
    pub fn new() -> CacheHub {
        CacheHub::with_incognito_quota(INCOGNITO_QUOTA)
    }

    /// Como [`CacheHub::new`] con otro tope de incognito (pruebas).
    pub fn with_incognito_quota(q: Quota) -> CacheHub {
        let wake = Arc::new(Mutex::new(None));
        let usage = [SharedUsage::default(), SharedUsage::default()];
        CacheHub {
            normal: Worker::start(Engine::new(), &usage[0], wake.clone()),
            incognito: Worker::start(memory_engine(q), &usage[1], wake.clone()),
            streams: HashMap::new(),
            wake,
            usage,
            incognito_quota: q,
            retired: Vec::new(),
        }
    }

    /// Uso compartido con IndexedDB de cada perfil (normal, incognito).
    pub fn usage(&self, incognito: bool) -> SharedUsage {
        self.usage[incognito as usize].clone()
    }

    /// Como despertar al broker cuando un hilo tiene respuestas.
    pub fn set_waker(&mut self, w: Wake) {
        *lock(&self.wake) = Some(w);
    }

    /// El perfil normal pasa a guardar en `dir` (sellado si `encrypt`).
    pub fn open_profile(&mut self, dir: &Path, encrypt: bool) {
        let cipher: Option<Arc<dyn Cipher>> = if encrypt { Some(Arc::new(Dpapi)) } else { None };
        self.open_store(Box::new(DiskStore::open(dir, cipher)));
    }

    /// Como [`CacheHub::open_profile`] con otro almacen (pruebas).
    pub fn open_store(&mut self, store: Box<dyn Store>) {
        self.normal = Worker::start(Engine::with_store(store), &self.usage[0], self.wake.clone());
    }

    fn worker(&self, incognito: bool) -> &Worker {
        if incognito { &self.incognito } else { &self.normal }
    }

    /// Trozo de la corriente de un cliente. `Err`: violacion del protocolo (de forma o de limites;
    /// las del motor llegan despues, con las respuestas).
    pub fn receive(&mut self, incognito: bool, client: Client, part: &OriginKey, data: &[u8]) -> Result<(), String> {
        let mine = self.streams.iter().filter(|((_, c), _)| c.host == client.host);
        let (count, pending) = mine.fold((0usize, 0usize), |(n, p), (_, s)| (n + 1, p + s.st.pending()));
        if !self.streams.contains_key(&(incognito, client)) && count >= MAX_STREAMS {
            return Err("Cache Storage: demasiadas corrientes".into());
        }
        if pending + data.len() > MAX_PARTIAL {
            return Err("Cache Storage: llamada demasiado grande".into());
        }
        let s = self.streams.entry((incognito, client)).or_insert_with(|| ClientStream { st: Stream::default(), part: part.clone() });
        let before = s.st.pending();
        let mut frames = s.st.push(data).map_err(|_| "Cache Storage: corriente mal formada".to_string())?;
        if frames.is_empty() {
            return Ok(());
        }
        // `Gone` (termino un worker) cierra la corriente: lo anterior se atiende o se descarta como
        // al cerrarse una pagina, y su cuenta se suelta ya. Nada puede venir detras.
        let gone = frames.iter().position(|f| f.list().is_some_and(|l| l.len() == 2) && matches!(Call::decode(f), Some((_, Call::Gone))));
        if let Some(i) = gone {
            if i + 1 != frames.len() || s.st.pending() > 0 {
                return Err("Cache Storage: llamadas detras de Gone".into());
            }
            frames.truncate(i);
        }
        // Bytes de las llamadas completas: lo que habia a medias, lo nuevo y lo que queda.
        let size = before + data.len() - s.st.pending();
        let part = s.part.clone();
        let w = if incognito { &self.incognito } else { &self.normal };
        {
            let mut f = lock(&w.flow.0);
            let q = f.queued.entry(client.host).or_insert(0);
            if *q + size > MAX_QUEUED {
                return Err("Cache Storage: demasiadas llamadas sin respuesta".into());
            }
            *q += size;
            *f.by_client.entry(client).or_insert(0) += size;
        }
        let n = frames.len();
        for (i, f) in frames.into_iter().enumerate() {
            w.send(Job::Handle(client, part.clone(), f, if i + 1 == n { size } else { 0 }));
        }
        if gone.is_some() {
            self.gone(|c| *c == client);
        }
        Ok(())
    }

    /// Respuestas pendientes (como mucho [`MAX_DRAIN`] bytes por vuelta) y violaciones (`Err`) de
    /// cada cliente.
    pub fn replies(&mut self) -> Vec<(Client, Delivery)> {
        let mut out = Vec::new();
        let taken = self.normal.drain(MAX_DRAIN, &mut out);
        self.incognito.drain(MAX_DRAIN.saturating_sub(taken).max(1), &mut out);
        if self.normal.pending() || self.incognito.pending() {
            // Queda algo: otra vuelta.
            if let Some(w) = lock(&self.wake).as_ref() {
                w();
            }
        }
        out
    }

    /// Como [`CacheHub::replies`], ya troceadas en mensajes y dadas por entregadas.
    #[cfg(test)]
    fn messages(&mut self) -> Vec<(Client, Result<rsm_protocol::ToRenderer, String>)> {
        let mut v = Vec::new();
        for (c, r) in self.replies() {
            match r {
                Ok((bytes, _credit)) => {
                    for chunk in bytes.chunks(rsm_protocol::limits::MAX_CACHE_CHUNK) {
                        v.push((c, Ok(rsm_protocol::ToRenderer::Cache { page: c.page, doc: c.doc, ctx: c.ctx, data: rsm_protocol::Bytes(chunk.to_vec()) })));
                    }
                }
                Err(e) => v.push((c, Err(e))),
            }
        }
        v
    }

    pub fn has_out(&mut self) -> bool {
        self.normal.pending() || self.incognito.pending()
    }

    /// Los clientes que cumplen `pred` ya no existen: se sueltan sus caches abiertas.
    pub fn gone(&mut self, pred: impl Fn(&Client) -> bool) {
        for inc in [false, true] {
            let cs: Vec<Client> = self.streams.keys().filter(|(i, c)| *i == inc && pred(c)).map(|(_, c)| *c).collect();
            if !cs.is_empty() {
                let w = self.worker(inc);
                {
                    let mut f = lock(&w.flow.0);
                    for c in &cs {
                        if let Some(n) = f.by_client.remove(c)
                            && let Some(q) = f.queued.get_mut(&c.host)
                        {
                            *q = q.saturating_sub(n);
                        }
                    }
                }
                w.send(Job::Gone(cs));
            }
        }
        self.streams.retain(|(_, c), _| !pred(c));
    }

    /// Borra los datos de las particiones de un perfil que cumplen `pred` (particion, origen,
    /// ultimo cambio en segundos desde 1970).
    pub fn clear(&mut self, incognito: bool, pred: impl Fn(&str, &str, i64) -> bool + Send + 'static) {
        self.worker(incognito).send(Job::Clear(Box::new(pred)));
    }

    /// Se cerro la ultima ventana de incognito: todo lo suyo se olvida.
    pub fn forget_incognito(&mut self) {
        self.streams.retain(|(inc, _), _| !inc);
        let fresh = Worker::start(memory_engine(self.incognito_quota), &self.usage[1], self.wake.clone());
        let old = std::mem::replace(&mut self.incognito, fresh);
        self.retired.retain(|t| !t.is_finished());
        self.retired.extend(old.retire(&self.usage[1]));
    }

    /// Los hilos guardan solos.
    pub fn tick(&mut self) {}

    /// Pide guardar lo pendiente, sin esperar (el guardado periodico de la interfaz).
    pub fn flush(&mut self) {
        self.normal.send(Job::Flush(None));
    }

    /// Guarda lo pendiente y espera a que este en disco (al cerrar el navegador). No espera a la
    /// cola de llamadas ni a que se recojan respuestas.
    pub fn flush_wait(&mut self) {
        let (tx, rx) = channel();
        self.normal.send(Job::Flush(Some(tx)));
        let _ = rx.recv();
    }

    /// Bytes de Cache Storage cargados en memoria.
    pub fn memory(&self) -> u64 {
        self.normal.memory.load(Ordering::Relaxed) + self.incognito.memory.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_cache_wire::{BatchOp, Outcome, Reply, Request, Response, ResponseType};
    use std::collections::HashSet;
    use std::sync::Condvar;
    use std::time::Instant;

    /// Almacen en memoria cuyas escrituras de cuerpos esperan a una puerta.
    struct Gated {
        gate: Arc<(Mutex<bool>, Condvar)>,
        bodies: HashMap<u64, Vec<u8>>,
    }

    impl Store for Gated {
        fn load(&mut self, _: &OriginKey) -> Option<Item> {
            None
        }
        fn save(&mut self, _: &OriginKey, _: &Item) -> bool {
            true
        }
        fn put_body(&mut self, _: &OriginKey, id: u64, body: &[u8]) -> bool {
            let (m, cv) = &*self.gate;
            let mut open = m.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            self.bodies.insert(id, body.to_vec());
            true
        }
        fn get_body(&mut self, _: &OriginKey, id: u64) -> Option<Vec<u8>> {
            self.bodies.get(&id).cloned()
        }
        fn remove_body(&mut self, _: &OriginKey, id: u64) {
            self.bodies.remove(&id);
        }
        fn sweep(&mut self, _: &OriginKey, _: &HashSet<u64>) {}
        fn remove(&mut self, _: &OriginKey) {}
        fn list(&mut self) -> Vec<(OriginKey, i64)> {
            Vec::new()
        }
        fn size(&self, _: Option<&OriginKey>) -> u64 {
            0
        }
    }

    fn client(page: u32) -> Client {
        Client { host: 1, page, doc: 1, ctx: 0 }
    }

    fn send(hub: &mut CacheHub, incognito: bool, c: Client, call: Call, id: u32) {
        let mut b = Vec::new();
        frame(&call.encode(id), &mut b);
        hub.receive(incognito, c, &("https://a.example".into(), "https://a.example".into()), &b).unwrap();
    }

    /// Respuestas que han llegado, por cliente.
    fn replies(hub: &mut CacheHub, got: &mut Vec<(u32, Outcome)>) {
        let mut st: HashMap<Client, Stream> = HashMap::new();
        for (c, m) in hub.messages() {
            let Ok(rsm_protocol::ToRenderer::Cache { data, .. }) = m else { panic!("violacion inesperada") };
            for it in st.entry(c).or_default().push(&data.0).unwrap() {
                got.push((c.page, Reply::decode(&it).unwrap().outcome));
            }
        }
    }

    /// Mientras el hilo de E/S escribe un cuerpo grande, el broker sigue: `receive` vuelve enseguida
    /// y otras pestanas reciben sus respuestas antes de que termine el `put`. Sin depender de
    /// tiempos: la escritura espera a una puerta que la prueba abre al final.
    #[test]
    fn el_broker_no_espera_a_la_escritura() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate: gate.clone(), bodies: HashMap::new() }));
        let (a, b) = (client(1), client(2));
        let wait = |hub: &mut CacheHub, got: &mut Vec<(u32, Outcome)>, n: usize| {
            let end = Instant::now() + Duration::from_secs(60);
            while got.len() < n {
                assert!(Instant::now() < end, "sin respuesta: {got:?}");
                replies(hub, got);
                std::thread::yield_now();
            }
        };
        let mut got = Vec::new();
        send(&mut hub, false, a, Call::Open { name: vec![65] }, 1);
        wait(&mut hub, &mut got, 1);
        let Outcome::Handle(h) = got[0].1.clone() else { panic!("{got:?}") };
        // El put de 8 MiB se queda escribiendo (la puerta esta cerrada).
        let resp = Response { kind: ResponseType::Basic, status: 200, status_text: String::new(), headers: vec![], url_list: vec![], body: vec![7; 8 << 20] };
        let req = Request { url: "https://a.example/grande".into(), method: "GET".into(), headers: vec![] };
        send(&mut hub, false, a, Call::Batch { handle: h, ops: vec![BatchOp::Put(req, resp)] }, 2);
        // Otra pestana (incognito, otro motor) recibe varias respuestas mientras tanto.
        for i in 0..5 {
            send(&mut hub, true, b, Call::Names, 10 + i);
        }
        wait(&mut hub, &mut got, 6);
        assert!(got[1..].iter().all(|(p, _)| *p == 2), "el put no puede haber terminado: {got:?}");
        // Se abre la puerta: termina el put.
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        wait(&mut hub, &mut got, 7);
        assert_eq!(got[6], (1, Outcome::Batch(vec![true])));
        // Una lectura despues ve lo escrito (el hilo atiende en orden).
        send(
            &mut hub,
            false,
            a,
            Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 },
            3,
        );
        wait(&mut hub, &mut got, 8);
        let Outcome::Entries { entries, .. } = &got[7].1 else { panic!("{got:?}") };
        assert_eq!(entries[0].1.as_ref().unwrap().body.len(), 8 << 20);
    }

    /// Una violacion detectada en el hilo de E/S vuelve como `Err` para expulsar al renderer.
    #[test]
    fn violaciones_del_hilo_de_e_s() {
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate, bodies: HashMap::new() }));
        let c = client(1);
        send(&mut hub, false, c, Call::Release { handle: 77 }, 1);
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let m = hub.messages();
            if let Some((who, r)) = m.into_iter().next() {
                assert_eq!(who, c);
                assert!(matches!(r, Err(e) if e.contains("manejador")));
                break;
            }
            assert!(Instant::now() < end, "sin aviso de violacion");
            std::thread::yield_now();
        }
    }

    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !f() {
            assert!(Instant::now() < end, "sin llegar: {what}");
            std::thread::yield_now();
        }
    }

    fn put_call(h: u32, url: &str, body: Vec<u8>) -> Call {
        let resp = Response { kind: ResponseType::Basic, status: 200, status_text: String::new(), headers: vec![], url_list: vec![], body };
        Call::Batch { handle: h, ops: vec![BatchOp::Put(Request { url: url.into(), method: "GET".into(), headers: vec![] }, resp)] }
    }

    fn open_handle(hub: &mut CacheHub, incognito: bool, c: Client) -> u32 {
        send(hub, incognito, c, Call::Open { name: vec![65] }, 1);
        let mut got = Vec::new();
        wait_until("open", || {
            replies(hub, &mut got);
            !got.is_empty()
        });
        let Outcome::Handle(h) = got[0].1 else { panic!("{got:?}") };
        h
    }

    /// Las respuestas sin recoger estan acotadas: el hilo espera (contrapresion) en vez de
    /// acumular, y cada vuelta del broker recoge como mucho `MAX_DRAIN` bytes; al final llega todo.
    #[test]
    fn respuestas_acotadas_con_contrapresion() {
        let mut hub = CacheHub::new();
        let c = client(1);
        let h = open_handle(&mut hub, false, c);
        send(&mut hub, false, c, put_call(h, "https://a.example/x", vec![3; 4 << 20]), 2);
        let mut got = Vec::new();
        wait_until("put", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        // 64 consultas de 4 MiB cada una: 256 MiB de respuestas, el doble de MAX_OUT.
        let q = Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 };
        let mut b = Vec::new();
        for i in 0..64 {
            frame(&q.encode(100 + i), &mut b);
        }
        hub.receive(false, c, &("https://a.example".into(), "https://a.example".into()), &b).unwrap();
        wait_until("el hilo espera", || lock(&hub.normal.flow.0).waiting);
        assert!(lock(&hub.normal.flow.0).out_bytes <= MAX_OUT + (5 << 20));
        assert!(hub.normal.queued(c.host) > 0, "quedan llamadas sin atender");
        let mut n = 0;
        wait_until("todas las respuestas", || {
            let m = hub.messages();
            let bytes: usize = m
                .iter()
                .map(|(_, r)| match r {
                    Ok(rsm_protocol::ToRenderer::Cache { data, .. }) => data.0.len(),
                    _ => panic!("violacion"),
                })
                .sum();
            assert!(bytes <= MAX_DRAIN + (5 << 20), "una vuelta recoge de mas: {bytes}");
            n += bytes;
            n >= 64 * (4 << 20)
        });
        assert_eq!(hub.normal.queued(c.host), 0);
    }

    /// Un renderer que no recoge sus respuestas deja de ser atendido (lo que el navegador guarda
    /// para el no crece) y los demas siguen; al entregarlas, llega todo.
    #[test]
    fn un_renderer_que_no_recoge_no_crece() {
        let mut hub = CacheHub::new();
        let c = client(1);
        let h = open_handle(&mut hub, false, c);
        send(&mut hub, false, c, put_call(h, "https://a.example/x", vec![3; 4 << 20]), 2);
        let mut got = Vec::new();
        wait_until("put", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        let q = Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 };
        for i in 0..24 {
            send(&mut hub, false, c, q.clone(), 100 + i);
        }
        // El navegador recoge las respuestas pero no las entrega (guarda sus vales).
        let mut held = Vec::new();
        let size = |v: &[(Client, Delivery)]| v.iter().map(|(_, r)| r.as_ref().map_or(0, |d| d.0.len())).sum::<usize>();
        wait_until("el hilo espera", || {
            held.extend(hub.replies());
            lock(&hub.normal.flow.0).waiting && !hub.normal.pending()
        });
        held.extend(hub.replies());
        assert!(size(&held) <= MAX_HOST_OUT + (5 << 20), "{}", size(&held));
        assert!(hub.normal.queued(c.host) > 0, "quedan llamadas sin atender");
        // Otro renderer si se atiende, aunque llegue despues.
        send(&mut hub, false, Client { host: 2, page: 2, doc: 1, ctx: 0 }, Call::Names, 7);
        let mut other = false;
        wait_until("el otro renderer", || {
            for (who, r) in hub.replies() {
                assert_eq!(who.host, 2, "el que no recoge no puede recibir mas");
                other |= r.is_ok();
            }
            other
        });
        // Al entregarlas (soltar los vales), sigue hasta el final.
        let mut n = held.len();
        held.clear();
        wait_until("todas", || {
            n += hub.replies().len();
            n == 24
        });
        assert_eq!(hub.normal.queued(c.host), 0);
        wait_until("nada pendiente", || lock(&hub.normal.flow.0).out_bytes == 0 && lock(&hub.normal.flow.0).unsent.is_empty());
    }

    /// Almacen en memoria que deja escribir un cuerpo por cada permiso que da la prueba.
    struct Turnstile {
        permits: Arc<(Mutex<usize>, Condvar)>,
        bodies: HashMap<u64, Vec<u8>>,
    }

    impl Store for Turnstile {
        fn load(&mut self, _: &OriginKey) -> Option<Item> {
            None
        }
        fn save(&mut self, _: &OriginKey, _: &Item) -> bool {
            true
        }
        fn put_body(&mut self, _: &OriginKey, id: u64, body: &[u8]) -> bool {
            let (m, cv) = &*self.permits;
            let mut n = m.lock().unwrap();
            while *n == 0 {
                n = cv.wait(n).unwrap();
            }
            *n -= 1;
            self.bodies.insert(id, body.to_vec());
            true
        }
        fn get_body(&mut self, _: &OriginKey, id: u64) -> Option<Vec<u8>> {
            self.bodies.get(&id).cloned()
        }
        fn remove_body(&mut self, _: &OriginKey, id: u64) {
            self.bodies.remove(&id);
        }
        fn sweep(&mut self, _: &OriginKey, _: &HashSet<u64>) {}
        fn remove(&mut self, _: &OriginKey) {}
        fn list(&mut self) -> Vec<(OriginKey, i64)> {
            Vec::new()
        }
        fn size(&self, _: Option<&OriginKey>) -> u64 {
            0
        }
    }

    /// Da `n` permisos mas.
    fn grant(p: &(Mutex<usize>, Condvar), n: usize) {
        *p.0.lock().unwrap() += n;
        p.1.notify_all();
    }

    /// Al soltarse abre del todo: si una comprobacion falla, el hilo de E/S no se queda esperando
    /// y la prueba falla en vez de colgarse.
    struct OpenOnDrop(Arc<(Mutex<usize>, Condvar)>);

    impl Drop for OpenOnDrop {
        fn drop(&mut self) {
            grant(&self.0, usize::MAX / 2);
        }
    }

    /// Al cerrarse una pagina, sus llamadas sin respuesta dejan de contar en el acto (el renderer
    /// tambien las suelta al momento), aunque el hilo de E/S siga ocupado con una de ellas: otra
    /// pagina del mismo renderer puede usar ese margen sin que se la expulse. Y cuando el hilo
    /// termina la llamada de la pagina cerrada no la vuelve a descontar (a costa de la otra).
    #[test]
    fn las_paginas_cerradas_dejan_de_contar_en_el_acto() {
        let permits = Arc::new((Mutex::new(0), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Turnstile { permits: permits.clone(), bodies: HashMap::new() }));
        let _open = OpenOnDrop(permits.clone());
        let (a, b) = (client(1), client(2));
        let ha = open_handle(&mut hub, false, a);
        let hb = open_handle(&mut hub, false, b);
        // A: dos puts de 100 MiB; el primero se queda escribiendo (sin permisos).
        send(&mut hub, false, a, put_call(ha, "https://a.example/1", vec![1; 100 << 20]), 2);
        send(&mut hub, false, a, put_call(ha, "https://a.example/2", vec![2; 100 << 20]), 3);
        hub.gone(|c| *c == a);
        assert_eq!(hub.normal.queued(1), 0);
        // B: 100 MiB mas cabe (200 + 100 superaria MAX_QUEUED si A siguiera contando).
        let mut buf = Vec::new();
        frame(&put_call(hb, "https://a.example/3", vec![3; 100 << 20]).encode(4), &mut buf);
        let part: OriginKey = ("https://a.example".into(), "https://a.example".into());
        assert_eq!(hub.receive(false, b, &part, &buf), Ok(()));
        let b_bytes = hub.normal.queued(1);
        assert_eq!(b_bytes, buf.len());
        // Termina el put de A (su respuesta llega; el navegador la descarta al encaminarla porque
        // la pagina ya no existe). El de B espera: lo suyo sigue contando entero.
        grant(&permits, 1);
        let mut got = Vec::new();
        wait_until("put de A", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        assert_eq!(got, vec![(1, Outcome::Batch(vec![true]))]);
        assert_eq!(hub.normal.queued(1), b_bytes, "lo de A no se descuenta dos veces");
        grant(&permits, 1);
        wait_until("put de B", || {
            replies(&mut hub, &mut got);
            got.len() == 2
        });
        assert_eq!(got[1], (2, Outcome::Batch(vec![true])));
        assert_eq!(hub.normal.queued(1), 0);
    }

    /// `Gone` (un worker que termino) cierra su corriente en el acto y suelta sus caches; lo que
    /// llegue detras en la misma corriente es una violacion.
    #[test]
    fn gone_cierra_la_corriente_de_un_worker() {
        let mut hub = CacheHub::new();
        let w = Client { host: 1, page: 1, doc: 1, ctx: 3 };
        let h = open_handle(&mut hub, false, w);
        send(&mut hub, false, w, Call::Gone, 0);
        assert!(hub.streams.is_empty());
        assert_eq!(hub.normal.queued(1), 0);
        // Su manejador ya no existe: usarlo (como haria otro contexto con ese numero) expulsa.
        send(&mut hub, false, w, Call::Release { handle: h }, 0);
        wait_until("violacion", || hub.messages().into_iter().any(|(_, r)| matches!(r, Err(e) if e.contains("manejador"))));
        // Una llamada detras de `Gone` en el mismo envio.
        let mut b = Vec::new();
        frame(&Call::Gone.encode(0), &mut b);
        frame(&Call::Names.encode(9), &mut b);
        let part: OriginKey = ("https://a.example".into(), "https://a.example".into());
        assert!(hub.receive(false, Client { ctx: 4, ..w }, &part, &b).is_err());
    }

    /// Bytes a medias, corrientes y llamadas sin respuesta se cuentan por renderer, no por `ctx`.
    #[test]
    fn limites_por_renderer() {
        let part: OriginKey = ("https://a.example".into(), "https://a.example".into());
        let with_ctx = |ctx: u32| Client { host: 1, page: 1, doc: 1, ctx };
        // A medias: la cabecera de una llamada casi maxima y trozos en otros ctx.
        let mut hub = CacheHub::new();
        let partial = |len: usize| {
            let mut d = ((MAX_PARTIAL - 16) as u32).to_le_bytes().to_vec();
            d.resize(len, 0);
            d
        };
        let mut res = Ok(());
        for ctx in 0..8 {
            res = hub.receive(false, with_ctx(ctx), &part, &partial(MAX_PARTIAL / 4));
            if res.is_err() {
                break;
            }
        }
        assert!(res.is_err(), "un renderer no puede tener mas de MAX_PARTIAL a medias");
        assert!(hub.receive(false, Client { host: 2, page: 1, doc: 1, ctx: 0 }, &part, &partial(1024)).is_ok(), "otro renderer no se ve afectado");
        // Corrientes.
        let mut hub = CacheHub::new();
        let mut last = Ok(());
        for ctx in 0..(MAX_STREAMS as u32 + 1) {
            last = hub.receive(false, with_ctx(ctx), &part, &[0, 0]);
            if last.is_err() {
                break;
            }
        }
        assert!(last.is_err(), "demasiadas corrientes");
        // Llamadas sin respuesta: con el hilo parado en una escritura, se encolan puts hasta el tope.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate: gate.clone(), bodies: HashMap::new() }));
        let h = open_handle(&mut hub, false, with_ctx(0));
        let mut big = Vec::new();
        frame(&put_call(h, "https://a.example/g", vec![1; 100 << 20]).encode(9), &mut big);
        let mut err = None;
        for ctx in 0..8 {
            for chunk in big.chunks(4 << 20) {
                if let Err(e) = hub.receive(false, with_ctx(ctx), &part, chunk) {
                    err = Some(e);
                    break;
                }
            }
            if err.is_some() {
                break;
            }
        }
        assert!(err.is_some_and(|e| e.contains("sin respuesta")), "demasiadas llamadas sin respuesta");
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }

    /// Incognito vive en memoria con un tope: los cuerpos cuentan.
    #[test]
    fn incognito_con_tope() {
        let mut hub = CacheHub::with_incognito_quota(Quota { per_site: 1 << 20, total: 1 << 20 });
        let c = client(1);
        let h = open_handle(&mut hub, true, c);
        let mut got = Vec::new();
        send(&mut hub, true, c, put_call(h, "https://a.example/1", vec![0; 600 << 10]), 2);
        send(&mut hub, true, c, put_call(h, "https://a.example/2", vec![0; 600 << 10]), 3);
        wait_until("puts", || {
            replies(&mut hub, &mut got);
            got.len() == 2
        });
        assert_eq!(got[0].1, Outcome::Batch(vec![true]));
        assert_eq!(got[1].1, Outcome::Failed(rsm_cache_wire::Failure::Quota));
    }

    /// Al cerrar la ultima ventana de incognito se olvida todo su Cache Storage.
    #[test]
    fn olvidar_incognito() {
        let mut hub = CacheHub::new();
        let c = client(1);
        let _ = open_handle(&mut hub, true, c);
        hub.forget_incognito();
        send(&mut hub, true, client(2), Call::Names, 4);
        let mut got = Vec::new();
        wait_until("names", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        assert_eq!(got[0].1, Outcome::Names(vec![]));
    }

    /// Cache Storage cuenta lo que IndexedDB usa del sitio (todas sus particiones y subdominios).
    #[test]
    fn cuota_compartida_con_indexeddb() {
        let mut hub = CacheHub::with_incognito_quota(Quota { per_site: 1 << 20, total: 1 << 30 });
        hub.usage(true).set_idb(&("https://x.example".into(), "https://www.a.example".into()), 900 << 10);
        let c = client(1);
        let h = open_handle(&mut hub, true, c);
        let mut got = Vec::new();
        send(&mut hub, true, c, put_call(h, "https://a.example/1", vec![0; 200 << 10]), 2);
        send(&mut hub, true, c, put_call(h, "https://a.example/1", vec![0; 50 << 10]), 3);
        wait_until("puts", || {
            replies(&mut hub, &mut got);
            got.len() == 2
        });
        assert_eq!(got[0].1, Outcome::Failed(rsm_cache_wire::Failure::Quota));
        assert_eq!(got[1].1, Outcome::Batch(vec![true]));
        // Y lo que usa Cache Storage queda a la vista de IndexedDB.
        assert!(hub.usage(true).cache_of_site("https://a.example") >= 50 << 10);
    }

    /// Con el hilo parado por contrapresion, guardar no espera a que el broker recoja: ni el
    /// guardado periodico (no espera nada) ni el del cierre (`flush_wait`).
    #[test]
    fn guardar_no_espera_a_la_contrapresion() {
        let mut hub = CacheHub::new();
        let c = client(1);
        let h = open_handle(&mut hub, false, c);
        send(&mut hub, false, c, put_call(h, "https://a.example/x", vec![3; 8 << 20]), 2);
        let mut got = Vec::new();
        wait_until("put", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        let q = Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 };
        let mut b = Vec::new();
        for i in 0..40 {
            frame(&q.encode(100 + i), &mut b);
        }
        hub.receive(false, c, &("https://a.example".into(), "https://a.example".into()), &b).unwrap();
        wait_until("el hilo espera", || lock(&hub.normal.flow.0).waiting);
        hub.flush();
        let (tx, rx) = channel();
        let t = std::thread::spawn(move || {
            hub.flush_wait();
            let _ = tx.send(());
            hub
        });
        assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "interbloqueo: flush espera al hilo y el hilo al broker");
        let mut hub = t.join().unwrap();
        // Y despues sigue: llegan todas las respuestas.
        let mut n = 0;
        let mut st = Stream::default();
        wait_until("todas", || {
            for (_, m) in hub.messages() {
                let Ok(rsm_protocol::ToRenderer::Cache { data, .. }) = m else { panic!("violacion") };
                n += st.push(&data.0).unwrap().len();
            }
            n == 40
        });
    }

    /// Las llamadas se atienden por turnos entre clientes: la de otra pestana no espera a toda la
    /// cola de la primera.
    #[test]
    fn por_turnos_entre_pestanas() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate: gate.clone(), bodies: HashMap::new() }));
        let (a, b) = (client(1), client(2));
        let h = open_handle(&mut hub, false, a);
        // El hilo se queda escribiendo; mientras, a encola 8 lecturas y b una.
        send(&mut hub, false, a, put_call(h, "https://a.example/x", vec![1; 1 << 20]), 2);
        let q = Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 };
        for i in 0..8 {
            send(&mut hub, false, a, q.clone(), 10 + i);
        }
        send(&mut hub, false, b, Call::Names, 50);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        let mut got = Vec::new();
        wait_until("todas", || {
            replies(&mut hub, &mut got);
            got.len() == 10
        });
        let pos_b = got.iter().position(|(p, _)| *p == 2).unwrap();
        assert!(pos_b <= 2, "b espera a toda la cola de a: {:?}", got.iter().map(|x| x.0).collect::<Vec<_>>());
    }

    /// Al olvidar incognito, el hilo viejo no vuelve a escribir su uso (ni se le espera).
    #[test]
    fn el_uso_de_incognito_no_reaparece() {
        let mut hub = CacheHub::new();
        let c = client(1);
        let h = open_handle(&mut hub, true, c);
        for i in 0..60 {
            send(&mut hub, true, c, put_call(h, &format!("https://a.example/{i}"), vec![1; 1 << 20]), 10 + i);
        }
        hub.forget_incognito();
        for t in std::mem::take(&mut hub.retired) {
            t.join().unwrap();
        }
        assert_eq!(hub.usage(true).cache_of_site("https://a.example"), 0);
    }

    /// Un borrado pedido con llamadas en cola se aplica aunque se cierre antes de atenderlas.
    #[test]
    fn borrado_pendiente_al_cerrar() {
        let d = std::env::temp_dir().join(format!("rsm-cache-cierre-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let part: OriginKey = ("https://a.example".into(), "https://a.example".into());
        {
            let mut hub = CacheHub::new();
            hub.open_profile(&d, false);
            let c = client(1);
            let h = open_handle(&mut hub, false, c);
            send(&mut hub, false, c, put_call(h, "https://a.example/x", vec![3; 8 << 20]), 2);
            let mut got = Vec::new();
            wait_until("put", || {
                replies(&mut hub, &mut got);
                !got.is_empty()
            });
            let q =
                Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 };
            let mut b = Vec::new();
            for i in 0..40 {
                frame(&q.encode(100 + i), &mut b);
            }
            hub.receive(false, c, &part, &b).unwrap();
            wait_until("el hilo espera", || lock(&hub.normal.flow.0).waiting);
            hub.clear(false, |_, _, _| true);
            hub.flush();
            hub.flush_wait();
        }
        let mut hub = CacheHub::new();
        hub.open_profile(&d, false);
        send(&mut hub, false, client(9), Call::Names, 1);
        let mut got = Vec::new();
        wait_until("names", || {
            replies(&mut hub, &mut got);
            !got.is_empty()
        });
        drop(hub);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(got[0].1, Outcome::Names(vec![]), "el borrado pedido no se aplico");
    }

    /// Los turnos son por renderer: abrir muchos `ctx` no da mas turnos que a otra pestana.
    #[test]
    fn turnos_por_renderer() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate: gate.clone(), bodies: HashMap::new() }));
        let a0 = Client { host: 1, page: 1, doc: 1, ctx: 0 };
        let h = open_handle(&mut hub, false, a0);
        send(&mut hub, false, a0, put_call(h, "https://a.example/x", vec![1; 1 << 20]), 2);
        // El renderer 1 encola una llamada en cada uno de 8 ctx; el renderer 2, una.
        for ctx in 1..9 {
            send(&mut hub, false, Client { host: 1, page: 1, doc: 1, ctx }, Call::Names, 10 + ctx);
        }
        let b = Client { host: 2, page: 2, doc: 1, ctx: 0 };
        send(&mut hub, false, b, Call::Names, 50);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        let mut got = Vec::new();
        wait_until("todas", || {
            replies(&mut hub, &mut got);
            got.len() == 10
        });
        let pos_b = got.iter().position(|(p, _)| *p == 2).unwrap();
        assert!(pos_b <= 2, "el renderer 2 espera a todos los ctx del 1: {:?}", got.iter().map(|x| x.0).collect::<Vec<_>>());
    }

    /// Un borrado va detras de lo que se pidio antes: lo escrito justo antes tambien se borra.
    #[test]
    fn el_borrado_va_detras_de_lo_encolado() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut hub = CacheHub::new();
        hub.open_store(Box::new(Gated { gate: gate.clone(), bodies: HashMap::new() }));
        let c = client(1);
        let h = open_handle(&mut hub, false, c);
        // El hilo se queda en la primera escritura; la segunda y el borrado esperan detras.
        send(&mut hub, false, c, put_call(h, "https://a.example/1", vec![1; 1024]), 2);
        send(&mut hub, false, c, put_call(h, "https://a.example/2", vec![1; 1024]), 3);
        hub.clear(false, |_, _, _| true);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        send(
            &mut hub,
            false,
            c,
            Call::Match { target: rsm_cache_wire::Target::Handle(h), query: None, options: Default::default(), mode: rsm_cache_wire::Mode::All, skip: 0 },
            4,
        );
        let mut got = Vec::new();
        wait_until("respuestas", || {
            replies(&mut hub, &mut got);
            got.len() == 3
        });
        assert_eq!(got[2].1, Outcome::Entries { entries: vec![], more: false });
    }
}
