//! Lista de dispositivos de camara y microfono (`navigator.mediaDevices`). El renderer solo pide;
//! el navegador decide lo que ve cada documento segun su politica de permisos y lo que el usuario
//! concedio al sitio, y no le manda nada mas.

use crate::{wire_enum, wire_struct, wire_unit_enum};

/// Dispositivos de una lista (los que sobren no se ensenan).
pub const MAX_DEVICES: usize = 64;
/// Nombre de un dispositivo.
pub const MAX_LABEL: usize = 512;
/// Identificador (`deviceId`, `groupId`): 64 cifras hexadecimales, `default` o vacio.
pub const MAX_ID: usize = 64;

wire_unit_enum! {
    pub enum DeviceKind { AudioInput = 0, VideoInput = 1, AudioOutput = 2 }
}

wire_struct! {
    /// Una entrada de `enumerateDevices`, tal como la ve el documento.
    pub struct MediaDevice {
        pub kind: DeviceKind,
        pub id: String,
        pub label: String,
        pub group: String,
    }
}

impl MediaDevice {
    pub fn is_valid(&self) -> bool {
        self.id.len() <= MAX_ID && self.group.len() <= MAX_ID && self.label.len() <= MAX_LABEL
    }
}

wire_enum! {
    pub enum CaptureOp {
        /// `enumerateDevices()`; `request` lo elige el renderer.
        Enumerate = 1 { request: u32 },
        /// El documento tiene `navigator.mediaDevices`: se le avisa de `devicechange`.
        Watch = 2 {},
    }
}

wire_enum! {
    pub enum CaptureEvent {
        Devices = 1 { request: u32, devices: Vec<MediaDevice> },
        /// Cambio lo que el documento puede ver: `devicechange`.
        Changed = 2 {},
    }
}
