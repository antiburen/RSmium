//! Operaciones de WebCrypto en otros hilos del mismo proceso.
//!
//! Los pasos sincronos (WebIDL y normalizacion) se hacen en la llamada; lo costoso (generar RSA,
//! operaciones con la privada RSA, PBKDF2 con muchas iteraciones, datos grandes) va a un grupo de
//! hilos compartido por todas las ventanas del proceso ([`max_process_threads`]: la mitad de los nucleos,
//! entre 2 y 8), que atiende las ventanas por turnos (una operacion de cada una, y como mucho 4 a la vez de
//! la misma). Las promesas se resuelven en el hilo de la ventana,
//! cada una en su tarea y en el orden en que se pidieron: una operacion rapida que llega detras de una
//! lenta espera a que esta acabe. Lo barato, si no hay nada pendiente, se resuelve en la misma llamada.
//!
//! Por ventana hay un tope de operaciones pendientes ([`MAX_IN_FLIGHT`]) y de bytes que retienen
//! ([`MAX_PENDING_BYTES`]: datos y parametros copiados mas una cota del resultado, que se cuenta al
//! encolar y se libera al entregar); lo que se pase se rechaza con `OperationError`, salvo la primera
//! pendiente de la ventana, que siempre pasa (una sola operacion grande funciona como sin hilos). Cada operacion
//! tiene ademas su trabajo acotado en `rsm-crypto` (claves HMAC, PBKDF2, generacion RSA): casi todas
//! las hace CNG de una vez y no se pueden interrumpir.
//!
//! El material de las claves solo pasa entre hilos del renderer. Al cerrarse la ventana se suelta el
//! estado: lo que aun no empezo se descarta (y se borra), un PBKDF2 largo en curso se corta
//! ([`rsm_crypto::stoppable`]) y lo demas que tengan entre manos lo acaban (acotado); los hilos tiran
//! el resultado y siguen con otras ventanas o terminan; ninguna promesa queda retenida.
//!
//! Sin hilos (workers, documentos en blanco o un integrador sin servicios para otros hilos) todo
//! se hace en la llamada.

use crate::cx::{Cx, Res};
use rsm_crypto as c;
use rsm_js::{Rooted, Runtime, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Hilos de WebCrypto en todo el proceso como mucho: la mitad de los nucleos, entre 2 y 8 (el resto
/// queda para el hilo de las paginas, la composicion y los workers). Con todos ocupados, lo nuevo
/// espera en cola.
#[doc(hidden)]
pub fn max_process_threads() -> usize {
    (cores() / 2).clamp(2, 8)
}

/// Operaciones en curso a la vez de una misma ventana: hasta 4 y siempre menos que el grupo (salvo
/// con un grupo de 1), para que una ventana no lo ocupe entero.
fn max_window_threads() -> usize {
    4.min(max_process_threads() - 1).max(1)
}

fn cores() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(2, |n| n.get()))
}
/// Operaciones pendientes por ventana como mucho (en cola, en curso o esperando su turno para
/// resolverse); las siguientes se rechazan con `OperationError`.
pub(crate) const MAX_IN_FLIGHT: usize = 4096;
/// Bytes que pueden retener las operaciones pendientes de una ventana (datos y parametros
/// copiados y la cota de su resultado); la que se pase se rechaza con `OperationError`.
pub(crate) const MAX_PENDING_BYTES: usize = 256 << 20;

/// Bytes de un resultado (material envuelto, secretos derivados...): se borran al soltarse.
pub(crate) struct Wiped(pub Vec<u8>);

impl Drop for Wiped {
    fn drop(&mut self) {
        c::wipe(&mut self.0);
    }
}

/// Resultado de una operacion, aun sin pasar a JavaScript.
pub(crate) enum Out {
    Bytes(Wiped),
    Bool(bool),
    Key(Box<c::Key>),
    Generated(c::Generated),
    Data(c::KeyData),
}

pub(crate) type Outcome = Result<Out, c::Error>;
pub(crate) type Work = Box<dyn FnOnce() -> Outcome + Send>;

/// Una operacion lista para ejecutarse: `heavy` si merece otro hilo.
pub(crate) struct Job {
    pub heavy: bool,
    /// Bytes que retiene mientras espera.
    pub bytes: usize,
    pub work: Work,
}

struct Queue {
    jobs: VecDeque<(u64, Work)>,
    done: Vec<(u64, Outcome)>,
    /// Esta ventana esta en la cola del grupo.
    scheduled: bool,
    /// Operaciones de esta ventana en curso en el grupo.
    running: usize,
    closed: bool,
}

