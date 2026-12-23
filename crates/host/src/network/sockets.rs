//! WebSocket de las paginas: las conexiones las abre solo el navegador. El renderer pide abrir,
//! enviar, cerrar y cortar; aqui se valida cada peticion (origen, contenido mixto, red local,
//! cookies, limites por pagina, origen, sitio de nivel superior y perfil, ritmo y colas acotadas en bytes) y lo que llega
//! se reenvia a la pagina que lo pidio, con el documento al que pertenecia.

use super::broker::{self, DocContext};
use rsm_net::{Client, WebSocket, WsController, WsEvent, WsRequest, WsSendError};
use rsm_protocol::{self as p, DocumentId, PageId, ToRenderer, limits};
use rsm_sys::ipc::AsyncChannel;
use rsm_url::Url;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Conexiones por pagina (cada marco es una pagina para el navegador).
pub const MAX_PER_PAGE: usize = 128;
/// Conexiones simultaneas al mismo origen en un perfil.
pub const MAX_PER_ORIGIN: usize = 64;
/// Conexiones simultaneas de un sitio de nivel superior (la pagina con todos sus marcos) en un
/// perfil: menos que el tope, para que una pagina no deje sin conexiones a las demas.
pub const MAX_PER_TOP_SITE: usize = 128;
/// Conexiones simultaneas en un perfil (las de Chrome por contexto de red). Cada perfil
/// (normal e incognito) tiene las suyas: uno no ve ni agota las del otro.
pub const MAX_TOTAL: usize = 255;
/// Mensajes que puede enviar de golpe una conexion, y los que sostiene por segundo.
const SEND_BURST: f64 = 50_000.0;
const SEND_RATE: f64 = 20_000.0;

struct Entry {
    ctl: WsController,
    doc: DocumentId,
    slot: Slot,
    tokens: f64,
    last: Instant,
}

/// Donde cuenta una conexion: su perfil, su origen y el sitio de nivel superior de su pagina.
#[derive(Clone, Debug)]
struct Slot {
    incognito: bool,
    origin: String,
    top: String,
}

/// Cuentas de conexiones abiertas, por perfil.
#[derive(Default)]
struct Counts {
    total: [usize; 2],
    per_origin: HashMap<(bool, String), usize>,
    per_top: HashMap<(bool, String), usize>,
}

impl Counts {
    /// Cabe una conexion mas en `s` (`on_page`: las que ya tiene su pagina).
    fn admits(&self, s: &Slot, on_page: usize) -> bool {
        let get = |m: &HashMap<(bool, String), usize>, k: &str| m.get(&(s.incognito, k.to_string())).copied().unwrap_or(0);
        self.total[s.incognito as usize] < MAX_TOTAL
            && on_page < MAX_PER_PAGE
            && get(&self.per_origin, &s.origin) < MAX_PER_ORIGIN
            && get(&self.per_top, &s.top) < MAX_PER_TOP_SITE
    }
    fn add(&mut self, s: &Slot) {
        self.total[s.incognito as usize] += 1;
        *self.per_origin.entry((s.incognito, s.origin.clone())).or_insert(0) += 1;
        *self.per_top.entry((s.incognito, s.top.clone())).or_insert(0) += 1;
    }
    fn remove(&mut self, s: &Slot) {
        let t = &mut self.total[s.incognito as usize];
        *t = t.saturating_sub(1);
        for (m, k) in [(&mut self.per_origin, &s.origin), (&mut self.per_top, &s.top)] {
            let key = (s.incognito, k.clone());
            if let Some(n) = m.get_mut(&key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&key);
                }
            }
        }
    }
}

#[derive(Default)]
struct State {
    socks: HashMap<(PageId, u32), Entry>,
    counts: Counts,
}

impl State {
    fn remove(&mut self, key: (PageId, u32)) -> Option<Entry> {
        let e = self.socks.remove(&key)?;
        self.counts.remove(&e.slot);
        Some(e)
    }
}

/// Resultado de una orden del renderer.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// El renderer repitio un numero de conexion: se le expulsa.
    Duplicate,
}

#[derive(Clone, Default)]
pub struct Sockets {
    state: Arc<Mutex<State>>,
}

