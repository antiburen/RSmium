//! Canal como `std::sync::mpsc` cuya espera con plazo puede ser de alta resolucion.
//!
//! Sin `precise`, [`Receiver::recv_timeout`] es el de `mpsc`: Windows despierta con la resolucion
//! del reloj del sistema (unos 15,6 ms). Con `precise` espera a la vez un evento y un
//! temporizador de alta resolucion (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), que afina solo esa
//! espera, sin subir la frecuencia del reloj de todo el equipo. Hay un evento y un temporizador
//! por canal, creados en la primera espera precisa; si no se pueden crear (limite de handles,
//! politica, Windows antiguo), se espera como siempre.
//!
//! Quien envia solo llama al sistema cuando el receptor puede estar dormido (`waiting`).

use crate::w32::{self, k32};
use std::cell::OnceCell;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::sync::mpsc::{self, RecvError, RecvTimeoutError, SendError, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Quien espera un temporizador que vence antes de esto pide una espera precisa.
pub const SOON: Duration = Duration::from_millis(100);

/// Vueltas antes de dormir en una espera precisa.
const SPINS: u32 = 11;

#[derive(Default)]
struct Shared {
    /// El receptor va a dormir en una espera precisa y nadie le ha senalado todavia.
    waiting: AtomicBool,
    /// Evento de reinicio automatico, creado por el receptor antes de su primera espera precisa.
    event: OnceLock<Option<OwnedHandle>>,
}

impl Shared {
    /// Tras dejar algo en el canal (un mensaje, o el cierre de un emisor).
    ///
    /// No se pierde ningun aviso. El receptor, cada vez antes de dormir: pone `waiting`, barrera,
    /// mira el canal. Aqui: se deja en el canal, barrera, se mira `waiting`. Las dos barreras
    /// `SeqCst` tienen un orden entre si: si la del receptor va despues, ve lo dejado y no duerme;
    /// si va antes, aqui se ve su `waiting` (y se senala) o el `false` de otro emisor que se lo
    /// quito despues, y ese senala. El evento queda senalado hasta que alguien lo espera.
    fn notify(&self) {
        fence(Ordering::SeqCst);
        if self.waiting.load(Ordering::SeqCst)
            && self.waiting.swap(false, Ordering::SeqCst)
            && let Some(Some(event)) = self.event.get()
        {
            #[cfg(test)]
            tests::signalled();
            // SAFETY: handle de evento valido mientras viva `self`.
            unsafe { k32::SetEvent(event.as_raw_handle()) };
        }
    }
}

/// Extremo que envia. Al soltarse, despierta al receptor (que ve el canal cerrado si era el ultimo).
pub struct Sender<T> {
    /// Solo es `None` mientras se suelta.
    tx: Option<mpsc::Sender<T>>,
    shared: Arc<Shared>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender { tx: self.tx.clone(), shared: self.shared.clone() }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // El canal se cierra antes de avisar.
        self.tx = None;
        self.shared.notify();
    }
}

impl<T> Sender<T> {
    pub fn send(&self, message: T) -> Result<(), SendError<T>> {
        let Some(tx) = &self.tx else { return Err(SendError(message)) };
        tx.send(message)?;
        self.shared.notify();
        Ok(())
    }
}

/// Extremo que recibe.
pub struct Receiver<T> {
    rx: mpsc::Receiver<T>,
    shared: Arc<Shared>,
    timer: OnceCell<Option<OwnedHandle>>,
}

/// Un canal sin limite de mensajes, como `mpsc::channel`.
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Shared::default());
    (Sender { tx: Some(tx), shared: shared.clone() }, Receiver { rx, shared, timer: OnceCell::new() })
}