struct Shared {
    q: Mutex<Queue>,
    /// Numero de la ventana en el proceso, en orden de creacion (para [`held`]).
    seq: u64,
    /// La ventana se cerro: lo que se este ejecutando para ella y se pueda cortar, se corta.
    stop: Arc<AtomicBool>,
    /// Despierta el bucle de la ventana (`ThreadServices::wake` del integrador).
    wake: Box<dyn Fn() + Send + Sync>,
}

/// Grupo de hilos del proceso: ventanas con trabajo pendiente, por turnos.
struct Pool {
    windows: VecDeque<Arc<Shared>>,
    threads: usize,
    /// Hilos con una operacion entre manos (los demas estan buscando trabajo).
    busy: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { windows: VecDeque::new(), threads: 0, busy: 0 });

/// Operaciones ejecutandose ahora mismo en el proceso (contado alrededor de la operacion, aparte de
/// los contadores que deciden; para las pruebas).
static EXECUTING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn pool() -> std::sync::MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hilos de WebCrypto vivos en el proceso (para las pruebas).
#[doc(hidden)]
pub fn live_threads() -> usize {
    pool().threads
}

/// Operaciones de WebCrypto ejecutandose ahora mismo en el proceso (para las pruebas).
#[doc(hidden)]
pub fn executing() -> usize {
    EXECUTING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Operaciones cortadas a medias en el proceso (para las pruebas).
static CUT: AtomicUsize = AtomicUsize::new(0);

/// Operaciones de WebCrypto que se han dejado a medias al cerrarse su ventana.
#[doc(hidden)]
pub fn cut_short() -> usize {
    CUT.load(Ordering::SeqCst)
}

/// Siguiente numero de ventana.
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Retencion para las pruebas: con `Some`, cada hilo que recoge una operacion apunta el numero de su
/// ventana y espera antes de ejecutarla, hasta [`release`]. Asi las pruebas ven que se eligio y en que
/// orden sin depender de lo que tarde cada operacion.
static HOLD: Mutex<Option<Vec<u64>>> = Mutex::new(None);
static HOLD_CV: std::sync::Condvar = std::sync::Condvar::new();
static HOLDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn hold_lock() -> std::sync::MutexGuard<'static, Option<Vec<u64>>> {
    HOLD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pruebas: desde ahora los hilos retienen cada operacion que recogen (sin ejecutarla) hasta [`release`].
#[doc(hidden)]
pub fn hold() {
    *hold_lock() = Some(Vec::new());
    HOLDING.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Pruebas: numero de ventana (en orden de creacion) de cada operacion recogida y retenida, en el
/// orden en que se recogieron.
#[doc(hidden)]
pub fn held() -> Vec<u64> {
    hold_lock().clone().unwrap_or_default()
}

/// Pruebas: deja seguir a los hilos retenidos y a los siguientes.
#[doc(hidden)]
pub fn release() {
    HOLDING.store(false, std::sync::atomic::Ordering::SeqCst);
    *hold_lock() = None;
    HOLD_CV.notify_all();
}

/// Espera en la retencion de las pruebas si esta puesta (fuera de ellas, una lectura atomica).
fn gate(seq: u64) {
    if !HOLDING.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let mut h = hold_lock();
    let Some(list) = h.as_mut() else { return };
    list.push(seq);
    while h.is_some() {
        h = HOLD_CV.wait(h).unwrap_or_else(|e| e.into_inner());
    }
}

/// Estado de una ventana (en `Cx::crypto`).
struct Jobs {
    shared: Arc<Shared>,
    /// Promesas en el orden en que se pidieron, con los bytes que retiene cada operacion.
    order: VecDeque<(u64, Rooted, usize)>,
    /// Suma de esos bytes.
    pending_bytes: usize,
    /// Resultados recogidos que esperan su turno.
    results: HashMap<u64, Outcome>,
    next: u64,
    /// Tareas de entrega ya encoladas.
    queued: usize,
}

impl Drop for Jobs {
    fn drop(&mut self) {
        // La ventana se va: lo que no empezo se descarta y los hilos ya no entregan nada.
        self.shared.stop.store(true, Ordering::Relaxed);
        let (jobs, done) = {
            let mut q = lock(&self.shared);
            q.closed = true;
            (std::mem::take(&mut q.jobs), std::mem::take(&mut q.done))
        };
        drop(jobs);
        drop(done);
        // Y deja de estar en la cola del grupo.
        pool().windows.retain(|w| !Arc::ptr_eq(w, &self.shared));
    }
}

fn lock(s: &Shared) -> std::sync::MutexGuard<'_, Queue> {
    s.q.lock().unwrap_or_else(|e| e.into_inner())
}

/// Siguiente operacion del grupo: la primera ventana de la cola da una y, si le quedan mas, vuelve
/// al final. Orden de cerrojos: grupo y despues ventana.
fn next_job() -> Option<(Arc<Shared>, u64, Work)> {
    let mut p = pool();
    // Una vuelta como mucho: las ventanas que ya tienen su maximo en curso siguen en la cola.
    for _ in 0..p.windows.len() {
        let Some(w) = p.windows.pop_front() else { break };
        let mut q = lock(&w);
        if q.closed || q.jobs.is_empty() {
            q.scheduled = false;
            continue;
        }
        if q.running >= max_window_threads() {
            drop(q);
            p.windows.push_back(w);
            continue;
        }
        let Some((id, work)) = q.jobs.pop_front() else { continue };
        q.running += 1;
        p.busy += 1;
        q.scheduled = !q.jobs.is_empty();
        let again = q.scheduled;
        drop(q);
        if again {
            p.windows.push_back(w.clone());
        }
        return Some((w, id, work));
    }
    p.threads -= 1;
    None
}

/// Hilo del grupo: atiende operaciones hasta que no quede ninguna.
fn run() {
    while let Some((w, id, work)) = next_job() {
        gate(w.seq);
        // Con `panic = "abort"` (perfil de release) un panico termina el proceso: esto solo sirve en
        // las pruebas y en depuracion, donde evita que la promesa se quede sin resolver.
        EXECUTING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c::stoppable(w.stop.clone(), work)))
            .unwrap_or(Err(c::Error::Operation("The operation failed for an operation-specific reason")));
        if matches!(r, Err(c::Error::Operation(c::STOPPED))) {
            CUT.fetch_add(1, Ordering::SeqCst);
        }
        EXECUTING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        pool().busy -= 1;
        let mut q = lock(&w);
        q.running -= 1;
        if q.closed {
            drop(q);
            drop(r);
            continue;
        }
        q.done.push((id, r));
        drop(q);
        (w.wake)();
    }
}

