//! Un proveedor de ubicacion de mentira para las pruebas: nunca pregunta al sistema. El automatico
//! contesta al momento con [`FIX`] (con alta precision, con un fallo, para que la prueba vea que la
//! opcion llega); el manual contesta cuando la prueba quiere.

use rsm_sys::location::{Failure, Fix, Provider, Report, Subscription};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub const FIX: Fix = Fix {
    latitude: 40.5,
    longitude: -3.25,
    accuracy: 25.0,
    altitude: Some(600.0),
    altitude_accuracy: None,
    heading: None,
    speed: None,
    timestamp_ms: 1_700_000_000_000,
};

/// Una suscripcion que pidio el navegador.
#[derive(Clone)]
pub struct Watch {
    pub high_accuracy: bool,
    report: Arc<Report>,
    alive: Arc<AtomicBool>,
}

impl Watch {
    /// Sigue sin soltar.
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Como si el proveedor dijera algo (tambien tarde, ya soltada).
    pub fn report(&self, result: Result<Fix, Failure>) {
        (self.report)(result);
    }
}

#[derive(Default)]
pub struct Fake {
    manual: bool,
    watches: Mutex<Vec<Watch>>,
}

impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fake")
    }
}

struct Alive(Arc<AtomicBool>);

impl Subscription for Alive {}

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Fake {
    /// Uno que solo contesta lo que la prueba le mande ([`Fake::watches`]).
    pub fn manual() -> Fake {
        Fake { manual: true, ..Fake::default() }
    }

    /// Todas las suscripciones pedidas, por orden.
    pub fn watches(&self) -> Vec<Watch> {
        self.watches.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Provider for Fake {
    fn watch(&self, high_accuracy: bool, report: Report) -> Box<dyn Subscription> {
        let alive = Arc::new(AtomicBool::new(true));
        let watch = Watch { high_accuracy, report: Arc::new(report), alive: alive.clone() };
        if !self.manual {
            watch.report(if high_accuracy { Err(Failure::Unavailable) } else { Ok(FIX) });
        }
        self.watches.lock().unwrap_or_else(PoisonError::into_inner).push(watch);
        Box::new(Alive(alive))
    }
}