fn new_event() -> Option<OwnedHandle> {
    #[cfg(test)]
    if tests::denied() {
        return None;
    }
    // SAFETY: punteros nulos permitidos (sin atributos ni nombre); reinicio automatico.
    let h = unsafe { k32::CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    w32::owned_or_null(h).ok()
}

fn new_timer() -> Option<OwnedHandle> {
    #[cfg(test)]
    if tests::denied() {
        return None;
    }
    let access = k32::SYNCHRONIZE | k32::TIMER_MODIFY_STATE;
    // SAFETY: punteros nulos permitidos (sin atributos ni nombre).
    let h = unsafe { k32::CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), k32::CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, access) };
    w32::owned_or_null(h).ok()
}

impl<T> Receiver<T> {
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        self.rx.try_recv()
    }

    pub fn recv(&self) -> Result<T, RecvError> {
        self.rx.recv()
    }

    /// Como `mpsc::Receiver::recv_timeout`. Con `precise`, `Timeout` llega poco despues del plazo
    /// (nunca antes) en lugar de con la resolucion del reloj del sistema.
    pub fn recv_timeout(&self, timeout: Duration, precise: bool) -> Result<T, RecvTimeoutError> {
        if !precise || timeout.is_zero() {
            return self.rx.recv_timeout(timeout);
        }
        // Con mensajes en cola no hace falta ni mirar el reloj.
        if let Ok(m) = self.rx.try_recv() {
            return Ok(m);
        }
        let event = self.shared.event.get_or_init(new_event);
        let timer = self.timer.get_or_init(new_timer);
        let (Some(event), Some(timer), Some(deadline)) = (event, timer, Instant::now().checked_add(timeout)) else {
            return self.rx.recv_timeout(timeout);
        };
        let result = self.wait(event, timer, deadline);
        self.shared.waiting.store(false, Ordering::SeqCst);
        result
    }

    fn wait(&self, event: &OwnedHandle, timer: &OwnedHandle, deadline: Instant) -> Result<T, RecvTimeoutError> {
        // Como `mpsc`, antes de dormir se insiste un poco: con mensajes seguidos sale mucho mas
        // barato que ir y volver del nucleo.
        for step in 0..SPINS {
            match self.rx.try_recv() {
                Ok(m) => return Ok(m),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) if step < 7 => (0..1 << step).for_each(|_| std::hint::spin_loop()),
                Err(TryRecvError::Empty) => std::thread::yield_now(),
            }
        }
        let handles = [event.as_raw_handle(), timer.as_raw_handle()];
        loop {
            // Antes de mirar el canal, cada vez (ver `Shared::notify`).
            self.shared.waiting.store(true, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            match self.rx.try_recv() {
                Ok(m) => return Ok(m),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            // Negativo: relativo, en unidades de 100 ns. Hacia arriba, para no despertar antes del
            // plazo y volver a esperar lo que falte.
            let due = -(left.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64);
            // SAFETY: temporizador valido; `due` vive durante la llamada; sin rutina de aviso.
            // Armarlo lo deja sin senalar aunque hubiera vencido en una espera anterior.
            if unsafe { k32::SetWaitableTimer(timer.as_raw_handle(), &due, 0, std::ptr::null(), std::ptr::null(), 0) } == 0 {
                self.shared.waiting.store(false, Ordering::SeqCst);
                return self.rx.recv_timeout(left);
            }
            #[cfg(test)]
            tests::before_wait();
            // SAFETY: dos handles validos, vivos mientras viva `self`.
            let woken = unsafe { k32::WaitForMultipleObjects(2, handles.as_ptr(), 0, k32::INFINITE) };
            #[cfg(test)]
            tests::woken(woken == k32::WAIT_OBJECT_0 + 1);
            if woken != k32::WAIT_OBJECT_0 + 1 {
                // La espera acabo antes que el temporizador: no se deja armado.
                // SAFETY: temporizador valido.
                unsafe { k32::CancelWaitableTimer(timer.as_raw_handle()) };
                if woken != k32::WAIT_OBJECT_0 {
                    self.shared.waiting.store(false, Ordering::SeqCst);
                    return self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
