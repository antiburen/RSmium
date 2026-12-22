//! Asignador que cuenta la memoria viva y su maximo, para medir en pruebas lo que ocupa algo de
//! verdad. Se instala en un binario de pruebas con
//! `#[global_allocator] static A: rsm_sys::alloc::Counting = rsm_sys::alloc::Counting;`.
//! Cuenta todos los hilos: ese binario debe medir con una sola prueba a la vez.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// El asignador del sistema, contando.
pub struct Counting;

// SAFETY: delega en `System` con los mismos argumentos; solo anade contadores atomicos.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
            let now = LIVE.fetch_add(new, Ordering::Relaxed) + new;
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        q
    }
}

/// Bytes vivos ahora.
pub fn live() -> usize {
    LIVE.load(Ordering::Relaxed)
}

/// Maximo de bytes vivos desde la ultima llamada a [`reset_peak`].
pub fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// Empieza a medir el maximo desde lo vivo ahora.
pub fn reset_peak() {
    PEAK.store(live(), Ordering::Relaxed);
}

thread_local! {
    // Constante y sin destructor: leerlo desde el asignador no asigna.
    static THREAD: Cell<isize> = const { Cell::new(0) };
}

/// El asignador del sistema, contando lo que cada hilo tiene vivo. Sin contadores compartidos:
/// vale para binarios de pruebas con muchos hilos que quieren un tope para cada uno. Lo que se
/// libera en un hilo distinto del que lo pidio resta en el que lo libera.
pub struct ThreadCounting;

fn add(bytes: isize) {
    let _ = THREAD.try_with(|c| c.set(c.get().wrapping_add(bytes)));
}

// SAFETY: delega en `System` con los mismos argumentos; solo anade un contador del hilo.
unsafe impl GlobalAlloc for ThreadCounting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            add(l.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            add(l.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        add(-(l.size() as isize));
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            add(new as isize - l.size() as isize);
        }
        q
    }
}

/// Bytes que este hilo ha pedido y no ha liberado el (con [`ThreadCounting`] instalado).
pub fn thread_bytes() -> isize {
    THREAD.try_with(Cell::get).unwrap_or(0)
}
