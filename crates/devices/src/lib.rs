//! El lado del navegador de los dispositivos del equipo: quien puede pedir, que esta en marcha y
//! para quien, y lo que se manda a cada renderer. Sin procesos ni E/S: el integrador (`rsm-host`)
//! dice que paginas se ven y manda lo que se deja para enviar.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod gamepad;
pub mod location;

use std::sync::Arc;

/// De donde salen los dispositivos; sin proveedor, las paginas no tienen ninguno de ese tipo.
#[derive(Clone, Debug, Default)]
pub struct Providers {
    pub location: Option<Arc<dyn rsm_sys::location::Provider>>,
    pub gamepads: Option<Arc<dyn rsm_sys::gamepad::Pads>>,
}

impl Providers {
    /// Hay algun dispositivo que ofrecer a las paginas.
    pub fn any(&self) -> bool {
        self.location.is_some() || self.gamepads.is_some()
    }
}
