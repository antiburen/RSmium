//! Camara y microfono entre la API web y el protocolo. El navegador decide que ve cada documento
//! y quien abre los aparatos; aqui se traduce y se mapea lo capturado, de solo lectura.

use crate::media::Shm;
use rsm_media::shared::LiveReader;
use rsm_protocol::capture as p;
use rsm_sys::ipc::{SharedAccess, SharedHandle, SharedMemory};
use rsm_webapi::capture as w;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) fn to_browser(op: w::CaptureOp) -> p::CaptureOp {
    match op {
        w::CaptureOp::Enumerate { request } => p::CaptureOp::Enumerate { request },
        w::CaptureOp::Watch => p::CaptureOp::Watch {},
        w::CaptureOp::Open { request, exact, ideal } => p::CaptureOp::Open { request, exact, ideal },
        w::CaptureOp::Stop { stream } => p::CaptureOp::Stop { stream },
    }
}

/// El anillo de un flujo visto por un lector.
struct Feed {
    memory: Arc<Shm>,
    reader: Mutex<LiveReader<Arc<Shm>>>,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Feed")
    }
}

impl Feed {
    fn new(memory: Arc<Shm>) -> Option<Arc<Feed>> {
        let reader = Mutex::new(LiveReader::new(memory.clone())?);
        Some(Arc::new(Feed { memory, reader }))
    }

    fn reader_mut(&self) -> std::sync::MutexGuard<'_, LiveReader<Arc<Shm>>> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl w::AudioFeed for Feed {
    fn rate(&self) -> u32 {
        self.reader_mut().rate()
    }
    fn read(&self, out: &mut Vec<f32>, max: usize) -> usize {
        self.reader_mut().read(out, max)
    }
    fn reader(&self) -> Arc<dyn w::AudioFeed> {
        // El tamano ya se comprobo al crear este.
        match Feed::new(self.memory.clone()) {
            Some(f) => f,
            None => Arc::new(Silence),
        }
    }
}

/// Un lector que no llego a poder crearse.
#[derive(Debug)]
struct Silence;

impl w::AudioFeed for Silence {
    fn rate(&self) -> u32 {
        0
    }
    fn read(&self, _: &mut Vec<f32>, _: usize) -> usize {
        0
    }
    fn reader(&self) -> Arc<dyn w::AudioFeed> {
        Arc::new(Silence)
    }
}

fn kind(k: p::DeviceKind) -> w::DeviceKind {
    match k {
        p::DeviceKind::AudioInput => w::DeviceKind::AudioInput,
        p::DeviceKind::VideoInput => w::DeviceKind::VideoInput,
        p::DeviceKind::AudioOutput => w::DeviceKind::AudioOutput,
    }
}

fn device(d: p::MediaDevice) -> w::MediaDevice {
    w::MediaDevice { kind: kind(d.kind), id: d.id, label: d.label, group: d.group }
}

fn error(e: p::CaptureError) -> w::CaptureError {
    match e {
        p::CaptureError::NotAllowed => w::CaptureError::NotAllowed,
        p::CaptureError::NotFound => w::CaptureError::NotFound,
        p::CaptureError::NotReadable => w::CaptureError::NotReadable,
        p::CaptureError::Overconstrained => w::CaptureError::Overconstrained,
    }
}

/// El anillo que manda el navegador.
fn feed(handle: u64, len: u64) -> Option<Arc<Feed>> {
    let len = usize::try_from(len).ok()?;
    let memory = SharedMemory::open_received(SharedHandle(handle), len, SharedAccess::ReadOnly).ok()?;
    Feed::new(Arc::new(Shm(memory)))
}

/// Lo que llega a la pagina y, si hay que contestar algo al navegador, que.
pub(crate) fn to_page(ev: p::CaptureEvent) -> (w::CaptureEvent, Option<w::CaptureOp>) {
    let ev = match ev {
        p::CaptureEvent::Devices { request, devices } => w::CaptureEvent::Devices { request, devices: devices.into_iter().map(device).collect() },
        p::CaptureEvent::Changed {} => w::CaptureEvent::Changed,
        p::CaptureEvent::Opened { request, stream, device: d, handle, len } => match feed(handle, len) {
            Some(feed) => w::CaptureEvent::Opened { request, stream, device: device(d), feed },
            // Sin poder leerlo, que no quede capturando.
            None => return (w::CaptureEvent::Failed { request, error: w::CaptureError::NotReadable }, Some(w::CaptureOp::Stop { stream })),
        },
        p::CaptureEvent::Failed { request, error: e } => w::CaptureEvent::Failed { request, error: error(e) },
        p::CaptureEvent::Ended { stream } => w::CaptureEvent::Ended { stream },
    };
    (ev, None)
}
