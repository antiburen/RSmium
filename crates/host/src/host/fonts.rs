//! Fuentes del sistema compartidas con la interfaz y servidas a los renderers.

use rsm_protocol::{ToRenderer, limits};
use rsm_sys::ipc::{AsyncChannel, FrozenMemory, IpcError, SharedAccess, SharedMemory};
use rsm_sys::sandbox::SandboxedProcess;
use rsm_text::db::DirSource;
use rsm_text::{FontBytes, FontDb, FontSource};
use std::os::windows::io::AsHandle;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Presupuesto de fuentes cargadas por la interfaz.
pub const UI_FONT_BUDGET: usize = 24 << 20;

/// Indice de fuentes del sistema.
pub struct FontShare {
    pub source: Arc<DirSource>,
    pub db: Arc<FontDb>,
    /// `rsm_text::db::encode_index` de las caras indexadas.
    pub index: Arc<Vec<u8>>,
    pub files: u32,
}

/// Los mismos archivos, mapeados en vez de leidos: los usan la interfaz y, por IPC, las paginas.
struct MappedSource(Arc<DirSource>);

impl FontSource for MappedSource {
    fn file_count(&self) -> u32 {
        self.0.file_count()
    }
    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        self.0.read(file, offset, len)
    }
    fn load(&self, file: u32) -> Option<FontBytes> {
        // Abierto sin compartir la escritura: nadie puede cambiarlo mientras se usa sin copiar.
        let m = FrozenMemory::open_file(self.0.path(file)?).ok()?;
        (m.len() as u64 <= limits::MAX_FONT_BYTES).then(|| FontBytes::new(m))
    }
    fn file_name(&self, file: u32) -> String {
        self.0.file_name(file)
    }

    fn mapped(&self) -> bool {
        true
    }
}

fn map(path: &Path) -> Option<SharedMemory> {
    let m = SharedMemory::from_file(&std::fs::File::open(path).ok()?).ok()?;
    (m.len() as u64 <= limits::MAX_FONT_BYTES).then_some(m)
}

impl FontShare {
    pub fn system() -> FontShare {
        let source = Arc::new(DirSource::system());
        let db = Arc::new(FontDb::index(Arc::new(MappedSource(source.clone())), UI_FONT_BUDGET));
        let index = Arc::new(rsm_text::db::encode_index(db.faces()));
        let files = source.file_count().min(limits::MAX_FONT_FILES);
        FontShare { source, db, index, files }
    }
}

type Job = (u32, Arc<SandboxedProcess>, Arc<AsyncChannel>);

/// Cada cuanto se reintenta una respuesta que no cupo.
const RETRY: Duration = Duration::from_millis(5);

/// Respuestas que no cupieron en el canal de su renderer. No se tiran: el renderer espera la
/// fuente y el handle ya duplicado en el se quedaria sin que nadie lo conozca.
#[derive(Default)]
struct Unsent(Vec<(Arc<AsyncChannel>, Vec<u8>)>);

impl Unsent {
    fn post(&mut self, chan: Arc<AsyncChannel>, message: Vec<u8>) {
        self.0.push((chan, message));
        self.flush();
    }

    /// Envia lo que ya quepa; lo de un canal roto se olvida (el proceso y sus handles se van).
    fn flush(&mut self) {
        self.0.retain(|(chan, message)| matches!(chan.send(message.clone()), Err(IpcError::QueueFull)));
    }
}

/// Hilo que abre los archivos de fuentes y los entrega mapeados en solo lectura.
pub struct FontServer {
    tx: Mutex<mpsc::Sender<Job>>,
}

impl FontServer {
    pub fn new(source: Arc<DirSource>, files: u32) -> FontServer {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("rsm-fonts".into()).spawn(move || {
            let mut unsent = Unsent::default();
            loop {
                let job = if unsent.0.is_empty() { rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) } else { rx.recv_timeout(RETRY) };
                let (file, process, chan) = match job {
                    Ok(job) => job,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        unsent.flush();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                let shared = (file < files).then(|| source.path(file)).flatten().and_then(map).and_then(|m| {
                    let h = m.share_with(process.as_handle(), SharedAccess::ReadOnly).ok()?;
                    Some((h.0, m.len() as u64))
                });
                unsent.post(chan, ToRenderer::FontData { file, shared }.encode());
            }
        });
        FontServer { tx: Mutex::new(tx) }
    }

    pub fn request(&self, file: u32, process: Arc<SandboxedProcess>, chan: Arc<AsyncChannel>) {
        let _ = self.tx.lock().unwrap_or_else(|p| p.into_inner()).send((file, process, chan));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::ipc::{Channel, Limits};

    /// Una respuesta que no cabe espera y sale al vaciarse la cola; la de un canal cerrado se
    /// olvida.
    #[test]
    fn a_reply_that_does_not_fit_is_sent_later() {
        let limits = Limits { max_queued_bytes: 1 << 20, write_timeout: None, ..Limits::default() };
        let (ours, theirs) = Channel::pair_with(limits).unwrap();
        let chan = Arc::new(ours.spawn(|_| {}).unwrap());
        // No cabe en la tuberia: sin leer, llena la cola.
        chan.send(vec![0; 1 << 20]).unwrap();
        let mut unsent = Unsent::default();
        unsent.post(chan.clone(), vec![7; 8]);
        assert_eq!(unsent.0.len(), 1);
        assert_eq!(theirs.recv().unwrap().len(), 1 << 20);
        while chan.queued_bytes() > 0 {
            std::thread::yield_now();
        }
        unsent.flush();
        assert!(unsent.0.is_empty());
        assert_eq!(theirs.recv().unwrap(), vec![7; 8]);
        chan.close();
        unsent.post(chan, vec![1]);
        assert!(unsent.0.is_empty());
    }

    /// Los archivos van mapeados: si la base de fuentes los creyera leidos, los contaria en su
    /// presupuesto y los expulsaria y volveria a abrir sin ganar memoria.
    #[test]
    fn system_fonts_are_mapped() {
        let source = MappedSource(Arc::new(DirSource::new(Path::new("."))));
        assert!(source.mapped());
    }
}
