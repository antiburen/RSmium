//! Sensores de mentira para las pruebas: el equipo tiene los que la prueba le ponga y dicen lo que
//! ella diga.

use super::{Kind, Reading, Sensors};
use rsm_sys::sensors::{Report, Subscription};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
struct Inner {
    present: [Option<Reading>; 4],
    watching: Vec<(u64, Kind, Arc<Report>)>,
    opened: u64,
}

#[derive(Default, Clone)]
pub struct Fake(Arc<Mutex<Inner>>);

impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sensores de mentira")
    }
}

fn index(kind: Kind) -> usize {
    super::KINDS.iter().position(|k| *k == kind).unwrap_or(0)
}

impl Fake {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// El equipo tiene el sensor `kind`, que dice `reading`.
    pub fn set(&self, kind: Kind, reading: Reading) {
        let tell: Vec<Arc<Report>> = {
            let mut s = self.lock();
            s.present[index(kind)] = Some(reading);
            s.watching.iter().filter(|(_, k, _)| *k == kind).map(|(_, _, r)| r.clone()).collect()
        };
        for report in tell {
            report(reading);
        }
    }

    /// Los sensores que hay abiertos ahora.
    pub fn open(&self) -> Vec<Kind> {
        self.lock().watching.iter().map(|w| w.1).collect()
    }
}

struct Open(Fake, u64);

impl Subscription for Open {}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.lock().watching.retain(|w| w.0 != self.1);
    }
}

impl Sensors for Fake {
    fn watch(&self, kind: Kind, _interval_ms: u32, report: Report) -> Option<Box<dyn Subscription>> {
        let report = Arc::new(report);
        let (id, now) = {
            let mut s = self.lock();
            let now = s.present[index(kind)]?;
            s.opened += 1;
            let id = s.opened;
            s.watching.push((id, kind, report.clone()));
            (id, now)
        };
        report(now);
        Some(Box::new(Open(self.clone(), id)))
    }
}