/// Como despertar a la ventana desde otro hilo, si esta ventana puede usar hilos.
fn services(cx: &Cx) -> Option<Box<dyn Fn() + Send + Sync>> {
    if rsm_webapi_core::blank::is_blank_frame(cx) {
        return None;
    }
    let s = cx.host().thread_services()?;
    Some(Box::new(move || s.wake()))
}

/// Hay operaciones de esta ventana esperando en otros hilos o su turno.
fn busy(cx: &Cx) -> bool {
    cx.crypto.borrow().as_ref().and_then(|b| b.downcast_ref::<Jobs>()).is_some_and(|j| !j.order.is_empty())
}

/// Ejecuta `job` para la promesa `p`: en la llamada si es barato y no hay nada pendiente (o si no
/// hay hilos), si no en el grupo de hilos. `settle` pasa el resultado a JavaScript.
pub(crate) fn submit(cx: &Cx, rt: &mut Runtime, p: Value, job: Job, settle: fn(&Cx, &mut Runtime, Value, Outcome) -> Res<()>) -> Res<()> {
    let threaded = if job.heavy || busy(cx) { services(cx) } else { None };
    let Some(wake) = threaded else {
        let r = (job.work)();
        return settle(cx, rt, p, r);
    };
    let mut slot = cx.crypto.borrow_mut();
    if slot.as_ref().is_none_or(|b| !b.is::<Jobs>()) {
        let shared = Arc::new(Shared {
            q: Mutex::new(Queue { jobs: VecDeque::new(), done: Vec::new(), scheduled: false, running: 0, closed: false }),
            seq: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            stop: Arc::default(),
            wake,
        });
        *slot = Some(Box::new(Jobs { shared, order: VecDeque::new(), pending_bytes: 0, results: HashMap::new(), next: 0, queued: 0 }));
    }
    let Some(jobs) = slot.as_mut().and_then(|b| b.downcast_mut::<Jobs>()) else { return Ok(()) };
    if jobs.order.len() >= MAX_IN_FLIGHT {
        drop(slot);
        return settle(cx, rt, p, Err(c::Error::Operation("Too many cryptographic operations in progress")));
    }
    // La primera pendiente siempre pasa: una sola operacion grande funciona como sin hilos.
    if !jobs.order.is_empty() && jobs.pending_bytes.saturating_add(job.bytes) > MAX_PENDING_BYTES {
        drop(slot);
        drop(job);
        return settle(cx, rt, p, Err(c::Error::Operation("Too much data in pending cryptographic operations")));
    }
    jobs.pending_bytes += job.bytes;
    let id = jobs.next;
    jobs.next += 1;
    jobs.order.push_back((id, rt.root(p), job.bytes));
    let shared = jobs.shared.clone();
    drop(slot);
    let spawn = {
        let mut pl = pool();
        let mut q = lock(&shared);
        q.jobs.push_back((id, job.work));
        if !q.scheduled {
            q.scheduled = true;
            pl.windows.push_back(shared.clone());
        }
        drop(q);
        // Un hilo nuevo solo si hay trabajo que ningun hilo libre vaya a recoger: operaciones en cola
        // de ventanas que aun pueden tener mas en curso.
        let maxw = max_window_threads();
        let runnable: usize = pl
            .windows
            .iter()
            .map(|w| {
                let q = lock(w);
                if q.closed { 0 } else { q.jobs.len().min(maxw.saturating_sub(q.running)) }
            })
            .sum();
        let free = pl.threads - pl.busy;
        let more = pl.threads < max_process_threads() && runnable > free;
        if more {
            pl.threads += 1;
        }
        more
    };
    if spawn && std::thread::Builder::new().name("rsm-webcrypto".into()).spawn(run).is_err() {
        // Sin hilo nuevo: si no queda ninguno en el proceso, se atiende aqui mismo.
        let alone = {
            let mut pl = pool();
            if pl.threads == 1 {
                true
            } else {
                pl.threads -= 1;
                false
            }
        };
        if alone {
            run();
        }
    }
    Ok(())
}

