//! Los ultimos formatos de medios que anuncio el navegador, vistos desde el hilo que lee el
//! canal: el del motor puede esperarlos mientras corre un script (`canPlayType` de HEVC,
//! `isTypeSupported` de VP9), como Chrome espera a saber que decodifica la GPU antes de responder.
//!
//! Mientras espera, el hilo del motor no contesta los `Ping` del navegador, que lo daria por
//! colgado (`hang_timeout`, 8 s) con el equipo cargado: esa espera es a proposito y acotada, asi
//! que los contesta el hilo que lee el canal ([`answers_ping`]).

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
    /// El hilo del motor esta en [`Gate::wait_decided`].
    waiting: AtomicBool,
}

/// Quita la marca de espera al salir, tambien si algo falla.
struct Waiting<'a>(&'a AtomicBool);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

static GATE: Gate = Gate::new();

impl Gate {
    pub const fn new() -> Gate {
        Gate { latest: Mutex::new(None), changed: Condvar::new(), gave_up: AtomicBool::new(false), waiting: AtomicBool::new(false) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Vec<String>>> {
        self.latest.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Lo ultimo anunciado dice que el proceso de GPU ya no esta arrancando. No espera.
    pub fn ready(&self) -> bool {
        self.lock().as_ref().is_some_and(|n| n.iter().any(|s| s == rsm_media::mime::GPU_READY))
    }

    /// Si el hilo del motor esta esperando a los formatos.
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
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
        self.waiting.store(true, Ordering::Release);
        let _waiting = Waiting(&self.waiting);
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

/// La del proceso: el hilo que lee el canal le entrega los formatos y el del motor espera en ella.
pub fn gate() -> &'static Gate {
    &GATE
}

/// Desde el hilo que lee el canal: la respuesta a un `Ping` si la tiene que dar el, porque el
/// del motor esta en la espera acotada de los formatos (no colgado).
pub fn answers_ping_with(g: &Gate, m: &rsm_protocol::ToRenderer) -> Option<rsm_protocol::ToBrowser> {
    match m {
        rsm_protocol::ToRenderer::Ping { seq } if g.waiting() => Some(rsm_protocol::ToBrowser::Pong { seq: *seq }),
        _ => None,
    }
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

    /// Solo mientras el motor espera los formatos contesta los `Ping` el hilo lector; antes y
    /// despues (tambien tras rendirse), el motor, como siempre.
    #[test]
    fn pings_answered_while_waiting() {
        let g = Arc::new(Gate::new());
        let ping = rsm_protocol::ToRenderer::Ping { seq: 7 };
        assert_eq!(answers_ping_with(&g, &ping), None);
        let other = g.clone();
        let t = std::thread::spawn(move || other.wait_decided(Duration::from_secs(3600)));
        while !g.waiting() {
            std::thread::yield_now();
        }
        assert_eq!(answers_ping_with(&g, &ping), Some(rsm_protocol::ToBrowser::Pong { seq: 7 }));
        assert_eq!(answers_ping_with(&g, &rsm_protocol::ToRenderer::Shutdown {}), None);
        g.deliver(&[rsm_media::mime::GPU_DECIDED.into()]);
        assert!(t.join().unwrap().is_some());
        assert_eq!(answers_ping_with(&g, &ping), None);
        assert!(g.wait_decided(Duration::ZERO).is_some());
        assert!(!g.waiting());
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
