//! WebGL de las paginas: cada contexto de un documento es un contexto del proceso de GPU de su
//! perfil (el de incognito tiene el suyo). El navegador reparte los numeros de contexto del
//! proceso de GPU (la pagina nunca los ve), limita los contextos por pagina, pasa los mensajes
//! sin mirarlos por dentro (el proceso de GPU los valida) y devuelve cada respuesta al
//! documento que pregunto. Si el proceso de GPU no esta o muere, la respuesta es de contexto
//! perdido: el renderer nunca espera para siempre. Si el proceso de GPU dice que las ordenes no
//! eran validas, el renderer miente y se le expulsa.

use super::{HostMsg, PageEvent, Processes};
use rsm_protocol::{PageId, ToRenderer};
use rsm_webgl::gl::remote::{Reply, Request};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Espera maxima de un mensaje a que arranque el proceso de GPU.
const START_WAIT: Duration = Duration::from_secs(15);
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
}

/// Correspondencia entre los contextos de los renderers y los del proceso de GPU.
#[derive(Default)]
pub(super) struct GlRoutes {
    by_client: HashMap<(u32, PageId, u32), u32>,
    by_gid: HashMap<u32, Client>,
    next: u32,
    /// Mensajes que esperan a que arranque su proceso de GPU: (renderer, pagina, contexto,
    /// datos, desde).
    waiting: Vec<(u32, PageId, u32, Vec<u8>, Instant)>,
}

impl Processes {
    pub(super) fn on_gl(&mut self, host: u32, page: PageId, ctx: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        if !self.pages.contains_key(&page) {
            return;
        }
        // Video como textura o como pixeles: se resuelve aqui, solo con los videos de la pagina.
        // Las variantes resueltas (`*At`) solo las crea el navegador: si llegan del renderer, miente.
        let mut data = data;
        match data.first() {
            Some(7 | 8) => return self.violation(host, "WebGL: peticion de video ya resuelta".into(), out),
            Some(5 | 6) if ctx != 0 => {
                let resolved = match Request::decode(&data) {
                    Ok(Request::VideoTexture { player, target, level, flip }) => {
                        self.media.gpu_frame(page, player).map(|(stream, frame)| Request::VideoTextureAt { stream, frame, target, level, flip })
                    }
                    Ok(Request::VideoPixels { player }) => self.media.gpu_frame(page, player).map(|(stream, frame)| Request::VideoPixelsAt { stream, frame }),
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
            _ => {}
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
        // Proceso de GPU arrancando (incognito, o relanzandose): el mensaje espera.
        if gpu.webgl_available() && !gpu.running() {
            if self.gl.waiting.len() >= MAX_WAITING {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                return;
            }
            self.gl.waiting.push((host, page, ctx, data, Instant::now()));
            return;
        }
        let epoch = gpu.epoch();
        let key = (host, page, ctx);
        // Un contexto de un proceso de GPU anterior ya se perdio: empieza de nuevo (Reset).
        if let Some(gid) = self.gl.by_client.get(&key).copied()
            && self.gl.by_gid.get(&gid).is_some_and(|c| c.epoch != epoch)
        {
            self.gl.by_client.remove(&key);
            self.gl.by_gid.remove(&gid);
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
                self.gl.by_gid.insert(gid, Client { host, page, ctx, incognito, epoch });
                gid
            }
        };
        let inbox = self.inbox.clone();
        let sink: crate::host::gpu::GlSink = Arc::new(move |g, d| inbox.push(HostMsg::Gl { gid: g, data: d }));
        if !gpu.gl_send(gid, data, sink) {
            self.gl.by_client.remove(&key);
            self.gl.by_gid.remove(&gid);
            self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
        }
    }

    pub(super) fn on_gl_reply(&mut self, gid: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        let Some(c) = self.gl.by_gid.get(&gid) else { return };
        let (host, page, ctx) = (c.host, c.page, c.ctx);
        let alive = self.pages.get(&page).is_some_and(|p| p.host == host);
        match Reply::decode(&data) {
            Ok(Reply::Rejected) => {
                self.close_gl(gid);
                return self.violation(host, "WebGL: ordenes invalidas".into(), out);
            }
            Ok(Reply::Lost) => {
                // El contexto ya no existe en el proceso de GPU: la siguiente orden abre otro.
                self.close_gl(gid);
            }
            Ok(_) => {}
            // El proceso de GPU contesto basura: el contexto se da por perdido.
            Err(_) => {
                self.close_gl(gid);
                if alive {
                    self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
                }
                return;
            }
        }
        if alive {
            self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(data) });
        }
    }

    fn close_gl(&mut self, gid: u32) {
        if let Some(c) = self.gl.by_gid.remove(&gid) {
            self.gl.by_client.remove(&(c.host, c.page, c.ctx));
            let gpu = if c.incognito { &self.gpu_incognito } else { &self.gpu };
            gpu.gl_close(gid);
        }
    }

    /// Reintenta lo que esperaba al proceso de GPU (en cada `poll`).
    pub(super) fn retry_gl(&mut self, out: &mut Vec<PageEvent>) {
        if self.gl.waiting.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.gl.waiting);
        for (host, page, ctx, data, since) in list {
            let Some(p) = self.pages.get(&page).filter(|p| p.host == host) else { continue };
            let gpu = if p.net.incognito { self.gpu_incognito.clone() } else { self.gpu.clone() };
            if gpu.running() {
                self.on_gl(host, page, ctx, data, out);
            } else if !gpu.webgl_available() || since.elapsed() > START_WAIT {
                self.send(host, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) });
            } else {
                self.gl.waiting.push((host, page, ctx, data, since));
            }
        }
    }

    /// Cierra los contextos de paginas que ya no existen o cambiaron de renderer.
    pub(super) fn sweep_gl(&mut self) {
        let dead: Vec<u32> = self.gl.by_gid.iter().filter(|(_, c)| !self.pages.get(&c.page).is_some_and(|p| p.host == c.host)).map(|(g, _)| *g).collect();
        for g in dead {
            self.close_gl(g);
        }
    }
}
