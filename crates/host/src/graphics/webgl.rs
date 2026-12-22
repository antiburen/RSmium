//! WebGL de las paginas: cada contexto de un documento es un contexto del proceso de GPU de su
//! perfil (el de incognito tiene el suyo). El navegador reparte los numeros de contexto del
//! proceso de GPU (la pagina nunca los ve), limita los contextos por pagina, pasa los mensajes
//! sin mirarlos por dentro (el proceso de GPU los valida) y devuelve cada respuesta al
//! documento que pregunto. Cada mensaje tiene respuesta, y el renderer la espera sin plazo de
//! reloj: si el proceso de GPU arranca, se espera a que acabe de arrancar (lo vigila
//! [`crate::host::gpu`], por su avance y no por el reloj, y si no lo consigue lo da por caido);
//! si no esta, muere, o la pagina ya no existe, la respuesta es de contexto perdido. Si el
//! proceso de GPU dice que las ordenes no eran validas, el renderer miente y se le expulsa.

use crate::graphics::gpu::GpuStatus;
use crate::host::{HostMsg, PageEvent, Processes};
use rsm_protocol::{PageId, ToRenderer};
use rsm_sys::ipc::{AsyncChannel, IpcError};
use rsm_webgl::gl::remote::{Reply, Request, VIDEO_PIXELS_CTX};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Mensajes en espera de que arranque el proceso de GPU, en total y de cada renderer (uno solo
/// no llena la cola de todos: cada contexto espera su respuesta antes de mandar otro mensaje).
const MAX_WAITING: usize = 256;
const MAX_WAITING_PER_RENDERER: usize = 64;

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

/// Por renderer, su ultima peticion de WebGL sin contestar (pagina y contexto) y, si la respuesta
/// no cupo en la cola hacia el, esa respuesta. El renderer manda una peticion a la vez y la espera
/// sin plazo de reloj: la respuesta no se puede perder, y se reenvia en cada `poll` hasta que quepa
/// o el renderer ya no este. Como mucho una por renderer.
///
/// El renderer reparte las respuestas por numero de contexto, y el de las lecturas de video es el
/// mismo en todas sus paginas (`VIDEO_PIXELS_CTX`): por el solo sale la respuesta de esa peticion,
/// de la pagina que la hizo y una vez. Una de mas la tomaria quien pregunte despues, y la buena de
/// este, ya de sobra, el siguiente, quiza de otro origen. Los demas contextos son de una sola
/// pagina.
#[derive(Default)]
struct GlWaits(HashMap<u32, GlWait>);

#[derive(Debug, PartialEq)]
struct GlWait {
    page: PageId,
    ctx: u32,
    kept: Option<ToRenderer>,
}

impl GlWaits {
    fn asked(&mut self, host: u32, page: PageId, ctx: u32) {
        self.0.insert(host, GlWait { page, ctx, kept: None });
    }

    /// Envia `msg`, una respuesta para `ctx` de `page`, sin bloquear. Por el contexto de video se
    /// descarta si no es la que se espera.
    fn send(&mut self, host: u32, page: PageId, ctx: u32, msg: ToRenderer, chan: &AsyncChannel) {
        let awaited = self.0.get_mut(&host).filter(|w| w.page == page && w.ctx == ctx && w.kept.is_none());
        if awaited.is_none() && ctx == VIDEO_PIXELS_CTX {
            return;
        }
        let full = matches!(chan.send(msg.encode()), Err(IpcError::QueueFull));
        let Some(w) = awaited else { return };
        if full {
            w.kept = Some(msg);
        } else {
            self.0.remove(&host);
        }
    }

    /// Reenvia lo guardado y olvida a los renderers que ya no estan (`chan` no los conoce).
    fn resend<'a>(&mut self, chan: impl Fn(u32) -> Option<&'a AsyncChannel>) {
        self.0.retain(|&host, w| {
            let Some(chan) = chan(host) else { return false };
            w.kept.as_ref().is_none_or(|m| matches!(chan.send(m.encode()), Err(IpcError::QueueFull)))
        });
    }
}

