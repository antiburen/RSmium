//! WebGL de las paginas: cada contexto de un documento es un contexto del proceso de GPU de su
//! perfil (el de incognito tiene el suyo). El navegador reparte los numeros de contexto del
//! proceso de GPU (la pagina nunca los ve), limita los contextos por pagina, pasa los mensajes
//! sin mirarlos por dentro (el proceso de GPU los valida) y devuelve cada respuesta al
//! documento que pregunto. Si el proceso de GPU no esta o muere, la respuesta es de contexto
//! perdido: el renderer nunca espera para siempre. Si el proceso de GPU dice que las ordenes no
//! eran validas, el renderer miente y se le expulsa.

use crate::graphics::gpu::GpuStatus;
use crate::host::{HostMsg, PageEvent, Processes};
use rsm_protocol::{PageId, ToRenderer};
use rsm_webgl::gl::remote::{Reply, Request, VIDEO_PIXELS_CTX};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Mensajes en espera de que arranque el proceso de GPU.
const MAX_WAITING: usize = 256;

/// Contextos WebGL abiertos a la vez por pagina.
pub const MAX_GL_PER_PAGE: usize = 16;

struct Client {
    host: u32,
    page: PageId,
    ctx: u32,
    incognito: bool,
    /// Proceso de GPU en que se abrio (cambia si muere y se relanza).
    epoch: u32,
    /// Tiene una lectura de fotograma de video sin contestar.
    video_pending: bool,
}

/// Correspondencia entre los contextos de los renderers y los del proceso de GPU.
#[derive(Default)]
pub(crate) struct GlRoutes {
    by_client: HashMap<(u32, PageId, u32), u32>,
    by_gid: HashMap<u32, Client>,
    next: u32,
    /// Mensajes que esperan a que arranque su proceso de GPU: (renderer, pagina, contexto,
    /// datos, desde).
    waiting: Vec<(u32, PageId, u32, Vec<u8>, Instant)>,
    /// Contextos que se perdieron (el proceso de GPU murio o los dio por perdidos). El renderer
    /// puede no saberlo aun (no tenia nada en vuelo): hasta que pida uno nuevo (`Reset`), sus
    /// ordenes se contestan con contexto perdido. Si llegaran al proceso de GPU como las de un
    /// contexto nuevo, las rechazaria como hostiles y el renderer seria expulsado.
    lost: HashSet<(u32, PageId, u32)>,
}

impl GlRoutes {
    /// La pagina tiene una lectura de fotograma de video sin contestar.
    fn video_read_pending(&self, host: u32, page: PageId) -> bool {
        self.by_gid.values().any(|c| c.host == host && c.page == page && c.video_pending)
    }
}

