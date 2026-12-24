//! El lado del navegador de los dispositivos del equipo: quien puede pedir, que esta en marcha y
//! para quien, y lo que se manda a cada renderer. Sin procesos ni E/S: el integrador (`rsm-host`)
//! dice que paginas se ven y manda lo que se deja para enviar.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod gamepad;
pub mod location;
pub mod sensors;

use std::sync::Arc;

/// De donde salen los dispositivos; sin proveedor, las paginas no tienen ninguno de ese tipo.
#[derive(Clone, Debug, Default)]
pub struct Providers {
    pub location: Option<Arc<dyn rsm_sys::location::Provider>>,
    pub gamepads: Option<Arc<dyn rsm_sys::gamepad::Pads>>,
    pub sensors: Option<Arc<dyn rsm_sys::sensors::Sensors>>,
}

impl Providers {
    /// Hay algun dispositivo que ofrecer a las paginas.
    pub fn any(&self) -> bool {
        self.location.is_some() || self.gamepads.is_some() || self.sensors.is_some()
    }
}

/// Lo que dicen los hilos de los proveedores.
#[derive(Debug)]
pub enum Report {
    Location { generation: u64, result: Result<rsm_sys::location::Fix, rsm_sys::location::Failure> },
    Pads { generation: u64, snapshot: gamepad::Snapshot },
    Sensed { kind: u8, generation: u64, said: sensors::Said },
}

/// Lo que el navegador lleva de los dispositivos.
#[derive(Default)]
pub struct Devices {
    pub location: location::Location,
    pub gamepads: gamepad::Gamepads,
    pub sensing: sensors::Sensing,
}