/// Correspondencia entre los contextos de los renderers y los del proceso de GPU.
#[derive(Default)]
pub(crate) struct GlRoutes {
    by_client: HashMap<(u32, PageId, u32), u32>,
    by_gid: HashMap<u32, Client>,
    next: u32,
    /// Mensajes que esperan a que arranque su proceso de GPU: (renderer, pagina, contexto,
    /// datos). Esperan lo que dure el arranque, sin plazo propio: un plazo de reloj perderia
    /// contextos sanos con el equipo cargado, y el arranque ya tiene quien lo vigile.
    waiting: Vec<(u32, PageId, u32, Vec<u8>)>,
    /// La respuesta que espera cada renderer (ver [`GlWaits`]).
    waits: GlWaits,
    /// Contextos que se perdieron (el proceso de GPU murio o los dio por perdidos). El renderer
    /// puede no saberlo aun (no tenia nada en vuelo): hasta que pida uno nuevo (`Reset`), sus
    /// ordenes se contestan con contexto perdido. Si llegaran al proceso de GPU como las de un
    /// contexto nuevo, las rechazaria como hostiles y el renderer seria expulsado.
    lost: HashSet<(u32, PageId, u32)>,
}

impl GlRoutes {
    /// Contexto del proceso de GPU de cada lienzo `rects` que nombra la pagina `page` de `host`:
    /// solo los suyos, del perfil y del proceso de GPU actuales y no perdidos. Lo demas se ignora.
    fn layers(&self, host: u32, page: PageId, incognito: bool, epoch: u32, rects: &[rsm_protocol::GlRect]) -> Vec<(u32, rsm_protocol::GlRect)> {
        rects
            .iter()
            .filter(|l| l.ctx != VIDEO_PIXELS_CTX && !self.lost.contains(&(host, page, l.ctx)))
            .filter_map(|l| {
                let gid = *self.by_client.get(&(host, page, l.ctx))?;
                let c = self.by_gid.get(&gid)?;
                (c.host == host && c.page == page && c.epoch == epoch && c.incognito == incognito).then_some((gid, *l))
            })
            .collect()
    }

    /// Contextos abiertos de la pagina: (numero en el proceso de GPU, renderer, contexto).
    fn of_page(&self, page: PageId) -> Vec<(u32, u32, u32)> {
        self.by_gid.iter().filter(|(_, c)| c.page == page).map(|(g, c)| (*g, c.host, c.ctx)).collect()
    }

    /// La pagina tiene una lectura de fotograma de video sin contestar.
    fn video_read_pending(&self, host: u32, page: PageId) -> bool {
        self.by_gid.values().any(|c| c.host == host && c.page == page && c.video_pending)
    }

    /// No cabe otro mensaje de `host` en la espera del arranque.
    fn waiting_full(&self, host: u32) -> bool {
        self.waiting.len() >= MAX_WAITING || self.waiting.iter().filter(|w| w.0 == host).count() >= MAX_WAITING_PER_RENDERER
    }
}

/// Respuesta de "no hay": al sondeo (`ctx` 0) que no hay WebGL, a lo demas contexto perdido.
pub(crate) fn unavailable(ctx: u32) -> Vec<u8> {
    if ctx == 0 { vec![0] } else { Reply::Lost.encode() }
}

impl Processes {
    /// El renderer `host` mando un mensaje de WebGL de `page` por `ctx` y espera su respuesta.
    pub(crate) fn gl_asked(&mut self, host: u32, page: PageId, ctx: u32) {
        self.gl.waits.asked(host, page, ctx);
    }

