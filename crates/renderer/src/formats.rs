//! Los ultimos formatos de medios que anuncio el navegador, vistos desde el hilo que lee el
//! canal: el del motor puede esperarlos mientras corre un script (`canPlayType` de HEVC,
//! `isTypeSupported` de VP9), como Chrome espera a saber que decodifica la GPU antes de responder.
//!
//! Mientras espera, el hilo del motor no contesta al navegador, que lo daria por colgado con el
//! equipo cargado: la espera no es culpa de la pagina y se lo dice cada poco
//! ([`crate::renderer::still_waiting`]).

use crate::renderer::{WAIT_NOTICE, still_waiting};
use rsm_media::mime::Formats;
use rsm_sys::ipc::Channel;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Lo mas que se espera. Chrome espera sin plazo; aqui el navegador ya da el proceso de GPU por
/// perdido (y lo dice) tras 15 s sin avanzar al arrancar, y con el equipo cargado arrancar lleva
/// mas de 8 s. Tras esto se responde con lo que haya y no se vuelve a esperar.
pub const WAIT: Duration = Duration::from_secs(20);

pub struct Gate {
    latest: Mutex<Option<Vec<String>>>,
    changed: Condvar,
    gave_up: AtomicBool,
}

static GATE: Gate = Gate::new();
static CHANNEL: OnceLock<Arc<Channel>> = OnceLock::new();

/// Lo llama el proceso al arrancar con su canal.
pub fn install(chan: Arc<Channel>) {
    let _ = CHANNEL.set(chan);
}

impl Gate {
    pub const fn new() -> Gate {
        Gate { latest: Mutex::new(None), changed: Condvar::new(), gave_up: AtomicBool::new(false) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Vec<String>>> {
        self.latest.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Lo ultimo anunciado dice que el proceso de GPU ya no esta arrancando. No espera.
    pub fn ready(&self) -> bool {
        self.lock().as_ref().is_some_and(|n| n.iter().any(|s| s == rsm_media::mime::GPU_READY))
    }

    pub fn deliver(&self, names: &[String]) {
        *self.lock() = Some(names.to_vec());
        self.changed.notify_all();
    }

    /// Los formatos en cuanto digan que el proceso de GPU esta decidido, hasta `limit`. Cada
    /// `every` que sigue esperando llama a `still_waiting`.
    pub fn wait_decided(&self, limit: Duration, every: Duration, mut still_waiting: impl FnMut()) -> Option<Formats> {
        if self.gave_up.load(Ordering::Acquire) {
            return None;
        }
        let end = Instant::now() + limit;
        let mut g = self.lock();
        loop {
            if let Some(names) = g.as_ref().filter(|n| Formats::new(n.to_vec()).gpu_decided()) {
                return Some(Formats::new(names.clone()));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.gave_up.store(true, Ordering::Release);
                return None;
            }
            let (next, slept) = self.changed.wait_timeout(g, left.min(every)).unwrap_or_else(|p| p.into_inner());
            g = next;
            if slept.timed_out() {
                // Sin el cerrojo: el hilo que lee el canal lo necesita para entregar.
                drop(g);
                still_waiting();
                g = self.lock();
            }
        }
    }
}

/// La del proceso: el hilo que lee el canal le entrega los formatos y el del motor espera en ella.
pub fn gate() -> &'static Gate {
    &GATE
}

/// Desde el hilo del motor.
pub fn wait_decided() -> Option<Formats> {
    GATE.wait_decided(WAIT, WAIT_NOTICE, || CHANNEL.get().into_iter().for_each(|c| still_waiting(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Espera a los formatos con la marca: los de antes no valen; llegan desde otro hilo.
    #[test]
    fn waits_until_the_gpu_is_decided() {
        let g = Arc::new(Gate::new());
        g.deliver(&["mp4".into()]);
        let other = g.clone();
        let t = std::thread::spawn(move || {
            other.deliver(&["mp4".into(), "hevc".into()]);
            other.deliver(&["mp4".into(), "hevc".into(), rsm_media::mime::GPU_DECIDED.into()]);
        });
        // Sin plazo real: termina en cuanto llega la marca.
        let f = g.wait_decided(Duration::from_secs(3600), Duration::from_secs(3600), || {}).expect("formatos decididos");
        assert!(f.has("hevc") && f.gpu_decided());
        t.join().unwrap();
    }

    /// Mientras espera avisa cada poco; con los formatos ya decididos, ni una vez.
    #[test]
    fn says_it_is_still_waiting() {
        let g = Arc::new(Gate::new());
        let other = g.clone();
        let (told, hears) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || other.wait_decided(Duration::from_secs(3600), Duration::from_millis(1), || told.send(()).unwrap()));
        // Los topes solo cortan un cuelgue.
        for _ in 0..3 {
            hears.recv_timeout(Duration::from_secs(600)).expect("aviso de que sigue esperando");
        }
        g.deliver(&[rsm_media::mime::GPU_DECIDED.into()]);
        assert!(t.join().unwrap().is_some());
        assert!(g.wait_decided(Duration::ZERO, Duration::ZERO, || panic!("ya estaban")).is_some());
    }

    /// Si no llegan a tiempo se responde sin ellos, y no se vuelve a esperar.
    #[test]
    fn gives_up_once() {
        let g = Gate::new();
        assert!(g.wait_decided(Duration::ZERO, Duration::from_secs(1), || {}).is_none());
        g.deliver(&[rsm_media::mime::GPU_DECIDED.into()]);
        assert!(g.wait_decided(Duration::from_secs(3600), Duration::from_secs(1), || {}).is_none(), "ya se rindio");
    }
}