/// Hay resultados por entregar (para `next_wakeup`).
pub(crate) fn ready(cx: &Cx) -> bool {
    let slot = cx.crypto.borrow();
    let Some(j) = slot.as_ref().and_then(|b| b.downcast_ref::<Jobs>()) else { return false };
    j.order.front().is_some_and(|(id, _, _)| j.results.contains_key(id)) || !lock(&j.shared).done.is_empty()
}

/// Recoge lo que acabaron los hilos y encola una tarea por cada promesa que ya puede resolverse en
/// su orden. Las tareas no llevan el resultado: cada una saca el siguiente al ejecutarse, asi que si
/// la cola de tareas esta llena no se pierde nada (se vuelve a intentar en el siguiente bombeo).
/// Devuelve si encolo algo.
pub(crate) fn pump(cx: &Cx, settle: fn(&Cx, &mut Runtime, Value, Outcome) -> Res<()>) -> bool {
    let want = {
        let mut slot = cx.crypto.borrow_mut();
        let Some(j) = slot.as_mut().and_then(|b| b.downcast_mut::<Jobs>()) else { return false };
        let done = std::mem::take(&mut lock(&j.shared).done);
        j.results.extend(done);
        let ready = j.order.iter().take_while(|(id, _, _)| j.results.contains_key(id)).count();
        ready.saturating_sub(j.queued)
    };
    let mut did = false;
    for _ in 0..want {
        let dropped = cx.page.borrow().ev.dropped_tasks;
        rsm_webapi_core::eventloop::queue_task(cx, Box::new(move |cx, rt| deliver(cx, rt, settle)));
        if cx.page.borrow().ev.dropped_tasks != dropped {
            break;
        }
        if let Some(j) = cx.crypto.borrow_mut().as_mut().and_then(|b| b.downcast_mut::<Jobs>()) {
            j.queued += 1;
        }
        did = true;
    }
    did
}

/// Tarea de entrega: resuelve la promesa mas antigua si su resultado esta listo.
fn deliver(cx: &Cx, rt: &mut Runtime, settle: fn(&Cx, &mut Runtime, Value, Outcome) -> Res<()>) -> Res<()> {
    let next = {
        let mut slot = cx.crypto.borrow_mut();
        let Some(j) = slot.as_mut().and_then(|b| b.downcast_mut::<Jobs>()) else { return Ok(()) };
        j.queued = j.queued.saturating_sub(1);
        let ready = j.order.front().is_some_and(|(id, _, _)| j.results.contains_key(id));
        if !ready {
            return Ok(());
        }
        let Some((id, p, held)) = j.order.pop_front() else { return Ok(()) };
        j.pending_bytes = j.pending_bytes.saturating_sub(held);
        let Some(r) = j.results.remove(&id) else { return Ok(()) };
        (p, r)
    };
    let (p, r) = next;
    let v = p.get(rt);
    settle(cx, rt, v, r)
}
