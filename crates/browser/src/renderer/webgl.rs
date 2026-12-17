//! WebGL del renderer: los contextos hablan con el proceso de GPU a traves del navegador.
//!
//! Cada llamada de WebGL que necesita respuesta (entregar ordenes, leer pixeles, el fotograma)
//! envia `ToBrowser::Gl` y espera el `ToRenderer::Gl` de su contexto, que el hilo lector entrega
//! aqui sin pasar por el hilo principal (como las fuentes). La espera tiene plazo: si no hay
//! respuesta, el contexto se da por perdido y la pagina recibe `webglcontextlost`.

use rsm_protocol::{Bytes, DocumentId, PageId, ToBrowser};
use rsm_sys::ipc::Channel;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Variable de entorno del renderer que activa WebGL 2 (la pone el navegador con `--webgl2`).
pub const ENV_WEBGL2: &str = "RSM_WEBGL2";
use std::time::{Duration, Instant};

/// Espera maxima por una respuesta (el navegador contesta siempre, aunque sea con contexto
/// perdido; esto solo cubre un navegador que no contesta).
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);
/// Cuanto vale la respuesta a "hay WebGL".
const PROBE_TTL: Duration = Duration::from_secs(5);

pub struct GlLink {
    chan: Arc<Channel>,
    slots: Mutex<HashMap<u32, Vec<u8>>>,
    cv: Condvar,
    /// Una peticion a la vez por proceso.
    busy: Mutex<()>,
    next: AtomicU32,
    probe: Mutex<Option<(Instant, bool)>>,
}

static LINK: OnceLock<Arc<GlLink>> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Lo llama el proceso al arrancar con su canal.
pub fn install(chan: Arc<Channel>) {
    let _ = LINK.set(Arc::new(GlLink {
        chan,
        slots: Mutex::default(),
        cv: Condvar::new(),
        busy: Mutex::new(()),
        next: AtomicU32::new(0),
        probe: Mutex::new(None),
    }));
}

/// Lo llama el hilo lector con cada `ToRenderer::Gl`.
pub fn deliver(ctx: u32, data: Vec<u8>) {
    if let Some(l) = LINK.get() {
        lock(&l.slots).insert(ctx, data);
        l.cv.notify_all();
    }
}

/// Contexto reservado para las lecturas de fotogramas de video (no es de WebGL).
const VIDEO_CTX: u32 = u32::MAX;

pub fn link() -> Option<Arc<GlLink>> {
    LINK.get().cloned()
}

impl GlLink {
    /// Envia y espera la respuesta del contexto `ctx`.
    fn ask(&self, page: PageId, doc: DocumentId, ctx: u32, data: Vec<u8>) -> Option<Vec<u8>> {
        let _g = lock(&self.busy);
        lock(&self.slots).remove(&ctx);
        self.chan.send(&ToBrowser::Gl { page, doc, ctx, data: Bytes(data) }.encode()).ok()?;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut g = lock(&self.slots);
        loop {
            if let Some(v) = g.remove(&ctx) {
                return Some(v);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            g = self.cv.wait_timeout(g, deadline - now).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
        }
    }

    /// Hay WebGL en este perfil ahora (con cache de unos segundos).
    pub fn supported(&self, page: PageId, doc: DocumentId) -> bool {
        if let Some((at, ok)) = *lock(&self.probe)
            && at.elapsed() < PROBE_TTL
        {
            return ok;
        }
        let ok = self.ask(page, doc, 0, Vec::new()).is_some_and(|r| r == [1]);
        *lock(&self.probe) = Some((Instant::now(), ok));
        ok
    }

    /// Fotograma actual del video `player` de la pagina si se decodifica en la GPU: lo
    /// resuelve el navegador (solo videos de esta pagina) y lo lee el proceso de GPU.
    pub fn video_pixels(&self, page: PageId, doc: DocumentId, player: u32) -> Option<(u32, u32, Vec<u8>)> {
        use rsm_webgl::gl::remote::{Reply, Request};
        let r = self.ask(page, doc, VIDEO_CTX, Request::VideoPixels { player }.encode())?;
        let Ok(Reply::Bytes(b)) = Reply::decode(&r) else { return None };
        let w = u32::from_le_bytes(b.get(0..4)?.try_into().ok()?);
        let h = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?);
        let px = b.get(8..)?;
        (w > 0 && h > 0 && px.len() as u64 == w as u64 * h as u64 * 4).then(|| (w, h, px.to_vec()))
    }

    /// Contexto nuevo para un documento.
    pub fn backend(self: &Arc<Self>, page: PageId, doc: DocumentId) -> Box<dyn rsm_webapi::WebGlBackend> {
        let ctx = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1);
        let me = self.clone();
        Box::new(rsm_webapi::RemoteGl::new(Box::new(move |m| me.ask(page, doc, ctx, m.to_vec()))))
    }
}