impl Processes {
    pub(crate) fn on_gl(&mut self, host: u32, page: PageId, ctx: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        if !self.pages.contains_key(&page) {
            return;
        }
        // Las variantes resueltas (`*At`) solo las crea el navegador: si llegan del renderer, miente.
        if matches!(data.first(), Some(7 | 8)) {
            return self.violation(host, "WebGL: peticion de video ya resuelta".into(), out);
        }
        // Las lecturas de video van por su contexto y solo ellas (ver `VIDEO_PIXELS_CTX`).
        if (ctx == VIDEO_PIXELS_CTX) != (data.first() == Some(&6)) {
            return self.violation(host, "WebGL: lectura de video fuera de su contexto".into(), out);
        }
        let Some(p) = self.pages.get(&page) else { return };
        let incognito = p.net.incognito;
        let gpu = if incognito { self.gpu_incognito.clone() } else { self.gpu.clone() };
        if ctx == 0 {
            if incognito {
                gpu.ensure_started();
            }
            let ok = gpu.webgl_available();
            self.send(host, ToRenderer::Gl { ctx: 0, data: rsm_protocol::Bytes(vec![ok as u8]) });
            return;
        }
        self.sweep_gl();
        let key = (host, page, ctx);
        if self.gl.lost.contains(&key) {
            if !matches!(Request::decode(&data), Ok(Request::Reset)) {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                return;
            }
            self.gl.lost.remove(&key);
        }
        // Proceso de GPU arrancando (incognito, o relanzandose): el mensaje espera.
        if gpu.webgl_available() && !gpu.running() {
            if self.gl.waiting.len() >= MAX_WAITING {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                return;
            }
            // Se guarda sin resolver: el video se resuelve al reintentar (con el proceso nuevo).
            self.gl.waiting.push((host, page, ctx, data, Instant::now()));
            return;
        }
        // Video como textura o como pixeles: se resuelve aqui, solo con los videos de la pagina.
        let mut data = data;
        let mut video_read = false;
        if matches!(data.first(), Some(5 | 6)) {
            let resolved = match Request::decode(&data) {
                Ok(Request::VideoTexture { player, target, level, flip }) => {
                    self.media.gpu_frame(page, player).map(|(stream, frame)| Request::VideoTextureAt { stream, frame, target, level, flip })
                }
                Ok(Request::VideoPixels { player }) => {
                    // Cada lectura cuesta un dibujo y una copia sincrona en la GPU compartida: como
                    // mucho una en vuelo por pagina; un renderer honrado espera la respuesta.
                    let busy = self.gl.video_read_pending(host, page);
                    video_read = true;
                    if busy { None } else { self.media.gpu_frame(page, player).map(|(stream, frame)| Request::VideoPixelsAt { stream, frame }) }
                }
                _ => return self.violation(host, "WebGL: peticion de video mal formada".into(), out),
            };
            match resolved {
                Some(r) if !r.from_renderer() => data = r.encode(),
                _ => {
                    self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::NoPixels.encode()) });
                    return;
                }
            }
        }
        let epoch = gpu.epoch();
        // Un contexto de un proceso de GPU anterior ya se perdio: empieza de nuevo (Reset). Si el
        // renderer aun no lo sabe (no tenia nada en vuelo al caer el proceso), sus ordenes siguientes
        // no son las de un contexto nuevo: se le dice que lo perdio, en vez de mandarlas al proceso
        // nuevo, que las rechazaria como hostiles y expulsaria al renderer.
        if let Some(gid) = self.gl.by_client.get(&key).copied()
            && self.gl.by_gid.get(&gid).is_some_and(|c| c.epoch != epoch)
        {
            self.gl.by_client.remove(&key);
            self.gl.by_gid.remove(&gid);
            if !matches!(Request::decode(&data), Ok(Request::Reset)) {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                return;
            }
        }
        let gid = match self.gl.by_client.get(&key) {
            Some(g) => *g,
            None => {
                let open = self.gl.by_gid.values().filter(|c| c.page == page && c.host == host).count();
                if open >= MAX_GL_PER_PAGE {
                    self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                    return;
                }
                self.gl.next = self.gl.next.wrapping_add(1).max(1);
                while self.gl.by_gid.contains_key(&self.gl.next) {
                    self.gl.next = self.gl.next.wrapping_add(1).max(1);
                }
                let gid = self.gl.next;
                self.gl.by_client.insert(key, gid);
                self.gl.by_gid.insert(gid, Client { host, page, ctx, incognito, epoch, video_pending: false });
                gid
            }
        };
        if video_read && let Some(c) = self.gl.by_gid.get_mut(&gid) {
            c.video_pending = true;
        }
        let inbox = self.inbox.clone();
        let sink: crate::host::gpu::GlSink = Arc::new(move |g, d| inbox.push(HostMsg::Gl { gid: g, data: d }));
        if !gpu.gl_send(gid, data, sink) {
            self.gl.by_client.remove(&key);
            self.gl.by_gid.remove(&gid);
            self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
        }
    }

    pub(crate) fn on_gl_reply(&mut self, gid: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        let Some(c) = self.gl.by_gid.get_mut(&gid) else { return };
        // Por el contexto de las lecturas de video solo van lecturas: cada respuesta es la de una.
        c.video_pending = false;
        let (host, page, ctx) = (c.host, c.page, c.ctx);
        let alive = self.pages.get(&page).is_some_and(|p| p.host == host);
        match Reply::decode(&data) {
            Ok(Reply::Rejected) => {
                self.close_gl(gid);
                return self.violation(host, "WebGL: ordenes invalidas".into(), out);
            }
            Ok(Reply::Lost) => {
                // El contexto ya no existe en el proceso de GPU: hasta que el renderer pida otro, lo
                // que envie se contesta con contexto perdido.
                self.close_gl(gid);
                if ctx != VIDEO_PIXELS_CTX && alive {
                    self.gl.lost.insert((host, page, ctx));
                }
            }
            Ok(_) => {}
            // El proceso de GPU contesto basura: el contexto se da por perdido.
            Err(_) => {
                self.close_gl(gid);
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                return;
            }
        }
        // Tambien si la pagina ya no existe: su renderer (si sigue vivo) espera esta respuesta
        // con el hilo principal parado, y sin ella esperaria a su plazo.
        self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(data) });
    }

    fn close_gl(&mut self, gid: u32) {
        if let Some(c) = self.gl.by_gid.remove(&gid) {
            self.gl.by_client.remove(&(c.host, c.page, c.ctx));
            let gpu = if c.incognito { &self.gpu_incognito } else { &self.gpu };
            gpu.gl_close(gid);
        }
    }

    /// Reintenta lo que esperaba al proceso de GPU (en cada `poll`).
    pub(crate) fn retry_gl(&mut self, out: &mut Vec<PageEvent>) {
        if self.gl.waiting.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.gl.waiting);
        for (host, page, ctx, data, since) in list {
            // La pagina ya no existe: su renderer, si sigue vivo, espera esta respuesta con el hilo
            // principal parado (todas sus paginas). Antes se descartaba en silencio.
            let Some(p) = self.pages.get(&page).filter(|p| p.host == host) else {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                continue;
            };
            let gpu = if p.net.incognito { self.gpu_incognito.clone() } else { self.gpu.clone() };
            if gpu.running() {
                self.on_gl(host, page, ctx, data, out);
            } else if !gpu.webgl_available() || matches!(gpu.status(), GpuStatus::Idle) {
                // Mientras arranca (o se relanza) se espera lo que tarde, sin plazo propio: con el
                // equipo cargado puede llevar decenas de segundos, y un arranque atascado ya lo da
                // por caido `GpuHost` (tres caidas lo desactivan, y entonces se pierde).
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
            } else {
                self.gl.waiting.push((host, page, ctx, data, since));
            }
        }
    }

    /// Cierra los contextos de paginas que ya no existen o cambiaron de renderer.
    pub(crate) fn sweep_gl(&mut self) {
        let dead: Vec<u32> = self.gl.by_gid.iter().filter(|(_, c)| !self.pages.get(&c.page).is_some_and(|p| p.host == c.host)).map(|(g, _)| *g).collect();
        for g in dead {
            self.close_gl(g);
        }
        let pages = &self.pages;
        self.gl.lost.retain(|(host, page, _)| pages.get(page).is_some_and(|p| p.host == *host));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Como mucho una lectura de video en vuelo por pagina: la siguiente no llega a la GPU.
    #[test]
    fn one_video_read_in_flight_per_page() {
        let mut r = GlRoutes::default();
        let client = |host, page, pending| Client { host, page, ctx: VIDEO_PIXELS_CTX, incognito: false, epoch: 1, video_pending: pending };
        r.by_gid.insert(1, client(1, 10, false));
        r.by_gid.insert(2, client(2, 20, true));
        assert!(!r.video_read_pending(1, 10));
        assert!(r.video_read_pending(2, 20));
        // Otra pagina u otro renderer no se ven afectados.
        assert!(!r.video_read_pending(1, 20) && !r.video_read_pending(2, 10));
        r.by_gid.get_mut(&1).unwrap().video_pending = true;
        assert!(r.video_read_pending(1, 10));
    }
}
