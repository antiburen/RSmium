//! El hilo que escribe un flujo en su anillo de memoria compartida.

use rsm_media::shared::SharedBytes;
use rsm_sys::ipc::SharedMemory;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// El anillo compartido con el navegador y con quien escucha.
pub struct Ring(pub SharedMemory);

impl SharedBytes for Ring {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        self.0.read(offset, dst).is_ok()
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        self.0.write(offset, src).is_ok()
    }
    fn load_u32(&self, offset: usize) -> u32 {
        self.0.load_u32(offset).unwrap_or(0)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        self.0.load_u64(offset).unwrap_or(0)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        if let Ok(a) = self.0.atomic_u32(offset) {
            a.store(v, Ordering::Release);
        }
    }
    fn store_u64(&self, offset: usize, v: u64) {
        if let Ok(a) = self.0.atomic_u64(offset) {
            a.store(v, Ordering::Release);
        }
    }
}

/// Un flujo escribiendose. Al soltarlo se para y se espera a su hilo: despues no escribe nada.
pub struct Writer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    /// `body` escribe hasta que `stop` sea cierto. Solo la fuente de prueba sabe capturar.
    #[cfg(feature = "pruebas")]
    pub fn spawn(body: impl FnOnce(&AtomicBool) + Send + 'static) -> std::io::Result<Writer> {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = stop.clone();
        let thread = std::thread::Builder::new().name("rsm-captura-flujo".into()).stack_size(256 << 10).spawn(move || body(&seen))?;
        Ok(Writer { stop, thread: Some(thread) })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            // Un hilo que entro en panico ya no escribe.
            let _ = t.join();
        }
    }
}
