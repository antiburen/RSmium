//! Hilos para decodificar fuera del hilo principal. Son comunes a todas las paginas del
//! proceso y se crean con el primer trabajo.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

/// Pila de cada hilo: basta para los decodificadores y el analisis de SVG.
const STACK: usize = 2 << 20;

fn queue() -> &'static Arc<Queue> {
    static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let q = Arc::new(Queue::default());
        let n = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
        for _ in 0..n {
            let q = q.clone();
            // Si no se puede crear el hilo, quedan los demas.
            let _ = std::thread::Builder::new().name("rsm-decode".into()).stack_size(STACK).spawn(move || {
                loop {
                    let job = {
                        let mut g = q.jobs.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            if let Some(j) = g.pop_front() {
                                break j;
                            }
                            g = q.ready.wait(g).unwrap_or_else(|p| p.into_inner());
                        }
                    };
                    job();
                }
            });
        }
        q
    })
}

pub(crate) fn spawn(job: impl FnOnce() + Send + 'static) {
    let q = queue();
    q.jobs.lock().unwrap_or_else(|p| p.into_inner()).push_back(Box::new(job));
    q.ready.notify_one();
}
