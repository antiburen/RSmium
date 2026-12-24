//! Camara y microfono del lado del navegador: el proceso de captura que da la lista de
//! dispositivos ([`broker`]), con que identificadores los ve cada sitio y que parte de la lista
//! ve cada documento.
//!
//! Lo que ve un documento sin permiso, medido en Chrome: de cada clase presente, una sola entrada
//! sin nombre ni identificadores (tambien la salida de audio). El permiso del microfono ensena las
//! entradas y salidas de audio y el de la camara las camaras, y en los dos casos solo si la
//! politica de permisos del documento concede esa clase.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod broker;
pub mod listing;
pub mod sessions;

pub use rsm_protocol::capture::{CaptureError, DeviceKind, MediaDevice};
use rsm_protocol::capture::{MAX_DEVICES, MAX_LABEL};
pub use rsm_protocol::captureproc::Device;
use rsm_sys::crypto::{HashAlg, keys::hmac};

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

/// El microfono que abre un `getUserMedia` de `origin`: el que tiene el `deviceId` `exact`; sin
/// `exact`, el que tiene `ideal` si existe; y si no, el predeterminado.
pub fn choose<'a>(devices: &'a [Device], exact: &str, ideal: &str, ids: &IdKey, origin: &str) -> Result<&'a Device, CaptureError> {
    let mut inputs: Vec<&Device> = devices.iter().filter(|d| d.kind == DeviceKind::AudioInput).collect();
    inputs.sort_by_key(|d| !d.default);
    let Some(&first) = inputs.first() else { return Err(CaptureError::NotFound) };
    let named = |id: &str| match id {
        "default" | "communications" => Some(first),
        _ => inputs.iter().copied().find(|d| ids.hashed(b'd', origin, &d.system_id) == id),
    };
    match (exact, ideal) {
        ("", "") => Ok(first),
        ("", ideal) => Ok(named(ideal).unwrap_or(first)),
        (exact, _) => named(exact).ok_or(CaptureError::Overconstrained),
    }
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
