//! Fuentes del sistema compartidas con la interfaz y servidas a los renderers.

use rsm_protocol::{ToRenderer, limits};
use rsm_sys::ipc::{AsyncChannel, FrozenMemory, IpcError, SharedAccess, SharedMemory};
use rsm_sys::sandbox::SandboxedProcess;
use rsm_text::db::DirSource;
use rsm_text::{FontBytes, FontDb, FontSource};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::os::windows::io::{AsHandle, BorrowedHandle};
use std::path::{Path, PathBuf};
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

/// La carpeta de fuentes de Windows, la que dice el sistema (no el entorno) y con sus enlaces
/// resueltos.
fn system_fonts_dir() -> Option<PathBuf> {
    rsm_sys::system::system_directory().ok()?.parent()?.join("Fonts").canonicalize().ok()
}

/// El archivo de `path` abierto de forma que nadie pueda cambiarlo, si tras resolver sus enlaces
/// sigue en `fonts`, en un disco fijo local, y nadie lo tiene para escribir. Los renderers solo
/// usan sin copiar estos. En `fonts` solo escribe un administrador.
fn freeze(path: &Path, fonts: &Path) -> Option<FrozenMemory> {
    let real = path.canonicalize().ok()?;
    if real.parent() != Some(fonts) || !rsm_sys::system::on_fixed_drive(&real) {
        return None;
    }
    let m = FrozenMemory::open_file(&real).ok()?;
    (m.len() as u64 <= limits::MAX_FONT_BYTES).then_some(m)
}

/// Los archivos que se entregan a los renderers.
struct Served {
    /// Ver [`freeze`]; `None`: se copian todos.
    fonts: Option<PathBuf>,
    /// Los congelados. No se cierran mientras viva el servidor: algun renderer puede estar
    /// usandolos sin copia.
    frozen: HashMap<u32, FrozenMemory>,
}

impl Served {
    /// La seccion de `path` compartida con `process`: (handle, longitud) y si esta congelada.
    fn share(&mut self, file: u32, path: &Path, process: BorrowedHandle<'_>) -> Option<(u64, u64, bool)> {
        // Lo que no se pudo congelar se vuelve a intentar la proxima vez.
        if let Entry::Vacant(free) = self.frozen.entry(file)
            && let Some(m) = self.fonts.as_deref().and_then(|d| freeze(path, d))
        {
            free.insert(m);
        }
        if let Some(m) = self.frozen.get(&file) {
            return Some((m.share_with(process).ok()?.0, m.len() as u64, true));
        }
        let m = map(path)?;
        Some((m.share_with(process, SharedAccess::ReadOnly).ok()?.0, m.len() as u64, false))
    }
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
            let mut served = Served { fonts: system_fonts_dir(), frozen: HashMap::new() };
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
                let answer = (file < files).then(|| source.path(file)).flatten().and_then(|p| served.share(file, p, process.as_handle()));
                let frozen = answer.is_some_and(|a| a.2);
                unsent.post(chan, ToRenderer::FontData { file, shared: answer.map(|a| (a.0, a.1)), frozen }.encode());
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

    /// Con una fuente entregada sin copia nadie puede abrirla para escribir; con un escritor ya
    /// abierto, o fuera de la carpeta de fuentes, el renderer la copia.
    #[test]
    fn a_font_is_shared_without_copy_only_if_nobody_can_change_it() {
        let dir = std::env::temp_dir().join(format!("rsm-fuentes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("otra")).unwrap();
        let (font, busy, outside) = (dir.join("a.ttf"), dir.join("b.ttf"), dir.join("otra").join("c.ttf"));
        for f in [&font, &busy, &outside] {
            std::fs::write(f, b"fuente").unwrap();
        }
        let mut served = Served { fonts: Some(dir.canonicalize().unwrap()), frozen: HashMap::new() };
        let me = rsm_sys::process::current_process();
        let writer = std::fs::OpenOptions::new().write(true).open(&busy).unwrap();
        let mut share = |file, path: &Path| {
            let (h, len, frozen) = served.share(file, path, me.as_handle()).unwrap();
            assert_eq!(len, 6);
            let m = SharedMemory::open_received(rsm_sys::ipc::SharedHandle(h), 6, SharedAccess::ReadOnly).unwrap();
            let mut read = [0; 6];
            m.read(0, &mut read).unwrap();
            assert_eq!(&read, b"fuente");
            frozen
        };
        assert!(share(0, &font));
        assert!(std::fs::OpenOptions::new().write(true).open(&font).is_err());
        assert!(std::fs::remove_file(&font).is_err());
        assert!(share(0, &font), "la segunda vez, la misma");
        assert!(!share(1, &busy));
        assert!(!share(2, &outside));
        // Cerrado el escritor, la siguiente peticion ya la congela.
        drop(writer);
        assert!(share(1, &busy));
        drop(served);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// La carpeta que da el sistema existe y esta en un disco en el que se puede confiar.
    #[test]
    fn the_windows_font_folder_is_resolved() {
        let dir = system_fonts_dir().expect("carpeta de fuentes");
        assert!(rsm_sys::system::on_fixed_drive(&dir));
        assert!(!rsm_sys::system::on_fixed_drive(Path::new(r"\\?\UNC\servidor\recurso\Fonts")));
        assert!(!rsm_sys::system::on_fixed_drive(Path::new("Fonts")));
    }

    /// Los archivos van mapeados: si la base de fuentes los creyera leidos, los contaria en su
    /// presupuesto y los expulsaria y volveria a abrir sin ganar memoria.
    #[test]
    fn system_fonts_are_mapped() {
        let source = MappedSource(Arc::new(DirSource::new(Path::new("."))));
        assert!(source.mapped());
    }
}
