//! Fuentes del sistema compartidas con la interfaz y servidas a los renderers.

use rsm_protocol::{ToRenderer, limits};
use rsm_sys::ipc::{AsyncChannel, SharedAccess, SharedMemory};
use rsm_sys::sandbox::SandboxedProcess;
use rsm_text::db::DirSource;
use rsm_text::{FontDb, FontSource};
use std::os::windows::io::AsHandle;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

/// Presupuesto de fuentes cargadas por la interfaz.
pub const UI_FONT_BUDGET: usize = 24 << 20;
/// Bytes maximos de fuentes servidos a un mismo renderer.
pub const MAX_SERVED_PER_RENDERER: u64 = 1 << 30;

/// Indice de fuentes del sistema.
pub struct FontShare {
    pub source: Arc<DirSource>,
    pub db: Arc<FontDb>,
    /// `rsm_text::db::encode_index` de las caras indexadas.
    pub index: Arc<Vec<u8>>,
    pub files: u32,
}

impl FontShare {
    pub fn system() -> FontShare {
        let source = Arc::new(DirSource::system());
        let db = Arc::new(FontDb::index(source.clone(), UI_FONT_BUDGET));
        let index = Arc::new(rsm_text::db::encode_index(db.faces()));
        let files = source.file_count().min(limits::MAX_FONT_FILES);
        FontShare { source, db, index, files }
    }
}

type Job = (u32, Arc<SandboxedProcess>, Arc<AsyncChannel>);

/// Hilo que lee archivos de fuentes y los entrega en memoria compartida de solo lectura.
pub struct FontServer {
    tx: Mutex<mpsc::Sender<Job>>,
}

impl FontServer {
    pub fn new(source: Arc<DirSource>, files: u32) -> FontServer {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("rsm-fonts".into()).spawn(move || {
            while let Ok((file, process, chan)) = rx.recv() {
                let shared = (file < files)
                    .then(|| source.load(file))
                    .flatten()
                    .filter(|d| !d.is_empty() && d.len() as u64 <= limits::MAX_FONT_BYTES)
                    .and_then(|data| {
                        let shm = SharedMemory::create(data.len()).ok()?;
                        shm.write(0, &data).ok()?;
                        let h = shm.share_with(process.as_handle(), SharedAccess::ReadOnly).ok()?;
                        Some((h.0, data.len() as u64))
                    });
                let _ = chan.send(ToRenderer::FontData { file, shared }.encode());
            }
        });
        FontServer { tx: Mutex::new(tx) }
    }

    pub fn request(&self, file: u32, process: Arc<SandboxedProcess>, chan: Arc<AsyncChannel>) {
        let _ = self.tx.lock().unwrap_or_else(|p| p.into_inner()).send((file, process, chan));
    }
}
