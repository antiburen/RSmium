//! Operaciones de WebCrypto en otros hilos del mismo proceso.
//!
//! Los pasos sincronos (WebIDL y normalizacion) se hacen en la llamada; lo costoso (generar RSA,
//! operaciones con la privada RSA, PBKDF2 con muchas iteraciones, datos grandes) va a hasta
//! [`MAX_THREADS`] hilos por ventana. Las promesas se resuelven en el hilo de la ventana, cada una en
//! su tarea y en el orden en que se pidieron: una operacion rapida que llega detras de una lenta
//! espera a que esta acabe. Lo barato, si no hay nada pendiente, se resuelve en la misma llamada.
//! Por ventana hay un tope de operaciones pendientes ([`MAX_IN_FLIGHT`]) y de bytes que retienen
//! ([`MAX_PENDING_BYTES`]); lo que se pase se rechaza con `OperationError`.
//!
//! El material de las claves solo pasa entre hilos del renderer. Al cerrarse la ventana se suelta el
//! estado: lo que aun no empezo se descarta (y se borra), los hilos acaban lo que tienen entre manos,
//! tiran el resultado y terminan; ninguna promesa queda retenida.
//!
//! Sin hilos (workers, documentos en blanco o un integrador sin servicios para otros hilos) todo
//! se hace en la llamada, como antes.

use crate::cx::{Cx, Res};
use rsm_crypto as c;
use rsm_js::{Rooted, Runtime, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Hilos por ventana como mucho.
const MAX_THREADS: usize = 4;
/// Operaciones pendientes por ventana como mucho (en cola, en curso o esperando su turno para
/// resolverse); las siguientes se rechazan con `OperationError`.
pub(crate) const MAX_IN_FLIGHT: usize = 4096;
/// Bytes que pueden retener las operaciones pendientes de una ventana (datos y parametros
/// copiados); la que se pase se rechaza con `OperationError`.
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
    threads: usize,
    closed: bool,
}

struct Shared {
    q: Mutex<Queue>,
    /// Despierta el bucle de la ventana (`ThreadServices::wake` del integrador).
    wake: Box<dyn Fn() + Send + Sync>,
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
        let (jobs, done) = match self.shared.q.lock() {
            Ok(mut q) => {
                q.closed = true;
                (std::mem::take(&mut q.jobs), std::mem::take(&mut q.done))
            }
            Err(_) => return,
        };
        drop(jobs);
        drop(done);
    }
}

fn lock(s: &Shared) -> std::sync::MutexGuard<'_, Queue> {
    s.q.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hilo de trabajo: atiende la cola hasta vaciarla o hasta que la ventana se cierre.
fn run(shared: Arc<Shared>) {
    loop {
        let (id, work) = {
            let mut q = lock(&shared);
            match (q.closed, q.jobs.pop_front()) {
                (false, Some(j)) => j,
                _ => {
                    q.threads -= 1;
                    return;
                }
            }
        };
        // Un panico (no deberia haberlo) no deja la promesa sin resolver ni se lleva el hilo.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .unwrap_or(Err(c::Error::Operation("The operation failed for an operation-specific reason")));
        let mut q = lock(&shared);
        if q.closed {
            drop(q);
            drop(r);
            continue;
        }
        q.done.push((id, r));
        drop(q);
        (shared.wake)();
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
/// hay hilos), si no en otro hilo. `settle` pasa el resultado a JavaScript.
pub(crate) fn submit(cx: &Cx, rt: &mut Runtime, p: Value, job: Job, settle: fn(&Cx, &mut Runtime, Value, Outcome) -> Res<()>) -> Res<()> {
    let threaded = if job.heavy || busy(cx) { services(cx) } else { None };
    let Some(wake) = threaded else {
        let r = (job.work)();
        return settle(cx, rt, p, r);
    };
    let mut slot = cx.crypto.borrow_mut();
    if slot.as_ref().is_none_or(|b| !b.is::<Jobs>()) {
        let shared = Arc::new(Shared { q: Mutex::new(Queue { jobs: VecDeque::new(), done: Vec::new(), threads: 0, closed: false }), wake });
        *slot = Some(Box::new(Jobs { shared, order: VecDeque::new(), pending_bytes: 0, results: HashMap::new(), next: 0, queued: 0 }));
    }
    let Some(jobs) = slot.as_mut().and_then(|b| b.downcast_mut::<Jobs>()) else { return Ok(()) };
    if jobs.order.len() >= MAX_IN_FLIGHT {
        drop(slot);
        return settle(cx, rt, p, Err(c::Error::Operation("Too many cryptographic operations in progress")));
    }
    if jobs.pending_bytes.saturating_add(job.bytes) > MAX_PENDING_BYTES {
        drop(slot);
        drop(job);
        return settle(cx, rt, p, Err(c::Error::Operation("Too much data in pending cryptographic operations")));
    }
    jobs.pending_bytes += job.bytes;
    let id = jobs.next;
    jobs.next += 1;
    jobs.order.push_back((id, rt.root(p), job.bytes));
    let spawn = {
        let mut q = lock(&jobs.shared);
        q.jobs.push_back((id, job.work));
        let more = q.threads < MAX_THREADS;
        if more {
            q.threads += 1;
        }
        more
    };
    if spawn {
        let shared = jobs.shared.clone();
        let started = std::thread::Builder::new().name("rsm-webcrypto".into()).spawn(move || run(shared));
        if started.is_err() {
            // Sin hilo nuevo: si no queda ninguno, se atiende aqui mismo.
            let alone = {
                let mut q = lock(&jobs.shared);
                q.threads -= 1;
                if q.threads == 0 {
                    q.threads = 1;
                    true
                } else {
                    false
                }
            };
            if alone {
                run(jobs.shared.clone());
            }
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
