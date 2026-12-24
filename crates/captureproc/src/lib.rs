//! Proceso de captura del navegador: el unico que habla con los controladores de camaras y
//! microfonos. No sabe de origenes ni de paginas.
//!
//! Interno del navegador: `rsmium` arranca el proceso.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

#[cfg(feature = "pruebas")]
mod fake;

use rsm_protocol::capture::DeviceKind;
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, Device, FromCapture, MAX_CAPTUREPROC_MESSAGE, MAX_SYSTEM_TEXT, ToCapture};
use rsm_sys::ipc::{Channel, Limits};
use rsm_sys::sandbox::{self, MediaProfile};
use std::time::Duration;

/// Variable de entorno que hace de este hijo el de captura y dice de donde lee: `sistema` o
/// `prueba`. La pone quien lo arranca (`rsm-capture`).
const ENV: &str = "RSM_CAPTURA";

/// De donde salen los dispositivos.
enum Source {
    System,
    #[cfg(feature = "pruebas")]
    Fake(fake::Fake),
}

impl Source {
    fn devices(&self) -> Vec<Device> {
        match self {
            Source::System => system(),
            #[cfg(feature = "pruebas")]
            Source::Fake(f) => f.devices(),
        }
    }
}

/// Los del equipo. Ninguna prueba llega aqui.
fn system() -> Vec<Device> {
    use rsm_sys::capture::Kind;
    let found = rsm_sys::capture::enumerate().unwrap_or_default();
    found
        .into_iter()
        .map(|d| Device {
            kind: match d.kind {
                Kind::AudioInput => DeviceKind::AudioInput,
                Kind::VideoInput => DeviceKind::VideoInput,
                Kind::AudioOutput => DeviceKind::AudioOutput,
            },
            system_id: cut(d.id),
            label: cut(d.name),
            group: cut(d.container),
            default: d.default,
        })
        .take(rsm_protocol::capture::MAX_DEVICES)
        .collect()
}

/// Como mucho `MAX_SYSTEM_TEXT` bytes, sin partir un caracter.
fn cut(mut text: String) -> String {
    let mut end = text.len().min(MAX_SYSTEM_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn channel_limits() -> Limits {
    Limits { max_message: MAX_CAPTUREPROC_MESSAGE, max_queued_bytes: 1 << 20, write_timeout: Some(Duration::from_secs(20)), read_timeout: None }
}

/// Si este proceso aislado se lanzo para capturar, lo ejecuta y no vuelve.
pub fn child_entry() {
    if !sandbox::is_sandboxed_child() {
        return;
    }
    let Ok(source) = std::env::var(ENV) else { return };
    let source = match source.as_str() {
        "sistema" => Source::System,
        #[cfg(feature = "pruebas")]
        "prueba" => Source::Fake(fake::Fake::default()),
        _ => std::process::exit(5),
    };
    child_main(source)
}

fn child_main(mut source: Source) -> ! {
    sandbox::quiet_errors();
    // Antes de leer nada: sin aislamiento no se habla con ningun controlador.
    if sandbox::verify_current_media(MediaProfile::Strict).is_err() {
        std::process::exit(2);
    }
    let Ok(chan) = sandbox::child_channel(channel_limits()) else { std::process::exit(3) };
    if chan.send(&FromCapture::Hello { version: CAPTURE_PROTOCOL_VERSION }.encode()).is_err() {
        std::process::exit(4);
    }
    run(&chan, &mut source);
    std::process::exit(0)
}

/// Atiende las peticiones de una en una.
fn run(chan: &Channel, source: &mut Source) {
    while let Ok(bytes) = chan.recv() {
        match ToCapture::decode(&bytes) {
            Ok(ToCapture::Enumerate { request }) => {
                if chan.send(&FromCapture::Devices { request, devices: source.devices() }.encode()).is_err() {
                    return;
                }
            }
            #[cfg(feature = "pruebas")]
            Ok(ToCapture::SimulateCameras { count }) => {
                if let Source::Fake(f) = source {
                    f.set_cameras(count);
                }
            }
            #[cfg(not(feature = "pruebas"))]
            Ok(ToCapture::SimulateCameras { .. }) => {}
            Err(_) => return,
        }
    }
}
