//! Camara y microfono (`navigator.mediaDevices`): la lista de dispositivos y `getUserMedia`. El
//! renderer solo pide; el navegador decide lo que ve cada documento segun su politica de permisos
//! y lo que el usuario concedio, no le manda nada mas y es quien abre y cierra los dispositivos.

use crate::{wire_enum, wire_struct, wire_unit_enum};

/// Dispositivos de una lista (los que sobren no se ensenan).
pub const MAX_DEVICES: usize = 64;
/// Nombre de un dispositivo.
pub const MAX_LABEL: usize = 512;
/// Identificador (`deviceId`, `groupId`): 64 cifras hexadecimales, `default` o vacio.
pub const MAX_ID: usize = 64;
/// Flujos abiertos o pedidos a la vez por un documento.
pub const MAX_STREAMS: usize = 8;

wire_unit_enum! {
    /// El nombre de la excepcion de `getUserMedia`.
    pub enum CaptureError { NotAllowed = 0, NotFound = 1, NotReadable = 2, Overconstrained = 3 }
}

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
        /// `getUserMedia({audio})`. `exact` e `ideal`: el `deviceId` pedido asi, o vacio.
        Open = 3 { request: u32, exact: String, ideal: String },
        /// Ya no queda ninguna pista viva del flujo `stream`.
        Stop = 4 { stream: u32 },
    }
}

wire_enum! {
    pub enum CaptureEvent {
        Devices = 1 { request: u32, devices: Vec<MediaDevice> },
        /// Cambio lo que el documento puede ver: `devicechange`.
        Changed = 2 {},
        /// Respuesta a `Open`, ya capturando: el anillo (`len` bytes en `handle`, de solo lectura y
        /// valido en este proceso) donde llega lo capturado, y lo que la pista cuenta del aparato.
        Opened = 3 { request: u32, stream: u32, device: MediaDevice, handle: u64, len: u64 },
        Failed = 4 { request: u32, error: CaptureError },
        /// El navegador cerro el flujo (revocado, desenchufado, detenido por el usuario).
        Ended = 5 { stream: u32 },
    }
}
