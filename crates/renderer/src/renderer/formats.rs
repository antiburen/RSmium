//! Los ultimos formatos de medios que anuncio el navegador, vistos desde el hilo que lee el
//! canal: el del motor puede esperarlos mientras corre un script (`canPlayType` de HEVC,
//! `isTypeSupported` de VP9), como Chrome espera a saber que decodifica la GPU antes de responder.

use rsm_media::mime::Formats;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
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

impl Gate {
    pub const fn new() -> Gate {
        Gate { latest: Mutex::new(None), changed: Condvar::new(), gave_up: AtomicBool::new(false) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Vec<String>>> {
        self.latest.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn deliver(&self, names: &[String]) {
        *self.lock() = Some(names.to_vec());
        self.changed.notify_all();
    }

    /// Los formatos en cuanto digan que el proceso de GPU esta decidido, hasta `limit`.
    pub fn wait_decided(&self, limit: Duration) -> Option<Formats> {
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
            g = self.changed.wait_timeout(g, left).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}

/// Desde el hilo que lee el canal.
pub fn deliver(names: &[String]) {
    GATE.deliver(names);
}

/// Desde el hilo del motor.
pub fn wait_decided() -> Option<Formats> {
    GATE.wait_decided(WAIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
        let f = g.wait_decided(Duration::from_secs(3600)).expect("formatos decididos");
        assert!(f.has("hevc") && f.gpu_decided());
        t.join().unwrap();
    }

    /// Si no llegan a tiempo se responde sin ellos, y no se vuelve a esperar.
    #[test]
    fn gives_up_once() {
        let g = Gate::new();
        assert!(g.wait_decided(Duration::ZERO).is_none());
        g.deliver(&[rsm_media::mime::GPU_DECIDED.into()]);
        assert!(g.wait_decided(Duration::from_secs(3600)).is_none(), "ya se rindio");
    }
}
