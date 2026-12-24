//! Mandos de mentira para las pruebas: estan como la prueba los deje.

use super::{Pad, Pads, SLOTS, Snapshot};
use std::sync::{Mutex, PoisonError};

#[derive(Default, Debug)]
pub struct Fake {
    slots: Mutex<Snapshot>,
    rumbles: Mutex<Vec<(usize, u16, u16)>>,
}

impl Fake {
    /// Lo que hay desde ahora en el puesto `slot`.
    pub fn set(&self, slot: usize, pad: Option<Pad>) {
        if slot < SLOTS {
            self.slots.lock().unwrap_or_else(PoisonError::into_inner)[slot] = pad;
        }
    }

    /// Las ordenes de vibracion recibidas: puesto y los dos motores.
    pub fn rumbles(&self) -> Vec<(usize, u16, u16)> {
        self.rumbles.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Pads for Fake {
    fn read(&self, slot: usize) -> Option<Pad> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner).get(slot).copied().flatten()
    }

    fn rumble(&self, slot: usize, strong: u16, weak: u16) {
        self.rumbles.lock().unwrap_or_else(PoisonError::into_inner).push((slot, strong, weak));
    }
}
