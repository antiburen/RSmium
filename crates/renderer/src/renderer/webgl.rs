//! WebGL del renderer: los contextos hablan con el proceso de GPU a traves del navegador.
//!
//! Cada llamada de WebGL que necesita respuesta (entregar ordenes, leer pixeles, el fotograma)
//! envia `ToBrowser::Gl` y espera el `ToRenderer::Gl` de su contexto, que el hilo lector entrega
//! aqui sin pasar por el hilo principal (como las fuentes). El navegador contesta siempre (si el
//! proceso de GPU no esta, muere o la pagina ya no existe, con contexto perdido, y la pagina
//! recibe `webglcontextlost`), asi que la espera no tiene plazo de reloj: con el equipo cargado
//! arrancar el proceso de GPU puede llevar mas que cualquier plazo, y un contexto sano se
//! perderia. Solo acaba sin respuesta si se corta el canal con el navegador.

use rsm_protocol::{Bytes, DocumentId, PageId, ToBrowser};
use rsm_sys::ipc::Channel;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Variable de entorno del renderer que desactiva WebGL 2 (la pone el navegador con `--sin-webgl2`).
pub const ENV_NO_WEBGL2: &str = "RSM_SIN_WEBGL2";
use std::time::{Duration, Instant};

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
    /// Se corto el canal con el navegador: ya no llegara ninguna respuesta.
    closed: AtomicBool,
}

static LINK: OnceLock<Arc<GlLink>> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Lo llama el proceso al arrancar con su canal.
pub fn install(chan: Arc<Channel>) {
    let _ = LINK.set(Arc::new(GlLink::new(chan)));
}

/// Lo llama el hilo lector con cada `ToRenderer::Gl`.
pub fn deliver(ctx: u32, data: Vec<u8>) {
    if let Some(l) = LINK.get() {
        lock(&l.slots).insert(ctx, data);
        l.cv.notify_all();
    }
}

/// Lo llama el hilo lector al cortarse el canal: las esperas acaban sin respuesta.
pub fn disconnected() {
    if let Some(l) = LINK.get() {
        l.disconnect();
    }
}

/// Solo pruebas (lo pone el navegador con `Options::renderer_env`): un documento cuya URL acaba
/// en `/sonda-video` intenta leer videos nombrando reproductores que no son suyos, como haria
/// un renderer comprometido, y deja el resultado en su titulo. Solo con la caracteristica
/// `pruebas`, que activan las pruebas de integracion.
#[cfg(feature = "pruebas")]
pub const ENV_PROBE: &str = "RSM_PRUEBA_SONDA_VIDEO";

/// Contexto reservado para las lecturas de fotogramas de video (no es de WebGL).
const VIDEO_CTX: u32 = rsm_webgl::gl::remote::VIDEO_PIXELS_CTX;

pub fn link() -> Option<Arc<GlLink>> {
    LINK.get().cloned()
}

