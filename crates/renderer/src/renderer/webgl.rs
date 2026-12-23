//! WebGL del renderer: los contextos hablan con el proceso de GPU a traves del navegador.
//!
//! Cada llamada de WebGL que necesita respuesta (entregar ordenes, leer pixeles, el fotograma)
//! envia `ToBrowser::Gl` y espera el `ToRenderer::Gl` de su contexto, que el hilo lector entrega
//! aqui sin pasar por el hilo principal (como las fuentes). Las ordenes de `flush` y `fenceSync` no
//! esperan la suya (ver [`GlLink::post`]): con el proceso de GPU arrancando dejaban la pagina
//! parada. El navegador contesta siempre (si el
//! proceso de GPU no esta, muere o la pagina ya no existe, con contexto perdido, y la pagina
//! recibe `webglcontextlost`), asi que la espera no tiene plazo de reloj: con el equipo cargado
//! arrancar el proceso de GPU puede llevar mas que cualquier plazo, y un contexto sano se
//! perderia. Solo acaba sin respuesta si se corta el canal con el navegador.
//!
//! Mientras el proceso de GPU arranca, el final de una tarea no presenta los lienzos (quedan
//! pendientes hasta que llega, ver [`crate::renderer::formats::Gate::ready`]) y solo espera quien
//! pide un dato (`readPixels`), como en Chrome. Esa espera es nuestra, no de la pagina: mientras
//! dura se le dice cada poco al navegador, que no la cuenta como silencio
//! ([`GlLink::counts_as_waiting`]).
//! Tampoco se espera por una pagina que el navegador cerro o que ya carga otro documento: lo ve el
//! hilo lector ([`page_message`]) y la espera termina (si no, el hilo principal, con todas las
//! paginas del proceso, quedaria parado).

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
    /// Una peticion a la vez por proceso. Guarda el lote de ordenes enviado cuya respuesta no se
    /// ha recogido, si lo hay: (pagina, documento, contexto).
    busy: Mutex<Option<(PageId, DocumentId, u32)>>,
    /// Veces que alguien se ha parado a esperar una respuesta.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicUsize,
    next: AtomicU32,
    probe: Mutex<Option<(Instant, bool)>>,
    /// Se corto el canal con el navegador: ya no llegara ninguna respuesta.
    closed: AtomicBool,
    /// Lo que el hilo lector sabe ya de cada pagina: `None` cerrada, `Some(doc)` su documento
    /// mas reciente. Una pagina que vuelve a crearse sale de aqui.
    pages: Mutex<HashMap<PageId, Option<DocumentId>>>,
    engine: Mutex<Engine>,
}

/// Lo que decide si una espera se le dice al navegador ([`GlLink::counts_as_waiting`]).
#[derive(Default)]
struct Engine {
    /// El hilo del motor esta en una entrega a WebGL (que puede esperar).
    delivering: bool,
    /// Primera vez que se le dijo desde que el proceso de GPU dejo de estar arrancado: el tope es
    /// de todo ese arranque, no de cada espera.
    covered_since: Option<Instant>,
}

/// Quita la marca de [`GlLink::on_engine`] al salir, tambien si algo falla.
struct OnEngine<'a>(&'a Mutex<Engine>);

impl Drop for OnEngine<'_> {
    fn drop(&mut self) {
        lock(self.0).delivering = false;
    }
}

static LINK: OnceLock<Arc<GlLink>> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Lo llama el proceso al arrancar con su canal.
pub fn install(chan: Arc<Channel>) {
    let _ = LINK.set(Arc::new(GlLink::new(chan)));
}

/// Lo llama el hilo lector con cada mensaje que no es de WebGL, antes de pasarlo al hilo
/// principal (que puede estar parado esperando a WebGL): una pagina cerrada o con otro documento
/// deja de esperar.
pub fn page_message(m: &rsm_protocol::ToRenderer) {
    if let Some(l) = LINK.get() {
        l.page_message(m);
    }
}

/// Lo mas que una pagina espera a un proceso de GPU que arranca sin que cuente como silencio, por
/// arranque. El arranque no tiene tope de reloj (mientras avance); uno en frio, con las
/// comprobaciones de firmas de lo que el controlador inyecta, pasa de los 20 s.
const GPU_WAIT_CAP: Duration = Duration::from_secs(60);

