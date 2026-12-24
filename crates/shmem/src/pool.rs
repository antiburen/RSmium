//! Un fondo de memoria que comparten varios hilos (los de los workers de una pagina): cada uno toma
//! de el lo que usa y lo devuelve al soltarlo o al acabar, acabe como acabe.

use crate::Budget;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// El fondo: lo que hay tomado y su tope.
pub struct Pool {
    used: AtomicUsize,
    cap: usize,
}

impl Pool {
    pub fn new(cap: usize) -> Pool {
        Pool { used: AtomicUsize::new(0), cap }
    }
    /// Bytes tomados ahora.
    pub fn used(&self) -> usize {
        self.used.load(Ordering::SeqCst)
    }
    /// Si quedan `n` bytes por tomar.
    pub fn has_room(&self, n: usize) -> bool {
        self.used().checked_add(n).is_some_and(|t| t <= self.cap)
    }
}

impl Budget for Pool {
    fn try_charge(&self, n: u64) -> bool {
        let n = usize::try_from(n).unwrap_or(usize::MAX);
        self.used.try_update(Ordering::SeqCst, Ordering::SeqCst, |u| u.checked_add(n).filter(|t| *t <= self.cap)).is_ok()
    }
    fn release(&self, n: u64) {
        let n = usize::try_from(n).unwrap_or(usize::MAX);
        let _ = self.used.try_update(Ordering::SeqCst, Ordering::SeqCst, |u| Some(u.saturating_sub(n)));
    }
}

thread_local! {
    static THREAD: OnceCell<Arc<Pool>> = const { OnceCell::new() };
    static HELD: RefCell<Held> = RefCell::default();
}

/// El fondo del que toma este hilo, si es de los que toman de uno.
pub fn thread_pool() -> Option<Arc<Pool>> {
    THREAD.with(|p| p.get().cloned())
}

/// Este hilo toma su memoria de `pool`.
pub fn set_thread_pool(pool: Arc<Pool>) {
    THREAD.with(|p| {
        let _ = p.set(pool);
    });
}

/// En un hilo con fondo, un presupuesto que cobra de `first` y del fondo, o de ninguno; en otro,
/// `first`.
pub fn also_in_pool(first: Arc<dyn Budget>) -> Arc<dyn Budget> {
    match thread_pool() {
        Some(pool) => Arc::new(Both(first, pool)),
        None => first,
    }
}

struct Both(Arc<dyn Budget>, Arc<Pool>);

impl Budget for Both {
    fn try_charge(&self, n: u64) -> bool {
        if !self.0.try_charge(n) {
            return false;
        }
        let fits = self.1.try_charge(n);
        if !fits {
            self.0.release(n);
        }
        fits
    }
    fn release(&self, n: u64) {
        self.0.release(n);
        self.1.release(n);
    }
}

/// Memoria de fuera del monton que cuenta en el fondo del hilo; se devuelve al soltarla. En un hilo
/// sin fondo no cuenta.
#[derive(Default)]
pub struct Charge(Option<(Arc<Pool>, u64)>);

impl Charge {
    /// `None` si ya no cabe en el fondo.
    pub fn take(bytes: usize) -> Option<Charge> {
        let Some(pool) = thread_pool() else { return Some(Charge(None)) };
        let n = bytes as u64;
        pool.try_charge(n).then(|| Charge(Some((pool, n))))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Some((pool, n)) = &self.0 {
            pool.release(*n);
        }
    }
}

/// Dice si una memoria apuntada sigue viva.
type Alive = Box<dyn Fn() -> bool>;

/// Memoria compartida que el hilo tiene, por su direccion.
#[derive(Default)]
struct Held {
    /// Si sigue viva y lo que se cobro por ella.
    items: HashMap<usize, (Alive, Charge)>,
    /// Bytes apuntados desde el ultimo repaso.
    added: usize,
}

impl Held {
    fn sweep(&mut self) {
        self.items.retain(|_, (alive, _)| alive());
        self.added = 0;
    }
}

/// Cada cuantos bytes apuntados se repasa lo que ya solo sujeta la lista.
const SWEEP_BYTES: usize = 8 << 20;

/// Cuenta en el fondo del hilo los `bytes` de una memoria compartida (los de un `Blob`, los pixeles
/// de un `ImageBitmap`), que esta en `at`, mientras `alive`; `false` si ya no caben. `alive` tiene que
/// sujetar una referencia debil, que impide reutilizar la direccion. En un hilo sin fondo no cuenta.
pub fn hold_outside(at: usize, bytes: usize, alive: impl Fn() -> bool + 'static) -> bool {
    if bytes == 0 || thread_pool().is_none() {
        return true;
    }
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        if h.items.contains_key(&at) {
            return true;
        }
        if h.added >= SWEEP_BYTES {
            h.sweep();
        }
        let charge = Charge::take(bytes).or_else(|| {
            h.sweep();
            Charge::take(bytes)
        });
        let Some(charge) = charge else { return false };
        h.added += bytes;
        h.items.insert(at, (Box::new(alive), charge));
        true
    })
}

/// Suelta lo apuntado que ya no tiene a nadie mas (tras una recoleccion).
pub fn sweep_held() {
    HELD.with(|h| h.borrow_mut().sweep());
}

/// Al acabar el hilo: suelta todo lo apuntado y devuelve su parte.
pub fn drop_held() {
    let held = HELD.with(|h| std::mem::take(&mut *h.borrow_mut()));
    drop(held);
}