impl GlLink {
    fn new(chan: Arc<Channel>) -> GlLink {
        GlLink {
            chan,
            slots: Mutex::default(),
            cv: Condvar::new(),
            busy: Mutex::new(()),
            next: AtomicU32::new(0),
            probe: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }

    /// Se corto el canal: las esperas en curso y las siguientes acaban sin respuesta.
    fn disconnect(&self) {
        let _g = lock(&self.slots);
        self.closed.store(true, Ordering::Release);
        self.cv.notify_all();
    }

    /// Envia y espera la respuesta del contexto `ctx` (`None` si se corto el canal).
    fn ask(&self, page: PageId, doc: DocumentId, ctx: u32, data: Vec<u8>) -> Option<Vec<u8>> {
        let _g = lock(&self.busy);
        lock(&self.slots).remove(&ctx);
        self.chan.send(&ToBrowser::Gl { page, doc, ctx, data: Bytes(data) }.encode()).ok()?;
        let mut g = lock(&self.slots);
        loop {
            if let Some(v) = g.remove(&ctx) {
                return Some(v);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            g = self.cv.wait(g).unwrap_or_else(|p| p.into_inner());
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

    /// Prueba de aislamiento (ver `ENV_PROBE`): pide fotogramas de muchos reproductores por
    /// los dos caminos y cuenta los que dieron pixeles y los que no contestaron a tiempo.
    /// Con `until_found` (el control, en una pagina con su propio video) repite hasta leer algo: el
    /// video puede tardar en pasar a la GPU, con el equipo cargado mas de 10 s. (Tope de unos 5 min
    /// solo contra cuelgues: la prueba ya pone el suyo al esperar el titulo.) Con `after`, una vez
    /// leido algo hace `after` vueltas mas, cada medio segundo, con una textura de verdad en el
    /// contexto 1, y dice de cuantos reproductores distintos copio algo a la textura, de cuantos
    /// leyo pixeles y cuantas peticiones no contestaron (`tras <t> <p> <s>`): en una pagina con un
    /// video propio y otro de otro origen sin CORS, la textura solo la da el suyo (WebGL no admite
    /// videos contaminados) y los pixeles los dos (el lienzo 2D si los dibuja, contaminado).
    #[cfg(feature = "pruebas")]
    pub fn probe_foreign_videos(&self, page: PageId, doc: DocumentId, until_found: bool, after: u32) {
        let players: Vec<u32> = (0..=64).chain([u32::MAX, 0x7fff_ffff, 12_345, 987_654_321, 1 << 20]).collect();
        let (mut got, mut silent) = (0, 0);
        for round in 0..600 {
            if round > 0 {
                if !until_found || got > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                silent = 0;
            }
            self.probe_round(page, doc, &players, &mut got, &mut silent);
        }
        let mut title = format!("sonda:{got} {silent} {}", players.len() * 2);
        if after > 0 && got > 0 {
            use rsm_webgl::gl::consts::{RGBA, TEXTURE_2D, UNSIGNED_BYTE};
            use rsm_webgl::gl::remote::{Reply, Request, command_messages};
            use rsm_webgl::gl::{Attrs, Cmd};
            let mut stream = Vec::new();
            for c in [
                Cmd::Init { attrs: Attrs::default(), width: 4, height: 4 },
                Cmd::CreateTexture(1),
                Cmd::BindTexture(TEXTURE_2D, 1),
                Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: RGBA, width: 4, height: 4, format: RGBA, ty: UNSIGNED_BYTE, data: None },
            ] {
                c.encode(&mut stream);
            }
            for m in command_messages(&stream) {
                let _ = self.ask(page, doc, 1, m);
            }
            let (mut tex, mut px, mut quiet) = (Vec::new(), Vec::new(), 0);
            for _ in 0..after {
                std::thread::sleep(std::time::Duration::from_millis(500));
                for &player in &players {
                    let t = Request::VideoTexture { player, target: TEXTURE_2D, level: 0, flip: false }.encode();
                    for (ctx, data, seen) in [(1, t, &mut tex), (VIDEO_CTX, Request::VideoPixels { player }.encode(), &mut px)] {
                        match self.ask(page, doc, ctx, data).map(|r| Reply::decode(&r)) {
                            None => quiet += 1,
                            Some(Ok(Reply::NoPixels | Reply::Lost)) => {}
                            Some(_) if !seen.contains(&player) => seen.push(player),
                            Some(_) => {}
                        }
                    }
                }
            }
            title.push_str(&format!(" tras {} {} {quiet}", tex.len(), px.len()));
        }
        let _ = self.chan.send(&ToBrowser::TitleChanged { page, doc, title }.encode());
    }

    #[cfg(feature = "pruebas")]
    fn probe_round(&self, page: PageId, doc: DocumentId, players: &[u32], got: &mut u32, silent: &mut u32) {
        use rsm_webgl::gl::remote::{Reply, Request};
        for &player in players {
            let tex = Request::VideoTexture { player, target: 0x0DE1, level: 0, flip: false }.encode();
            for (ctx, data) in [(1, tex), (VIDEO_CTX, Request::VideoPixels { player }.encode())] {
                match self.ask(page, doc, ctx, data).map(|r| Reply::decode(&r)) {
                    None => *silent += 1,
                    Some(Ok(Reply::NoPixels | Reply::Lost)) => {}
                    Some(_) => *got += 1,
                }
            }
        }
    }

    /// Contexto nuevo para un documento.
    pub fn backend(self: &Arc<Self>, page: PageId, doc: DocumentId) -> Box<dyn rsm_webapi::WebGlBackend> {
        let ctx = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1);
        let me = self.clone();
        Box::new(rsm_webapi::RemoteGl::new(Box::new(move |m| me.ask(page, doc, ctx, m.to_vec()))).with_layer(ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una espera de WebGL acaba cuando se corta el canal con el navegador (sin plazo de reloj, es
    /// lo unico que la termina sin respuesta): si no, el renderer se quedaria colgado para siempre.
    #[test]
    fn a_wait_ends_when_the_browser_channel_is_cut() {
        let (a, _b) = Channel::pair().unwrap();
        let link = Arc::new(GlLink::new(Arc::new(a)));
        let l2 = link.clone();
        let waiter = std::thread::spawn(move || l2.ask(1, 1, 1, vec![1]));
        // Que este esperando de verdad (enviada la peticion) antes de cortar: lo dice `busy`.
        while link.busy.try_lock().is_ok() {
            std::thread::yield_now();
        }
        link.disconnect();
        assert_eq!(waiter.join().unwrap(), None);
        // Y las siguientes no esperan.
        assert_eq!(link.ask(1, 1, 2, vec![1]), None);
    }
}