/// Lo llama el hilo lector con cada `ToRenderer::Gl`.
pub fn deliver(ctx: u32, data: Vec<u8>) {
    if let Some(l) = LINK.get() {
        l.deliver(ctx, data);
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
            busy: Mutex::new(None),
            #[cfg(test)]
            waits: Default::default(),
            next: AtomicU32::new(0),
            probe: Mutex::new(None),
            pages: Mutex::default(),
            closed: AtomicBool::new(false),
            engine: Mutex::default(),
        }
    }

    /// Ejecuta `f`, una entrega desde el hilo del motor, dejandolo dicho.
    fn on_engine<R>(&self, f: impl FnOnce() -> R) -> R {
        lock(&self.engine).delivering = true;
        let _mark = OnEngine(&self.engine);
        f()
    }

    /// Si lo que se esta esperando se le dice al navegador para que no lo cuente como silencio:
    /// solo mientras la pagina (el hilo del motor, no un worker) esta en una entrega y el proceso
    /// de GPU aun arranca (`ready` falso, en su primer arranque o al relanzarse). En total como
    /// mucho `cap` por arranque, sean cuantas sean las esperas; con el proceso arrancado, una
    /// pagina ocupada en WebGL es como cualquier otra.
    fn counts_as_waiting(&self, ready: bool, cap: Duration, now: Instant) -> bool {
        let mut e = lock(&self.engine);
        if ready {
            // El siguiente arranque (un relanzamiento) estrena tope.
            e.covered_since = None;
            return false;
        }
        if !e.delivering {
            return false;
        }
        let since = *e.covered_since.get_or_insert(now);
        now.saturating_duration_since(since) < cap
    }

    fn deliver(&self, ctx: u32, data: Vec<u8>) {
        lock(&self.slots).insert(ctx, data);
        self.cv.notify_all();
    }

    /// Ver [`page_message`].
    fn page_message(&self, m: &rsm_protocol::ToRenderer) {
        use rsm_protocol::ToRenderer as T;
        // Arrancado: el siguiente arranque estrena tope aunque entre medias nadie haya esperado.
        if let T::MediaFormats { formats } = m
            && formats.iter().any(|s| s == rsm_media::mime::GPU_READY)
        {
            lock(&self.engine).covered_since = None;
        }
        let changed = {
            let mut pages = lock(&self.pages);
            match *m {
                T::ClosePage { page } => pages.insert(page, None) != Some(None),
                T::LoadDocument { page, doc, .. } => pages.insert(page, Some(doc)) != Some(Some(doc)),
                T::CreatePage { page, .. } => pages.remove(&page).is_some(),
                _ => false,
            }
        };
        if changed {
            // Con el cerrojo de las respuestas: quien espera lo comprueba con el tomado.
            let _g = lock(&self.slots);
            self.cv.notify_all();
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
        let owed = self.hand_over(page, doc, ctx, data)?;
        let mut g = lock(&self.slots);
        let reply = loop {
            if let Some(v) = g.remove(&ctx) {
                break Some(v);
            }
            if self.closed.load(Ordering::Acquire) || self.stops_waiting(page, doc, ctx) {
                break None;
            }
            g = self.wait(g);
        };
        drop(owed);
        reply
    }

    /// Envia un lote de ordenes sin esperar su respuesta: solo diria que el contexto sigue vivo, y
    /// si se ha perdido el navegador lo recuerda y lo dice en la siguiente. La respuesta queda
    /// debida; como mucho hay una, y lo siguiente que se envie la recoge antes de salir (asi el
    /// navegador nunca tiene dos peticiones del proceso y una pagina no puede amontonarlas).
    fn post(&self, page: PageId, doc: DocumentId, ctx: u32, data: Vec<u8>) -> bool {
        self.hand_over(page, doc, ctx, data).map(|mut owed| *owed = Some((page, doc, ctx))).is_some()
    }

    /// Recoge la respuesta debida, si la hay, y envia `data`. Devuelve el turno tomado.
    fn hand_over(&self, page: PageId, doc: DocumentId, ctx: u32, data: Vec<u8>) -> Option<std::sync::MutexGuard<'_, Option<(PageId, DocumentId, u32)>>> {
        let mut owed = lock(&self.busy);
        if self.abandoned(page, doc) {
            return None;
        }
        if let Some((p, d, c)) = *owed {
            let mut g = lock(&self.slots);
            // De una pagina que ya no esta no se espera: nadie la va a usar.
            while g.remove(&c).is_none() && !self.abandoned(p, d) {
                if self.closed.load(Ordering::Acquire) || self.abandoned(page, doc) {
                    return None;
                }
                g = self.wait(g);
            }
            *owed = None;
        }
        lock(&self.slots).remove(&ctx);
        self.chan.send(&ToBrowser::Gl { page, doc, ctx, data: Bytes(data) }.encode()).ok()?;
        Some(owed)
    }

    /// Espera a que llegue algo. Si es la pagina la que espera a un proceso de GPU que arranca, se
    /// lo dice cada poco al navegador ([`Self::counts_as_waiting`]): no es que no responda. Lo
    /// dice el hilo que este en la espera: con el turno en manos de un worker, el del motor esta
    /// parado en `busy` y avisa el worker.
    fn wait<'a>(&'a self, g: std::sync::MutexGuard<'a, HashMap<u32, Vec<u8>>>) -> std::sync::MutexGuard<'a, HashMap<u32, Vec<u8>>> {
        #[cfg(test)]
        self.waits.fetch_add(1, Ordering::AcqRel);
        let (g, slept) = self.cv.wait_timeout(g, super::WAIT_NOTICE).unwrap_or_else(|p| p.into_inner());
        if !slept.timed_out() {
            return g;
        }
        drop(g);
        if self.counts_as_waiting(super::formats::gate().ready(), GPU_WAIT_CAP, Instant::now()) {
            super::still_waiting(&self.chan);
        }
        lock(&self.slots)
    }

    /// Una peticion ya enviada se deja de esperar si nadie va a usar la respuesta, salvo una
    /// lectura de video: su contexto es el mismo en todas las paginas, y la respuesta que quedara
    /// en camino la tomaria la siguiente lectura, quiza de otra pagina. El navegador la contesta
    /// siempre, con el fotograma o con contexto perdido.
    fn stops_waiting(&self, page: PageId, doc: DocumentId, ctx: u32) -> bool {
        ctx != VIDEO_CTX && self.abandoned(page, doc)
    }

    /// La pagina se cerro o carga otro documento: nadie va a usar la respuesta.
    fn abandoned(&self, page: PageId, doc: DocumentId) -> bool {
        lock(&self.pages).get(&page).is_some_and(|d| *d != Some(doc))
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
        let r = self.on_engine(|| self.ask(page, doc, VIDEO_CTX, Request::VideoPixels { player }.encode()))?;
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

    /// Contexto nuevo para un documento, para el worker que lo pide: sus esperas no paran la
    /// pagina, asi que entrega todo como siempre.
    pub fn backend(self: &Arc<Self>, page: PageId, doc: DocumentId) -> Box<dyn rsm_webapi::WebGlBackend> {
        let ctx = self.context_id();
        let (me, poster) = (self.clone(), self.clone());
        let gl = rsm_webapi::RemoteGl::new(Box::new(move |m| me.ask(page, doc, ctx, m.to_vec())))
            .with_post(Box::new(move |m| poster.post(page, doc, ctx, m.to_vec())));
        Box::new(gl.with_layer(ctx))
    }

    /// Como [`Self::backend`], para el hilo del motor: no presenta mientras el proceso de GPU
    /// arranca y sus esperas se marcan como las de la pagina.
    pub fn page_backend(self: &Arc<Self>, page: PageId, doc: DocumentId) -> Box<dyn rsm_webapi::WebGlBackend> {
        let ctx = self.context_id();
        let (me, poster) = (self.clone(), self.clone());
        let gl = rsm_webapi::RemoteGl::new(Box::new(move |m| me.on_engine(|| me.ask(page, doc, ctx, m.to_vec()))))
            .with_post(Box::new(move |m| poster.on_engine(|| poster.post(page, doc, ctx, m.to_vec()))))
            .with_ready(Box::new(|| super::formats::gate().ready()));
        Box::new(gl.with_layer(ctx))
    }

    fn context_id(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_protocol::ToRenderer;
    use std::sync::mpsc;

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

    /// `ask` en otro hilo; devuelve por donde llega su resultado, despues de que el mensaje
    /// llegue al "navegador" (asi se sabe que ya espera).
    fn ask_in_thread(link: &Arc<GlLink>, browser: &Channel, page: PageId, doc: DocumentId, ctx: u32) -> mpsc::Receiver<Option<Vec<u8>>> {
        let (tx, rx) = mpsc::channel();
        let l = link.clone();
        std::thread::spawn(move || {
            let _ = tx.send(l.ask(page, doc, ctx, vec![1, 2, 3]));
        });
        let sent = ToBrowser::decode(&browser.recv().unwrap()).unwrap();
        assert!(matches!(sent, ToBrowser::Gl { page: p, doc: d, ctx: c, .. } if p == page && d == doc && c == ctx), "{sent:?}");
        rx
    }

    fn head() -> rsm_protocol::ResponseHead {
        rsm_protocol::ResponseHead {
            url: "https://example.test/".into(),
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html".into(),
            headers: Vec::new(),
            kind: rsm_protocol::ResponseKind::Basic,
            redirected: false,
        }
    }

    /// Tope contra cuelgues de la prueba: sin la comprobacion, la espera no acabaria.
    const CAP: Duration = Duration::from_secs(60);

    /// Una espera por una pagina que el navegador cierra, o que pasa a otro documento, termina en
    /// el acto (contexto perdido), y el proceso sigue contestando a sus otras paginas. Antes el
    /// hilo principal, con todas las paginas del proceso, quedaba parado hasta el plazo.
    #[test]
    fn a_closed_page_stops_waiting_and_the_others_still_get_answers() {
        let (ours, browser) = Channel::pair().unwrap();
        let link = Arc::new(GlLink::new(Arc::new(ours)));
        link.page_message(&ToRenderer::LoadDocument { page: 1, doc: 5, response: head(), secure_context: true });

        let rx = ask_in_thread(&link, &browser, 1, 5, 7);
        link.page_message(&ToRenderer::ClosePage { page: 1 });
        assert_eq!(rx.recv_timeout(CAP), Ok(None), "la pagina cerrada deja de esperar");
        // Lo siguiente de esa pagina ni se envia.
        assert_eq!(link.ask(1, 5, 7, Vec::new()), None);

        // Otro documento en la misma pagina: el anterior deja de esperar.
        let rx = ask_in_thread(&link, &browser, 2, 8, 9);
        link.page_message(&ToRenderer::LoadDocument { page: 2, doc: 8, response: head(), secure_context: true });
        link.deliver(9, vec![4]);
        assert_eq!(rx.recv_timeout(CAP), Ok(Some(vec![4])), "el mismo documento sigue esperando su respuesta");
        let rx = ask_in_thread(&link, &browser, 2, 8, 9);
        link.page_message(&ToRenderer::LoadDocument { page: 2, doc: 10, response: head(), secure_context: true });
        assert_eq!(rx.recv_timeout(CAP), Ok(None), "el documento sustituido deja de esperar");

        // Otra pagina del mismo proceso sigue contestando.
        let rx = ask_in_thread(&link, &browser, 3, 11, 12);
        link.deliver(12, vec![6]);
        assert_eq!(rx.recv_timeout(CAP), Ok(Some(vec![6])));
        // Una pagina que se vuelve a crear con el mismo numero empieza de cero.
        link.page_message(&ToRenderer::CreatePage { page: 1, width: 1, height: 1, scale: 1.0, zoom: 1.0, visible: true });
        let rx = ask_in_thread(&link, &browser, 1, 13, 14);
        link.deliver(14, vec![7]);
        assert_eq!(rx.recv_timeout(CAP), Ok(Some(vec![7])));
    }

    /// Mientras la pagina espera a un proceso de GPU que arranca, la espera no cuenta como
    /// silencio, hasta un tope por arranque que varias esperas seguidas comparten; no antes ni
    /// despues de esperar, ni la de un worker, ni con el proceso ya arrancado (una pagina que solo
    /// pide datos es como cualquier otra pagina ocupada). Los instantes se dan: no se mide ningun
    /// tiempo.
    #[test]
    fn a_wait_is_not_silence_only_while_the_gpu_starts_and_up_to_one_cap() {
        let (ours, _browser) = Channel::pair().unwrap();
        let link = GlLink::new(Arc::new(ours));
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let cap = Duration::from_secs(60);
        let asks = |ready: bool, s: u64| link.counts_as_waiting(ready, cap, at(s));
        assert!(!asks(false, 0), "nadie espera");
        // La de un worker no pasa por `on_engine`: nada cambia.
        link.on_engine(|| assert!(asks(false, 1)));
        assert!(!asks(false, 2), "ya no espera");
        // Las esperas siguientes del mismo arranque no estrenan tope.
        link.on_engine(|| assert!(asks(false, 60)));
        link.on_engine(|| assert!(!asks(false, 61), "pasado el tope"));
        // Un relanzamiento es otro arranque: basta con que entre medias se anunciara el proceso
        // arrancado, sin que nadie esperase.
        let formats = |names: &[&str]| ToRenderer::MediaFormats { formats: names.iter().map(|s| s.to_string()).collect() };
        link.page_message(&formats(&["mp4"]));
        link.on_engine(|| assert!(!asks(false, 62), "el mismo arranque"));
        link.page_message(&formats(&["mp4", rsm_media::mime::GPU_READY]));
        link.on_engine(|| assert!(asks(false, 500)));
        // Arrancado: ninguna espera se descuenta, y vista una con el proceso arrancado, la
        // siguiente estrena tope.
        link.on_engine(|| assert!(!asks(true, 501)));
        link.on_engine(|| assert!(asks(false, 900)));
    }

    /// La espera de la pagina por una respuesta se le dice al navegador (en las pruebas no se ha
    /// anunciado el proceso de GPU arrancado).
    #[test]
    fn a_page_wait_tells_the_browser() {
        let (ours, browser) = Channel::pair().unwrap();
        let link = Arc::new(GlLink::new(Arc::new(ours)));
        let l = link.clone();
        let page = std::thread::spawn(move || l.on_engine(|| l.ask(1, 1, 7, vec![1])));
        assert!(matches!(ToBrowser::decode(&browser.recv().unwrap()), Ok(ToBrowser::Gl { ctx: 7, .. })));
        // Llega cuando llega: solo un cuelgue la pararia.
        assert!(matches!(ToBrowser::decode(&browser.recv().unwrap()), Ok(ToBrowser::Waited {})));
        link.deliver(7, vec![9]);
        assert_eq!(page.join().unwrap(), Some(vec![9]));
    }

    /// Lo que mandan `flush` y `fenceSync` no espera respuesta: con un
    /// navegador que no contesta nunca (el proceso de GPU sin arrancar) la llamada vuelve, y solo
    /// se para quien necesita un dato. Lo siguiente no sale hasta que esa respuesta llega.
    #[test]
    fn command_batches_do_not_wait_for_an_answer() {
        use rsm_webgl::gl::remote::{Reply, Request};
        let (ours, browser) = Channel::pair().unwrap();
        let link = Arc::new(GlLink::new(Arc::new(ours)));
        let commands = Request::Commands(vec![1, 2]).encode();
        let query = vec![1, 2, 3];
        let (tx, rx) = mpsc::channel();
        let (l, c, q) = (link.clone(), commands.clone(), query.clone());
        let page = std::thread::spawn(move || {
            tx.send(l.post(1, 1, 7, c).then(Vec::new)).unwrap();
            tx.send(l.ask(1, 1, 7, q)).unwrap();
        });
        let waits = || link.waits.load(Ordering::Acquire);
        // La primera espera es la de la consulta, no la del lote: su resultado ya esta aqui.
        while waits() == 0 {
            std::thread::yield_now();
        }
        let first = rx.try_recv();
        let sent = |m: Vec<u8>| match ToBrowser::decode(&m).unwrap() {
            ToBrowser::Gl { data, .. } => data.0,
            other => panic!("{other:?}"),
        };
        if first.is_err() {
            link.disconnect();
        }
        assert_eq!(first, Ok(Some(Vec::new())), "el lote se paro a esperar");
        assert_eq!(sent(browser.recv().unwrap()), commands);
        // Con la respuesta del lote pendiente, la consulta no ha salido: al llegar, sale.
        link.deliver(7, Reply::Ok.encode());
        assert_eq!(sent(browser.recv().unwrap()), query);
        link.deliver(7, vec![9]);
        assert_eq!(rx.recv_timeout(CAP), Ok(Some(vec![9])), "la consulta toma su respuesta, no la del lote");
        page.join().unwrap();
        // Y un lote de una pagina que se cierra no deja a las demas esperando su respuesta.
        assert!(link.post(2, 1, 8, commands.clone()));
        link.page_message(&ToRenderer::ClosePage { page: 2 });
        assert!(link.post(3, 1, 9, commands.clone()));
        assert_eq!(sent(browser.recv().unwrap()), commands);
        assert_eq!(sent(browser.recv().unwrap()), commands);
    }

    /// Una lectura de video ya enviada espera su respuesta aunque la pagina se cierre: el contexto
    /// es el mismo en todas, y si la dejara en camino la tomaria la lectura de otra pagina.
    #[test]
    fn a_video_read_takes_its_own_answer_even_if_the_page_closes() {
        let (ours, browser) = Channel::pair().unwrap();
        let link = Arc::new(GlLink::new(Arc::new(ours)));
        let rx = ask_in_thread(&link, &browser, 1, 5, VIDEO_CTX);
        link.page_message(&ToRenderer::ClosePage { page: 1 });
        assert!(!link.stops_waiting(1, 5, VIDEO_CTX) && link.stops_waiting(1, 5, 7));
        link.deliver(VIDEO_CTX, vec![4]);
        assert_eq!(rx.recv_timeout(CAP), Ok(Some(vec![4])));
        // Lo siguiente de esa pagina ni se envia.
        assert_eq!(link.ask(1, 5, VIDEO_CTX, Vec::new()), None);
    }
}
