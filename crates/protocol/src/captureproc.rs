//! Mensajes entre el navegador y el proceso de captura.
//!
//! El proceso de captura habla con los controladores de camaras y microfonos, para que un fallo
//! o una espera suyos no alcancen al navegador. No sabe de origenes ni de paginas.

use crate::capture::{DeviceKind, MAX_DEVICES};
use crate::wire::{DecodeError, Reader, Wire, Writer};
use crate::{wire_enum, wire_struct};

/// Version de este protocolo.
pub const CAPTURE_PROTOCOL_VERSION: u16 = 1;
/// Mensaje maximo en cualquiera de los dos sentidos.
pub const MAX_CAPTUREPROC_MESSAGE: usize = 256 << 10;
/// Identificador del sistema y nombre de un dispositivo, en bytes.
pub const MAX_SYSTEM_TEXT: usize = 1024;

wire_struct! {
    /// Un dispositivo presente, con lo que solo sabe el navegador.
    pub struct Device {
        pub kind: DeviceKind,
        /// Identificador del sistema: no sale del navegador.
        pub system_id: String,
        pub label: String,
        /// El mismo en los de un mismo aparato; vacio si no se sabe.
        pub group: String,
        /// El predeterminado de su clase.
        pub default: bool,
    }
}

impl Device {
    pub fn is_valid(&self) -> bool {
        self.system_id.len() <= MAX_SYSTEM_TEXT && self.label.len() <= MAX_SYSTEM_TEXT && self.group.len() <= MAX_SYSTEM_TEXT
    }
}

wire_enum! {
    /// Del navegador al proceso de captura.
    pub enum ToCapture {
        /// Lee la lista de dispositivos sin abrir ninguno.
        Enumerate = 1 { request: u32 },
        /// Camaras que tiene la fuente de prueba; la del sistema no hace caso.
        SimulateCameras = 2 { count: u32 },
    }
}

wire_enum! {
    /// Del proceso de captura al navegador.
    pub enum FromCapture {
        Hello = 1 { version: u16 },
        Devices = 2 { request: u32, devices: Vec<Device> },
    }
}

/// Bytes de `m` precedidos de la version.
fn encode(m: &impl Wire) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(CAPTURE_PROTOCOL_VERSION);
    m.put(&mut w);
    w.buf
}

/// Un mensaje entero, de esta version y sin bytes de mas.
fn decode<T: Wire>(data: &[u8]) -> Result<T, DecodeError> {
    if data.len() > MAX_CAPTUREPROC_MESSAGE {
        return Err(DecodeError::TooLong("mensaje"));
    }
    let mut r = Reader::new(data);
    let v = r.u16()?;
    if v != CAPTURE_PROTOCOL_VERSION {
        return Err(DecodeError::Version(v));
    }
    let m = T::get(&mut r)?;
    r.finish()?;
    Ok(m)
}

impl ToCapture {
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    pub fn decode(data: &[u8]) -> Result<ToCapture, DecodeError> {
        decode(data)
    }
}

impl FromCapture {
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Decodifica y valida un mensaje del proceso de captura, que carga controladores ajenos.
    pub fn decode(data: &[u8]) -> Result<FromCapture, DecodeError> {
        let m = decode(data)?;
        if let FromCapture::Devices { devices, .. } = &m
            && (devices.len() > MAX_DEVICES || !devices.iter().all(Device::is_valid))
        {
            return Err(DecodeError::TooLong("dispositivos"));
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_limits() {
        for m in [ToCapture::Enumerate { request: 7 }, ToCapture::SimulateCameras { count: 3 }] {
            assert_eq!(ToCapture::decode(&m.encode()), Ok(m));
        }
        let device = Device { kind: DeviceKind::AudioInput, system_id: "a".into(), label: "b".into(), group: String::new(), default: true };
        let list = FromCapture::Devices { request: 1, devices: vec![device.clone()] };
        assert_eq!(FromCapture::decode(&list.encode()), Ok(list));
        let long = Device { label: "x".repeat(MAX_SYSTEM_TEXT + 1), ..device.clone() };
        for devices in [vec![long], vec![device; MAX_DEVICES + 1]] {
            assert!(FromCapture::decode(&FromCapture::Devices { request: 1, devices }.encode()).is_err());
        }
        let mut extra = FromCapture::Hello { version: CAPTURE_PROTOCOL_VERSION }.encode();
        extra.push(0);
        assert!(FromCapture::decode(&extra).is_err());
    }
}
