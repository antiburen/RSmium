//! Archivos elegidos: las peticiones al navegador y la espera de quien lee sin poder seguir
//! (`FileReaderSync`, XHR sincrono, un worker o un mensaje que sale del proceso). El navegador
//! contesta toda lectura; la espera acaba tambien si la pagina se cierra, si le llega otro
//! documento o si se corta el canal.

use rsm_protocol::{DocumentId, PageId, ToBrowser, ToRenderer};
use rsm_sys::ipc::Channel;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

/// Las peticiones cuya respuesta espera un hilo llevan este bit.
const WAITED: u32 = 1 << 31;

static NEXT: AtomicU32 = AtomicU32::new(1);
static LINK: OnceLock<Link> = OnceLock::new();

struct Link {
    chan: Arc<Channel>,
    state: Mutex<State>,
    changed: Condvar,
}

/// La pagina que lee y, al llegar, lo leido (`None` dentro: no se pudo).
type Waiting = (PageId, Option<Option<Vec<u8>>>);

#[derive(Default)]
struct State {
    /// Lecturas con un hilo esperando: de que pagina y, al llegar, lo leido.
    waiting: HashMap<u32, Waiting>,
    closed: bool,
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Lo llama el proceso al arrancar con su canal.
pub(crate) fn install(chan: Arc<Channel>) {
    let _ = LINK.set(Link { chan, state: Mutex::default(), changed: Condvar::new() });
}

fn number() -> u32 {
    NEXT.fetch_add(1, Ordering::Relaxed) & !WAITED
}

fn send(m: ToBrowser) -> bool {
    LINK.get().is_some_and(|l| l.chan.send(&m.encode()).is_ok())
}

/// Pide el selector; la respuesta (`FileChosen`) lleva el numero devuelto.
pub(crate) fn choose(page: PageId, doc: DocumentId, multiple: bool, directory: bool, accept: &str) -> Option<u32> {
    let request = number();
    let mut end = accept.len().min(rsm_protocol::limits::MAX_ACCEPT);
    while !accept.is_char_boundary(end) {
        end -= 1;
    }
    send(ToBrowser::FileChoose { page, doc, request, multiple, directory, accept: accept[..end].to_string() }).then_some(request)
}

/// Pide un trozo sin esperar; la respuesta (`FileData`) lleva el numero devuelto.
pub(crate) fn read(page: PageId, doc: DocumentId, file: u64, offset: u64, len: u32) -> Option<u32> {
    let request = number();
    send(ToBrowser::FileRead { page, doc, request, file, offset, len }).then_some(request)
}

/// Pide un trozo y espera. Desde cualquier hilo menos el que lee el canal.
pub(crate) fn read_now(page: PageId, doc: DocumentId, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
    let l = LINK.get()?;
    let request = number() | WAITED;
    {
        let mut s = l.lock();
        if s.closed {
            return None;
        }
        // Antes de pedirlo: la respuesta no puede llegar sin nadie apuntado.
        s.waiting.insert(request, (page, None));
    }
    if !send(ToBrowser::FileRead { page, doc, request, file, offset, len }) {
        l.lock().waiting.remove(&request);
        return None;
    }
    let mut s = l.lock();
    loop {
        match s.waiting.get(&request) {
            None => return None,
            Some((_, Some(_))) => return s.waiting.remove(&request).and_then(|w| w.1).flatten(),
            Some(_) if s.closed => {
                s.waiting.remove(&request);
                return None;
            }
            Some(_) => s = l.changed.wait(s).unwrap_or_else(|p| p.into_inner()),
        }
    }
}

/// La respuesta `request` la espera un hilo (y no el principal).
pub(crate) fn waited(request: u32) -> bool {
    request & WAITED != 0
}

/// Lo llama el hilo lector con lo leido para quien espera.
pub(crate) fn deliver(request: u32, data: Option<Vec<u8>>) {
    let Some(l) = LINK.get() else { return };
    if let Some(w) = l.lock().waiting.get_mut(&request) {
        w.1 = Some(data);
    }
    l.changed.notify_all();
}

/// Lo llama el hilo lector con cada mensaje: una pagina cerrada o con otro documento deja de
/// esperar.
pub(crate) fn page_message(m: &ToRenderer) {
    let (ToRenderer::ClosePage { page } | ToRenderer::LoadDocument { page, .. }) = m else { return };
    let Some(l) = LINK.get() else { return };
    l.lock().waiting.retain(|_, w| w.0 != *page);
    l.changed.notify_all();
}

/// El canal se corto.
pub(crate) fn disconnected() {
    let Some(l) = LINK.get() else { return };
    l.lock().closed = true;
    l.changed.notify_all();
}