    /// Toda respuesta de WebGL sale por aqui: la que se espera no se pierde con la cola llena.
    fn gl_reply(&mut self, host: u32, page: PageId, ctx: u32, data: Vec<u8>) {
        let Some(h) = self.hosts.get(&host) else { return };
        self.gl.waits.send(host, page, ctx, ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(data) }, &h.chan);
    }

    /// Contesta que no hay a un mensaje de WebGL que no llegara a ningun sitio (la pagina o su
    /// documento ya no estan): el renderer espera la respuesta.
    pub(crate) fn gl_unanswerable(&mut self, host: u32, page: PageId, ctx: u32) {
        self.gl_reply(host, page, ctx, unavailable(ctx));
    }

    pub(crate) fn on_gl(&mut self, host: u32, page: PageId, ctx: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        if !self.pages.contains_key(&page) {
            return self.gl_unanswerable(host, page, ctx);
        }
        // Las variantes resueltas (`*At`) solo las crea el navegador: si llegan del renderer, miente.
        if matches!(data.first(), Some(7 | 8)) {
            return self.violation(host, "WebGL: peticion de video ya resuelta".into(), out);
        }
        // Las lecturas de video van por su contexto y solo ellas (ver `VIDEO_PIXELS_CTX`).
        if (ctx == VIDEO_PIXELS_CTX) != (data.first() == Some(&6)) {
            return self.violation(host, "WebGL: lectura de video fuera de su contexto".into(), out);
        }
        let Some(p) = self.pages.get(&page) else { return self.gl_unanswerable(host, page, ctx) };
        let incognito = p.net.incognito;
        let gpu = if incognito { self.gpu_incognito.clone() } else { self.gpu.clone() };
        if ctx == 0 {
            if incognito {
                gpu.ensure_started();
            }
            let ok = gpu.webgl_available();
            self.gl_reply(host, page, 0, vec![ok as u8]);
            return;
        }
        self.sweep_gl();
        let key = (host, page, ctx);
        if self.gl.lost.contains(&key) {
            if !matches!(Request::decode(&data), Ok(Request::Reset)) {
                self.gl_reply(host, page, ctx, Reply::Lost.encode());
                return;
            }
            self.gl.lost.remove(&key);
        }
        // Proceso de GPU arrancando (incognito, o relanzandose): el mensaje espera.
        if gpu.webgl_available() && !gpu.running() {
            if self.gl.waiting_full(host) {
                self.gl_reply(host, page, ctx, Reply::Lost.encode());
                return;
            }
            // Sin sondeo previo el de incognito puede no estar lanzado. Se lanza aqui: para
            // `retry_gl`, uno en reposo es uno que se cerro.
            gpu.ensure_started();
            // Se guarda sin resolver: el video se resuelve al reintentar (con el proceso nuevo).
            self.gl.waiting.push((host, page, ctx, data));
            return;
        }
        // Video como textura o como pixeles: se resuelve aqui, solo con los videos de la pagina.
        let mut data = data;
        let mut video_read = false;
        if matches!(data.first(), Some(5 | 6)) {
            let resolved = match Request::decode(&data) {
                Ok(Request::VideoTexture { player, target, level, flip }) => {
                    self.media.gpu_texture_frame(page, player).map(|(stream, frame)| Request::VideoTextureAt { stream, frame, target, level, flip })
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
                    self.gl_reply(host, page, ctx, Reply::NoPixels.encode());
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
                self.gl_reply(host, page, ctx, Reply::Lost.encode());
                return;
            }
        }
        let gid = match self.gl.by_client.get(&key) {
            Some(g) => *g,
            None => {
                let open = self.gl.by_gid.values().filter(|c| c.page == page && c.host == host).count();
                if open >= MAX_GL_PER_PAGE {
                    self.gl_reply(host, page, ctx, Reply::Lost.encode());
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
        // Una presentacion para la capa: la ventana tiene que volver a presentar (despues de esta
        // orden, por el mismo canal, asi que con la imagen nueva) aunque la pagina no cambie.
        let snapshot = data == Request::Snapshot.encode();
        if !gpu.gl_send(gid, data, sink) {
            // No cupo, o no hay proceso: contexto perdido para la pagina. La ruta se queda, para
            // que su cierre o su `Reset` lleguen al proceso de GPU, que puede tenerlo abierto.
            if ctx != VIDEO_PIXELS_CTX {
                self.gl.lost.insert(key);
            } else if let Some(c) = self.gl.by_gid.get_mut(&gid) {
                c.video_pending = false;
            }
            self.gl_reply(host, page, ctx, Reply::Lost.encode());
        } else if snapshot {
            out.push(PageEvent::GlFrame { page });
        }
    }

    /// Lienzos WebGL de la pagina que compone el proceso de GPU de su perfil: el numero de cada
    /// uno en ese proceso y donde va. Solo contextos de la pagina (de su renderer) abiertos en el
    /// proceso actual: la pagina nunca nombra los de otra.
    pub fn gl_layers(&self, page: PageId) -> Vec<(u32, rsm_protocol::GlRect)> {
        let Some(p) = self.pages.get(&page) else { return Vec::new() };
        let gpu = if p.net.incognito { &self.gpu_incognito } else { &self.gpu };
        self.gl.layers(p.host, page, p.net.incognito, gpu.epoch(), &p.gl)
    }

    /// Dice a la pagina si su ventana presenta por el proceso de GPU, y con ello si sus lienzos
    /// WebGL pueden ir como capa (`ToRenderer::GlLayers`). Solo si cambia.
    pub fn set_gl_layers(&self, page: PageId, on: bool) {
        let Some(p) = self.pages.get(&page) else { return };
        if p.gl_layers_on.swap(on, std::sync::atomic::Ordering::AcqRel) != on
            && let Some(h) = self.hosts.get(&p.host)
        {
            // Es un control: no espera tras nada.
            let _ = crate::host::delivery::post(&h.chan, &ToRenderer::GlLayers { page, on });
        }
    }

    pub(crate) fn on_gl_reply(&mut self, gid: u32, data: Vec<u8>, out: &mut Vec<PageEvent>) {
        let Some(c) = self.gl.by_gid.get_mut(&gid) else { return };
        // Por el contexto de las lecturas de video solo van lecturas: cada respuesta es la de una.
        c.video_pending = false;
        let (host, page, ctx) = (c.host, c.page, c.ctx);
        // Si la pagina ya no esta, la respuesta va igual al renderer que pregunto: puede estar
        // esperandola (no contestar le dejaria esperando).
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
                self.gl_reply(host, page, ctx, Reply::Lost.encode());
                return;
            }
        }
        // Tambien si la pagina ya no existe: su renderer (si sigue vivo) espera esta respuesta
        // con el hilo principal parado, y sin ella esperaria a su plazo.
        self.gl_reply(host, page, ctx, data);
    }

    fn close_gl(&mut self, gid: u32) {
        if let Some(c) = self.gl.by_gid.remove(&gid) {
            self.gl.by_client.remove(&(c.host, c.page, c.ctx));
            let gpu = if c.incognito { &self.gpu_incognito } else { &self.gpu };
            gpu.gl_close(gid);
        }
    }

    /// Reintenta (en cada `poll`) las respuestas que no cupieron y lo que esperaba al proceso de
    /// GPU. Mientras arranca, se sigue esperando; si el arranque falla del todo (queda no
    /// disponible), contexto perdido.
    pub(crate) fn retry_gl(&mut self, out: &mut Vec<PageEvent>) {
        let hosts = &self.hosts;
        self.gl.waits.resend(|host| hosts.get(&host).map(|h| &*h.chan));
        if self.gl.waiting.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.gl.waiting);
        for (host, page, ctx, data) in list {
            let Some(p) = self.pages.get(&page).filter(|p| p.host == host) else {
                self.gl_unanswerable(host, page, ctx);
                continue;
            };
            let gpu = if p.net.incognito { self.gpu_incognito.clone() } else { self.gpu.clone() };
            if gpu.running() {
                self.on_gl(host, page, ctx, data, out);
            } else if !gpu.webgl_available() || matches!(gpu.status(), GpuStatus::Idle) {
                // Mientras arranca (o se relanza) se espera lo que tarde, sin plazo propio: con el
                // equipo cargado puede llevar decenas de segundos, y un arranque atascado ya lo da
                // por caido `GpuHost`. En reposo es que se cerro (la ultima ventana de incognito).
                self.gl_reply(host, page, ctx, Reply::Lost.encode());
            } else {
                // Arrancando o relanzandose; si no hubiera lanzamiento en curso, se lanza.
                gpu.ensure_started();
                self.gl.waiting.push((host, page, ctx, data));
            }
        }
    }

    /// La pagina cambio de documento: los contextos del anterior se cierran en el proceso de GPU
    /// (si no, seguirian ocupando memoria y contando para [`MAX_GL_PER_PAGE`]). Su renderer
    /// recibe contexto perdido: el documento viejo podia estar esperando una respuesta.
    pub(crate) fn retire_gl(&mut self, page: PageId) {
        for (g, host, ctx) in self.gl.of_page(page) {
            self.close_gl(g);
            self.gl_unanswerable(host, page, ctx);
        }
        self.gl.lost.retain(|k| k.1 != page);
        let waiting = std::mem::take(&mut self.gl.waiting);
        for w in waiting {
            if w.1 == page {
                self.gl_unanswerable(w.0, page, w.2);
            } else {
                self.gl.waiting.push(w);
            }
        }
    }

    /// Cierra los contextos de paginas que ya no existen o cambiaron de renderer. Su renderer
    /// recibe contexto perdido: podia estar esperando una respuesta que ya no llegara.
    pub(crate) fn sweep_gl(&mut self) {
        let dead: Vec<(u32, u32, PageId, u32)> = self
            .gl
            .by_gid
            .iter()
            .filter(|(_, c)| !self.pages.get(&c.page).is_some_and(|p| p.host == c.host))
            .map(|(g, c)| (*g, c.host, c.page, c.ctx))
            .collect();
        for (g, host, page, ctx) in dead {
            self.close_gl(g);
            self.gl_unanswerable(host, page, ctx);
        }
        let pages = &self.pages;
        self.gl.lost.retain(|(host, page, _)| pages.get(page).is_some_and(|p| p.host == *host));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::ipc::{Channel, Limits};

    /// Los contextos de una pagina son solo los suyos, de cualquier renderer.
    #[test]
    fn contexts_of_a_page() {
        let mut r = GlRoutes::default();
        let client = |host, page, ctx| Client { host, page, ctx, incognito: false, epoch: 1, video_pending: false };
        r.by_gid.insert(1, client(1, 10, 3));
        r.by_gid.insert(2, client(1, 11, 4));
        r.by_gid.insert(3, client(2, 10, VIDEO_PIXELS_CTX));
        let mut of = r.of_page(10);
        of.sort();
        assert_eq!(of, [(1, 1, 3), (3, 2, VIDEO_PIXELS_CTX)]);
        assert!(r.of_page(12).is_empty());
    }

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

    /// Una pagina solo compone sus propios lienzos: un contexto de otra pagina, de otro renderer,
    /// de un proceso de GPU anterior, del otro perfil, perdido o el de las lecturas de video no
    /// se pone aunque lo nombre.
    #[test]
    fn layers_only_name_own_live_contexts() {
        let mut r = GlRoutes::default();
        let rect = rsm_protocol::Rect::new(0, 0, 4, 4);
        let l = |ctx| rsm_protocol::GlRect { ctx, dest: rect, area: rect, backdrop: 0, after: 0 };
        let mut add = |gid, host, page, ctx, incognito, epoch| {
            r.by_client.insert((host, page, ctx), gid);
            r.by_gid.insert(gid, Client { host, page, ctx, incognito, epoch, video_pending: false });
        };
        add(10, 1, 5, 1, false, 2);
        add(11, 1, 5, 2, false, 1);
        add(12, 1, 6, 3, false, 2);
        add(13, 2, 5, 4, false, 2);
        add(14, 1, 5, 5, true, 2);
        add(15, 1, 5, VIDEO_PIXELS_CTX, false, 2);
        add(16, 1, 5, 7, false, 2);
        r.lost.insert((1, 5, 7));
        let asked: Vec<_> = [1, 2, 3, 4, 5, VIDEO_PIXELS_CTX, 7, 99].into_iter().map(l).collect();
        assert_eq!(r.layers(1, 5, false, 2, &asked), vec![(10, l(1))]);
        assert_eq!(r.layers(1, 5, true, 2, &asked), vec![(14, l(5))]);
        assert!(r.layers(3, 5, false, 2, &asked).is_empty());
    }

    /// Un renderer no llena la espera del arranque de todos: tiene su cupo, y los demas el suyo.
    #[test]
    fn one_renderer_cannot_fill_the_startup_queue() {
        let mut r = GlRoutes::default();
        let page: PageId = 1;
        for i in 0..MAX_WAITING_PER_RENDERER {
            assert!(!r.waiting_full(1));
            r.waiting.push((1, page, i as u32 + 1, vec![0]));
        }
        assert!(r.waiting_full(1));
        assert!(!r.waiting_full(2));
        let mut h = 2;
        while r.waiting.len() < MAX_WAITING {
            if r.waiting.iter().filter(|w| w.0 == h).count() == MAX_WAITING_PER_RENDERER {
                h += 1;
            }
            r.waiting.push((h, page, 1, vec![0]));
        }
        assert!(r.waiting_full(99), "la cola total sigue acotada");
    }

    /// La respuesta que un renderer espera no se pierde con la cola hacia el llena: se guarda (solo
    /// esa) y se reenvia hasta que quepa.
    #[test]
    fn the_awaited_reply_survives_a_full_queue() {
        // La cola admite el mensaje que la atasca y nada mas; no cabe en la tuberia, asi que sigue
        // en ella hasta que el otro extremo lea.
        const BLOCKER: usize = 1 << 20;
        let limits = Limits { max_queued_bytes: BLOCKER, write_timeout: None, ..Limits::default() };
        let (ours, theirs) = Channel::pair_with(limits).unwrap();
        let chan = ours.spawn(|_| {}).unwrap();
        chan.send(vec![0; BLOCKER]).unwrap();
        let reply = |ctx| ToRenderer::Gl { ctx, data: rsm_protocol::Bytes(Reply::Lost.encode()) };
        let mut w = GlWaits::default();
        let wait = |ctx, kept| GlWait { page: 1, ctx, kept };
        w.asked(1, 1, 7);
        w.send(1, 1, 7, reply(7), &chan);
        // Un aviso para otro contexto no ocupa su sitio.
        w.send(1, 1, 8, reply(8), &chan);
        w.resend(|_| Some(&chan));
        assert_eq!(w.0[&1], wait(7, Some(reply(7))), "guardada mientras no quepa");

        assert_eq!(theirs.recv().unwrap().len(), BLOCKER);
        while chan.queued_bytes() > 0 {
            std::thread::yield_now();
        }
        w.resend(|_| Some(&chan));
        assert!(w.0.is_empty(), "contestada");
        assert_eq!(theirs.recv().unwrap(), reply(7).encode());

        // Preguntar de nuevo deja de esperar lo anterior, y un renderer que ya no esta se olvida.
        w.asked(1, 1, 9);
        assert_eq!(w.0[&1], wait(9, None));
        w.resend(|_| None);
        assert!(w.0.is_empty());
    }

    /// El contexto de las lecturas de video es el mismo en todas las paginas del renderer: la
    /// respuesta de una pagina no le llega a quien pregunta desde otra, ni sale una de mas.
    #[test]
    fn a_video_read_answer_only_reaches_the_page_that_asked() {
        const VIDEO: u32 = VIDEO_PIXELS_CTX;
        let (ours, theirs) = Channel::pair_with(Limits::default()).unwrap();
        let chan = ours.spawn(|_| {}).unwrap();
        let reply = |data: u8| ToRenderer::Gl { ctx: VIDEO, data: rsm_protocol::Bytes(vec![data]) };
        let (a, b, c) = (1, 2, 3);
        let mut w = GlWaits::default();

        // Espera B: lo de A no sale ni queda guardado.
        w.asked(1, b, VIDEO);
        w.send(1, a, VIDEO, reply(a as u8), &chan);
        assert_eq!(w.0[&1], GlWait { page: b, ctx: VIDEO, kept: None });
        assert_eq!(chan.queued_bytes(), 0);

        // A pregunta y se cierra esperando: su renderer recibe la respuesta igual.
        w.asked(1, a, VIDEO);
        w.send(1, a, VIDEO, reply(10), &chan);
        // Contestada: otro aviso para A (al cerrarla o al barrerla) no sale.
        w.send(1, a, VIDEO, reply(11), &chan);
        // Pregunta B; el barrido da A por perdida antes de que llegue el fotograma de B.
        w.asked(1, b, VIDEO);
        w.send(1, a, VIDEO, reply(12), &chan);
        w.send(1, b, VIDEO, reply(20), &chan);
        w.send(1, b, VIDEO, reply(21), &chan);
        // Pregunta C: nada anterior es suyo.
        w.asked(1, c, VIDEO);
        w.send(1, b, VIDEO, reply(22), &chan);
        w.send(1, c, VIDEO, reply(30), &chan);
        assert!(w.0.is_empty());

        for data in [10, 20, 30] {
            assert_eq!(theirs.recv().unwrap(), reply(data).encode());
        }
    }
}
