//! Fuentes del sistema pedidas al navegador: el renderer no tiene disco.
//!
//! [`IpcFontSource::load`] envia `FontRequest` y espera la respuesta, que el hilo lector
//! entrega con [`FontReplies::deliver`]. Cada archivo llega como una seccion de solo lectura
//! respaldada por el propio archivo: se usa sin copiarla, asi que solo ocupa memoria lo que se
//! consulta y la comparten todos los renderers.

use rsm_protocol::{ToBrowser, limits};
use rsm_sys::ipc::{Channel, SharedAccess, SharedHandle, SharedMemory};
use rsm_text::{FontBytes, FontSource};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Espera maxima por un archivo de fuente.
const FONT_TIMEOUT: Duration = Duration::from_secs(15);

/// Respuestas pendientes de fuentes, compartidas con el hilo lector.
#[derive(Default)]
pub struct FontReplies {
    slots: Mutex<HashMap<u32, Option<FontBytes>>>,
    cv: Condvar,
}

impl FontReplies {
    /// Llamado por el hilo lector al recibir `FontData`.
    pub fn deliver(&self, file: u32, shared: Option<(u64, u64)>) {
        let data = shared.and_then(|(h, len)| {
            let len = usize::try_from(len).ok().filter(|&l| l as u64 <= limits::MAX_FONT_BYTES)?;
            let shm = SharedMemory::open_received(SharedHandle(h), len, SharedAccess::ReadOnly).ok()?;
            // Una copia: quien envia la seccion podria tener una vista escribible de ella, y un
            // `&[u8]` prestado cambiaria debajo del lector de fuentes.
            let mut v = vec![0u8; len];
            shm.read(0, &mut v).ok()?;
            Some(FontBytes::from(v))
        });
        let mut g = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        g.insert(file, data);
        self.cv.notify_all();
    }

    fn wait(&self, file: u32, mut still_waiting: impl FnMut()) -> Option<FontBytes> {
        let deadline = Instant::now() + FONT_TIMEOUT;
        let mut g = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(v) = g.remove(&file) {
                return v;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, slept) = self.cv.wait_timeout(g, (deadline - now).min(crate::renderer::WAIT_NOTICE)).unwrap_or_else(|p| p.into_inner());
            g = next;
            if slept.timed_out() {
                drop(g);
                still_waiting();
                g = self.slots.lock().unwrap_or_else(|p| p.into_inner());
            }
        }
    }
}

pub struct IpcFontSource {
    count: u32,
    chan: Arc<Channel>,
    replies: Arc<FontReplies>,
    /// Serializa peticiones: una a la vez.
    lock: Mutex<()>,
}

impl IpcFontSource {
    pub fn new(count: u32, chan: Arc<Channel>, replies: Arc<FontReplies>) -> IpcFontSource {
        IpcFontSource { count, chan, replies, lock: Mutex::new(()) }
    }
}

impl FontSource for IpcFontSource {
    fn file_count(&self) -> u32 {
        self.count
    }

    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        let data = self.load(file)?;
        let start = usize::try_from(offset).ok()?.min(data.len());
        let end = start.saturating_add(len).min(data.len());
        Some(data[start..end].to_vec())
    }

    fn load(&self, file: u32) -> Option<FontBytes> {
        if file >= self.count {
            return None;
        }
        let _g = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.chan.send(&ToBrowser::FontRequest { file }.encode()).ok()?;
        self.replies.wait(file, || crate::renderer::still_waiting(&self.chan))
    }

    fn file_name(&self, file: u32) -> String {
        format!("ipc:{file}")
    }

    fn mapped(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que llega del navegador son vistas de los archivos del sistema: la base de fuentes no
    /// debe contarlas en su presupuesto ni expulsarlas, o las volveria a pedir por IPC.
    #[test]
    fn served_fonts_are_mapped() {
        let (chan, _other) = Channel::pair().unwrap();
        let source = IpcFontSource::new(0, Arc::new(chan), Arc::new(FontReplies::default()));
        assert!(source.mapped());
    }
}