fn lock(s: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    match s.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn notify(chan: &AsyncChannel, m: ToRenderer) -> bool {
    let mut patience = None;
    broker::send(chan, &m, &mut patience)
}

/// Manda un mensaje recibido; los grandes, en trozos de [`limits::MAX_MESSAGE`].
fn message(chan: &AsyncChannel, page: PageId, doc: DocumentId, socket: u32, binary: bool, mut data: Vec<u8>) -> bool {
    if data.len() > limits::MAX_MESSAGE {
        let last = data.split_off((data.len() - 1) / limits::MAX_MESSAGE * limits::MAX_MESSAGE);
        for part in data.chunks(limits::MAX_MESSAGE) {
            if !notify(chan, ToRenderer::WsPart { page, doc, socket, data: p::Bytes(part.to_vec()) }) {
                return false;
            }
        }
        data = last;
    }
    notify(chan, ToRenderer::WsMessage { page, doc, socket, binary, data: p::Bytes(data) })
}

/// Fallo antes de abrir: `WsFailed` y `WsClosed` (1006).
pub(crate) fn refuse(chan: &AsyncChannel, page: PageId, doc: DocumentId, socket: u32) {
    notify(chan, ToRenderer::WsFailed { page, doc, socket });
    notify(chan, ToRenderer::WsClosed { page, doc, socket, code: 1006, reason: String::new(), clean: false });
}

impl Sockets {
    /// Abre una conexion pedida por el renderer. Todo lo que no se pueda hacer se contesta
    /// con un fallo a la pagina.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &self,
        chan: Arc<AsyncChannel>,
        client: &Client,
        incognito: bool,
        ctx: &DocContext,
        page: PageId,
        doc: DocumentId,
        socket: u32,
        url: &str,
        protocols: Vec<String>,
    ) -> Verdict {
        let key = (page, socket);
        let mut st = lock(&self.state);
        if st.socks.contains_key(&key) {
            return Verdict::Duplicate;
        }
        let parsed = Url::parse(url).ok().filter(|u| matches!(u.scheme(), "ws" | "wss") && u.fragment().is_none() && u.host_str().is_some());
        let Some(parsed) = parsed else {
            drop(st);
            refuse(&chan, page, doc, socket);
            return Verdict::Ok;
        };
        let slot = Slot { incognito, origin: parsed.origin().serialize(), top: ctx.top_site.serialize() };
        let on_page = st.socks.keys().filter(|k| k.0 == page).count();
        if !st.counts.admits(&slot, on_page) {
            drop(st);
            refuse(&chan, page, doc, socket);
            return Verdict::Ok;
        }
        let mut req = WsRequest::new(parsed);
        req.protocols = protocols;
        req.initiator = Some(ctx.origin.clone());
        req.top_level_site = Some(ctx.top_site.clone());
        req.initiator_address_space = ctx.address_space;
        req.max_message = limits::MAX_WS_MESSAGE;
        // Un documento sin identidad (aislado, `data:`) no tiene cookies.
        req.credentials = !ctx.origin.is_opaque();
        let ws = client.websocket(req);
        st.counts.add(&slot);
        st.socks.insert(key, Entry { ctl: ws.controller(), doc, slot, tokens: SEND_BURST, last: Instant::now() });
        drop(st);
        let reg = self.state.clone();
        let c2 = chan.clone();
        let spawned = std::thread::Builder::new().name("rsm-ws-pump".into()).stack_size(256 << 10).spawn(move || {
            pump(ws, &c2, page, doc, socket);
            lock(&reg).remove(key);
        });
        if spawned.is_err() {
            lock(&self.state).remove(key);
            refuse(&chan, page, doc, socket);
        }
        Verdict::Ok
    }

    fn with<R>(&self, page: PageId, doc: DocumentId, socket: u32, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut st = lock(&self.state);
        // Lo de un documento anterior (o de una conexion ya acabada) se ignora.
        st.socks.get_mut(&(page, socket)).filter(|e| e.doc == doc).map(f)
    }

    pub fn send(&self, page: PageId, doc: DocumentId, socket: u32, binary: bool, data: Vec<u8>) {
        let r = self.with(page, doc, socket, |e| {
            let now = Instant::now();
            e.tokens = (e.tokens + now.duration_since(e.last).as_secs_f64() * SEND_RATE).min(SEND_BURST);
            e.last = now;
            if e.tokens < 1.0 {
                return Err(WsSendError::Full);
            }
            e.tokens -= 1.0;
            if binary {
                e.ctl.send_binary(data)
            } else {
                match String::from_utf8(data) {
                    Ok(s) => e.ctl.send_text(s),
                    Err(_) => Err(WsSendError::Closed),
                }
            }
        });
        // Si la pagina envia mas deprisa de lo que cabe, la conexion falla; el pump avisa.
        if let Some(Err(WsSendError::Full | WsSendError::TooBig)) = r {
            self.with(page, doc, socket, |e| e.ctl.fail());
        }
    }

    pub fn close(&self, page: PageId, doc: DocumentId, socket: u32, code: Option<u16>, reason: &str) {
        self.with(page, doc, socket, |e| e.ctl.close(code, reason));
    }

    pub fn abort(&self, page: PageId, doc: DocumentId, socket: u32) {
        self.with(page, doc, socket, |e| e.ctl.abort());
    }

    /// Corta todas las conexiones de una pagina (navega, se cierra o muere su renderer).
    pub fn close_page(&self, page: PageId) {
        let st = lock(&self.state);
        for (k, e) in st.socks.iter() {
            if k.0 == page {
                e.ctl.abort();
            }
        }
    }
}

