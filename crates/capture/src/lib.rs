//! Camara y microfono del lado del navegador: quien da la lista de dispositivos, con que
//! identificadores los ve cada sitio y que parte de la lista ve cada documento.
//!
//! Lo que ve un documento sin permiso, medido en Chrome: de cada clase presente, una sola entrada
//! sin nombre ni identificadores (tambien la salida de audio). El permiso del microfono ensena las
//! entradas y salidas de audio y el de la camara las camaras, y en los dos casos solo si la
//! politica de permisos del documento concede esa clase.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

#[cfg(any(test, feature = "pruebas"))]
pub mod fake;

pub use rsm_protocol::capture::{DeviceKind, MediaDevice};
use rsm_protocol::capture::{MAX_DEVICES, MAX_LABEL};
use rsm_sys::crypto::{HashAlg, keys::hmac};
use std::sync::Arc;

/// Un dispositivo presente, con lo que solo sabe el navegador.
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Quien sabe que dispositivos hay. Enumerar nunca abre ninguno.
pub trait Provider: Send + Sync {
    fn devices(&self) -> Vec<Device>;
    /// Cambia cuando puede haber cambiado la lista.
    fn generation(&self) -> u64;
    /// Para las pruebas del navegador entero: cambia las camaras del proveedor de mentira.
    #[cfg(any(test, feature = "pruebas"))]
    fn simulate_cameras(&self, count: u32) {
        let _ = count;
    }
}

struct System;

impl Provider for System {
    fn devices(&self) -> Vec<Device> {
        let found = rsm_sys::capture::enumerate().unwrap_or_default();
        found
            .into_iter()
            .map(|d| Device {
                kind: match d.kind {
                    rsm_sys::capture::Kind::AudioInput => DeviceKind::AudioInput,
                    rsm_sys::capture::Kind::VideoInput => DeviceKind::VideoInput,
                    rsm_sys::capture::Kind::AudioOutput => DeviceKind::AudioOutput,
                },
                system_id: d.id,
                label: d.name,
                group: d.container,
                default: d.default,
            })
            .collect()
    }

    fn generation(&self) -> u64 {
        rsm_sys::capture::changes()
    }
}

/// Los dispositivos del equipo. No la usa ninguna prueba.
pub fn system() -> Arc<dyn Provider> {
    Arc::new(System)
}

/// La clave de los identificadores que ven los sitios. Cambiarla (al borrar las cookies, en
/// incognito) los cambia todos.
#[derive(Clone, PartialEq, Eq)]
pub struct IdKey([u8; 32]);

impl IdKey {
    pub fn new(bytes: [u8; 32]) -> IdKey {
        IdKey(bytes)
    }

    /// Una nueva; `None` si el sistema no da numeros aleatorios.
    pub fn random() -> Option<IdKey> {
        let mut bytes = [0; 32];
        rsm_sys::crypto::random_bytes(&mut bytes).ok()?;
        Some(IdKey(bytes))
    }

    pub fn bytes(&self) -> [u8; 32] {
        self.0
    }

    /// 64 cifras hexadecimales propias de `origin` para `id`; vacio si falla el sistema.
    fn hashed(&self, what: u8, origin: &str, id: &str) -> String {
        let mut data = vec![what, 0];
        data.extend_from_slice(origin.as_bytes());
        data.push(0);
        data.extend_from_slice(id.as_bytes());
        let mac = hmac(HashAlg::Sha256, &self.0, &data).unwrap_or_default();
        mac.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Lo que ve un documento de `origin` de la lista `devices`. `audio` y `video`: el usuario le
/// concedio esa clase y su politica de permisos la admite.
pub fn view(devices: &[Device], audio: bool, video: bool, ids: &IdKey, origin: &str) -> Vec<MediaDevice> {
    let mut out = Vec::new();
    for kind in [DeviceKind::AudioInput, DeviceKind::VideoInput, DeviceKind::AudioOutput] {
        let mut of_kind: Vec<&Device> = devices.iter().filter(|d| d.kind == kind).collect();
        if of_kind.is_empty() {
            continue;
        }
        let exposed = if kind == DeviceKind::VideoInput { video } else { audio };
        if !exposed {
            out.push(MediaDevice { kind, id: String::new(), label: String::new(), group: String::new() });
            continue;
        }
        // El predeterminado, el primero.
        of_kind.sort_by_key(|d| !d.default);
        let entry = |d: &Device| {
            let group = if d.group.is_empty() { &d.system_id } else { &d.group };
            MediaDevice { kind, id: ids.hashed(b'd', origin, &d.system_id), label: cut(&d.label), group: ids.hashed(b'g', origin, group) }
        };
        // El audio repite al predeterminado del sistema como `default`, como en Chrome.
        if let Some(d) = of_kind.first().filter(|d| d.default && kind != DeviceKind::VideoInput) {
            out.push(MediaDevice { id: "default".into(), label: cut(&format!("Default - {}", d.label)), ..entry(d) });
        }
        out.extend(of_kind.iter().map(|d| entry(d)));
    }
    out.truncate(MAX_DEVICES);
    out
}

/// Como mucho `MAX_LABEL` bytes, sin partir un caracter.
fn cut(label: &str) -> String {
    let mut end = label.len().min(MAX_LABEL);
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    label[..end].to_string()
}

#[cfg(test)]
mod tests;
