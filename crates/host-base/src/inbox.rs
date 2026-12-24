//! Cola de mensajes hacia el hilo de interfaz, con despertador del bucle de eventos.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Inbox<T> {
    q: Mutex<VecDeque<T>>,
    cv: Condvar,
    waker: Waker,
}

impl<T> Inbox<T> {
    pub fn new(waker: Waker) -> Arc<Inbox<T>> {
        Arc::new(Inbox { q: Mutex::new(VecDeque::new()), cv: Condvar::new(), waker })
    }

    pub fn push(&self, m: T) {
        self.q.lock().unwrap_or_else(|p| p.into_inner()).push_back(m);
        self.cv.notify_all();
        (self.waker)();
    }

    pub fn wake(&self) {
        (self.waker)();
    }

    /// Saca como mucho `max` mensajes.
    pub fn drain(&self, max: usize) -> Vec<T> {
        let mut q = self.q.lock().unwrap_or_else(|p| p.into_inner());
        let n = q.len().min(max);
        q.drain(..n).collect()
    }

    pub fn len(&self) -> usize {
        self.q.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Espera hasta que haya algo o pase `timeout` (para pruebas sin bucle de ventanas).
    pub fn wait(&self, timeout: Duration) {
        let q = self.q.lock().unwrap_or_else(|p| p.into_inner());
        if q.is_empty() {
            let _ = self.cv.wait_timeout(q, timeout);
        }
    }
}