/// Reenvia los eventos de una conexion a su pagina hasta que acaba.
fn pump(mut ws: WebSocket, chan: &AsyncChannel, page: PageId, doc: DocumentId, socket: u32) {
    let ctl = ws.controller();
    let mut sent: u64 = 0;
    let flush = |sent: &mut u64| -> bool {
        let mut ok = true;
        while *sent > 0 {
            let n = (*sent).min(u32::MAX as u64);
            *sent -= n;
            ok &= notify(chan, ToRenderer::WsSent { page, doc, socket, bytes: n as u32 });
        }
        ok
    };
    loop {
        let first = match ws.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(ev)) => ev,
            Ok(None) => return,
            Err(()) => continue,
        };
        let mut next = Some(first);
        while let Some(ev) = next.take() {
            let ok = match ev {
                WsEvent::Open { protocol, extensions } => notify(chan, ToRenderer::WsOpened { page, doc, socket, protocol, extensions }),
                WsEvent::Text(t) => message(chan, page, doc, socket, false, t.into_bytes()),
                WsEvent::Binary(b) => message(chan, page, doc, socket, true, b),
                WsEvent::Sent(n) => {
                    sent += n as u64;
                    true
                }
                WsEvent::Error(_) => flush(&mut sent) && notify(chan, ToRenderer::WsFailed { page, doc, socket }),
                WsEvent::Closed { code, reason, clean } => {
                    flush(&mut sent);
                    let reason: String = reason.chars().take(limits::MAX_WS_REASON).collect();
                    notify(chan, ToRenderer::WsClosed { page, doc, socket, code, reason, clean });
                    return;
                }
            };
            if !ok {
                // El renderer no lee o ya no esta.
                ctl.abort();
                return;
            }
            next = ws.try_recv();
        }
        if !flush(&mut sent) {
            ctl.abort();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(incognito: bool, origin: &str, top: &str) -> Slot {
        Slot { incognito, origin: origin.into(), top: top.into() }
    }

    /// Abre en `c` todas las que quepan (por paginas distintas, sin tope de pagina).
    fn fill(c: &mut Counts, s: &Slot) -> usize {
        let mut n = 0;
        while c.admits(s, 0) {
            c.add(s);
            n += 1;
        }
        n
    }

    #[test]
    fn limits_per_page_origin_site_and_profile() {
        let mut c = Counts::default();
        let a = slot(false, "wss://a.test", "https://a.test");
        assert!(c.admits(&a, MAX_PER_PAGE - 1));
        assert!(!c.admits(&a, MAX_PER_PAGE), "tope de la pagina");
        assert_eq!(fill(&mut c, &a), MAX_PER_ORIGIN, "tope del origen");
        // El mismo sitio de nivel superior con otros origenes (sus marcos) no pasa de su cuota.
        let mut opened = MAX_PER_ORIGIN;
        for i in 0.. {
            let n = fill(&mut c, &slot(false, &format!("wss://{i}.otro.test"), "https://a.test"));
            if n == 0 {
                break;
            }
            opened += n;
        }
        assert_eq!(opened, MAX_PER_TOP_SITE, "cuota del sitio de nivel superior");
        // Una pagina con sus marcos no agota el perfil: otro sitio aun puede abrir.
        assert!(c.admits(&slot(false, "wss://b.test", "https://b.test"), 0), "otro sitio no se queda sin conexiones");
        // Muchos sitios llegan al tope del perfil, que no afecta al otro perfil.
        for i in 0.. {
            if fill(&mut c, &slot(false, &format!("wss://x{i}.test"), &format!("https://s{i}.test"))) == 0 {
                break;
            }
        }
        assert_eq!(c.total[0], MAX_TOTAL, "tope del perfil");
        let inc = slot(true, "wss://a.test", "https://a.test");
        assert!(c.admits(&inc, 0), "incognito tiene sus propias conexiones");
        assert_eq!(fill(&mut c, &inc), MAX_PER_ORIGIN);
        // Al cerrarse una, vuelve a caber.
        let x = slot(false, "wss://nuevo.test", "https://nuevo.test");
        assert!(!c.admits(&x, 0));
        c.remove(&a);
        assert!(c.admits(&x, 0));
        const { assert!(MAX_PER_TOP_SITE < MAX_TOTAL && MAX_PER_ORIGIN <= MAX_PER_TOP_SITE) };
    }

    #[test]
    fn closed_sockets_give_back_every_quota() {
        // Un sitio que abre y cierra muchas mas conexiones que sus cuotas (desde marcos de
        // origenes distintos) sigue pudiendo abrir: cerrar descuenta del perfil, del origen y del
        // sitio de nivel superior.
        let mut c = Counts::default();
        for i in 0..MAX_TOTAL * 3 {
            let s = slot(i % 2 == 0, &format!("wss://{}.marco.test", i % 7), "https://a.test");
            assert!(c.admits(&s, 0), "la conexion {i}");
            c.add(&s);
            c.remove(&s);
        }
        assert_eq!(c.total, [0, 0]);
        assert!(c.per_origin.is_empty() && c.per_top.is_empty(), "sin entradas vacias");
    }
}
