//! WebSocket de las paginas: las conexiones las abre solo el navegador. El renderer pide abrir,
//! enviar, cerrar y cortar; aqui se valida cada peticion (origen, contenido mixto, red local,
//! cookies, limites por pagina y por origen, ritmo y colas acotadas en bytes) y lo que llega
//! se reenvia a la pagina que lo pidio, con el documento al que pertenecia.

use super::broker::{self, DocContext};
use rsm_net::{Client, WebSocket, WsController, WsEvent, WsRequest, WsSendError};
use rsm_protocol::{self as p, DocumentId, PageId, ToRenderer, limits};
use rsm_sys::ipc::AsyncChannel;
use rsm_url::Url;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Conexiones por pagina (con sus marcos: cada uno es una pagina para el navegador).
pub const MAX_PER_PAGE: usize = 128;
/// Conexiones simultaneas al mismo origen en todo el navegador.
pub const MAX_PER_ORIGIN: usize = 64;
/// Conexiones simultaneas en todo el navegador (las de Chrome).
pub const MAX_TOTAL: usize = 255;

/// Cabe una conexion mas con estas cuentas (total, de la pagina, del origen).
fn admits(total: usize, on_page: usize, on_origin: usize) -> bool {
    total < MAX_TOTAL && on_page < MAX_PER_PAGE && on_origin < MAX_PER_ORIGIN
}
/// Mensajes que puede enviar de golpe una conexion, y los que sostiene por segundo.
const SEND_BURST: f64 = 50_000.0;
const SEND_RATE: f64 = 20_000.0;

struct Entry {
    ctl: WsController,
    doc: DocumentId,
    origin: String,
    tokens: f64,
    last: Instant,
}

#[derive(Default)]
struct State {
    socks: HashMap<(PageId, u32), Entry>,
    per_origin: HashMap<String, usize>,
}

impl State {
    fn remove(&mut self, key: (PageId, u32)) -> Option<Entry> {
        let e = self.socks.remove(&key)?;
        if let Some(n) = self.per_origin.get_mut(&e.origin) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.per_origin.remove(&e.origin);
            }
        }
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
    let mut deadline = None;
    broker::send(chan, &m, &mut deadline)
}

/// Fallo antes de abrir: `WsFailed` y `WsClosed` (1006).
fn refuse(chan: &AsyncChannel, page: PageId, doc: DocumentId, socket: u32) {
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
        let origin = parsed.origin().serialize();
        let on_page = st.socks.keys().filter(|k| k.0 == page).count();
        if !admits(st.socks.len(), on_page, st.per_origin.get(&origin).copied().unwrap_or(0)) {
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
        st.socks.insert(key, Entry { ctl: ws.controller(), doc, origin: origin.clone(), tokens: SEND_BURST, last: Instant::now() });
        *st.per_origin.entry(origin).or_insert(0) += 1;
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
                WsEvent::Text(t) => notify(chan, ToRenderer::WsMessage { page, doc, socket, binary: false, data: p::Bytes(t.into_bytes()) }),
                WsEvent::Binary(b) => notify(chan, ToRenderer::WsMessage { page, doc, socket, binary: true, data: p::Bytes(b) }),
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

    #[test]
    fn limits_per_page_origin_and_browser() {
        assert!(admits(0, 0, 0));
        assert!(admits(MAX_TOTAL - 1, MAX_PER_PAGE - 1, MAX_PER_ORIGIN - 1));
        assert!(!admits(MAX_TOTAL, 0, 0), "tope de todo el navegador");
        assert!(!admits(0, MAX_PER_PAGE, 0));
        assert!(!admits(0, 0, MAX_PER_ORIGIN));
        // Muchas paginas y origenes no pasan del tope global.
        const { assert!(MAX_TOTAL > MAX_PER_PAGE && MAX_TOTAL > MAX_PER_ORIGIN) };
    }
}
