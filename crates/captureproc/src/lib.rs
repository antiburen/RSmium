//! Proceso de captura del navegador: el unico que habla con los controladores de camaras y
//! microfonos. No sabe de origenes ni de paginas.
//!
//! Interno del navegador: `rsmium` arranca el proceso.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

#[cfg(feature = "pruebas")]
mod fake;
mod writer;

use rsm_protocol::capture::DeviceKind;
use rsm_protocol::captureproc::{
    CAPTURE_PROTOCOL_VERSION, Device, FromCapture, MAX_CAPTUREPROC_MESSAGE, MAX_OPEN_STREAMS, MAX_RING, MAX_SYSTEM_TEXT, ToCapture,
};
use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::sandbox::{self, MediaProfile};
use std::collections::HashMap;
use std::time::Duration;
use writer::{Ring, Writer};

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

    /// Empieza a escribir en `ring` lo que de el microfono `device`. `Err(true)` si el sistema
    /// no lo permite.
    fn open(&self, device: &str, ring: Ring) -> Result<Writer, bool> {
        match self {
            // La captura de los aparatos del equipo no esta escrita.
            Source::System => {
                let _ = (device, ring);
                Err(false)
            }
            #[cfg(feature = "pruebas")]
            Source::Fake(f) => f.open(device, ring),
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
    // Cada flujo abierto escribe en su hilo hasta que se suelta.
    let mut streams: HashMap<u32, Writer> = HashMap::new();
    while let Ok(bytes) = chan.recv() {
        let reply = match ToCapture::decode(&bytes) {
            Ok(ToCapture::Enumerate { request }) => FromCapture::Devices { request, devices: source.devices() },
            Ok(ToCapture::Open { stream, device, handle, len }) => {
                let room = streams.len() < MAX_OPEN_STREAMS && !streams.contains_key(&stream);
                match ring(handle, len).filter(|_| room).ok_or(false).and_then(|ring| source.open(&device, ring)) {
                    Ok(writer) => {
                        streams.insert(stream, writer);
                        FromCapture::Started { stream }
                    }
                    Err(denied) => FromCapture::Failed { stream, denied },
                }
            }
            Ok(ToCapture::Close { stream }) => {
                // Al soltarlo ya no se escribe mas: entonces se contesta.
                streams.remove(&stream);
                FromCapture::Closed { stream }
            }
            Ok(ToCapture::SimulateCameras { count }) => {
                #[cfg(feature = "pruebas")]
                if let Source::Fake(f) = source {
                    f.set_cameras(count);
                }
                let _ = count;
                continue;
            }
            Err(_) => return,
        };
        if chan.send(&reply.encode()).is_err() {
            return;
        }
    }
}

/// El anillo que manda el navegador.
fn ring(handle: u64, len: u64) -> Option<Ring> {
    let len = usize::try_from(len).ok().filter(|_| len <= MAX_RING)?;
    SharedMemory::open_received(SharedHandle(handle), len, SharedAccess::ReadWrite).ok().map(Ring)
}
