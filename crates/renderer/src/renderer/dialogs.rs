//! Dialogos de los scripts (`alert`, `confirm`, `prompt`): el hilo del motor manda el mensaje y
//! espera aqui la respuesta, que le entrega el hilo que lee el canal. Mientras, en este proceso no
//! corre ningun otro script, temporizador ni respuesta de red (se quedan en cola); el compositor
//! sigue desplazando lo ya pintado.
//!
//! Sin plazo: el navegador contesta todo dialogo que recibe, lo ensene o no, y la espera acaba
//! tambien, como cancelado, si la pagina se cierra, si le llega otro documento, si se congela o
//! si se corta el canal.
//!
//! Por aqui espera tambien la lectura de `document.cookie` que pregunta al navegador
//! ([`crate::jar`]), que igualmente contesta siempre.

use rsm_protocol::{DialogKind, DocumentId, PageId, ToBrowser, ToRenderer};
use rsm_sys::ipc::Channel;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

pub struct Gate {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    /// Pagina y dialogo por los que espera el hilo del motor.
    waiting: Option<(PageId, u32)>,
    answer: Option<Option<String>>,
    /// Los segundos que vale la ultima respuesta de cookies.
    fresh_for: u32,
    /// El canal se corto: ningun dialogo se contestara.
    closed: bool,
}

impl Gate {
    pub const fn new() -> Gate {
        Gate { state: Mutex::new(State { waiting: None, answer: None, fresh_for: 0, closed: false }), changed: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Desde el hilo del motor: `send` manda el dialogo `id` de `page` y se espera la respuesta.
    /// `Some` si se acepto, con el texto escrito; `None` si se cancelo o no se pudo mandar.
    pub fn ask(&self, page: PageId, id: u32, send: impl FnOnce() -> bool) -> Option<String> {
        {
            let mut s = self.lock();
            if s.closed {
                return None;
            }
            // Antes de mandarlo: la respuesta no puede llegar sin nadie apuntado.
            s.waiting = Some((page, id));
            s.answer = None;
        }
        if !send() {
            self.lock().waiting = None;
            return None;
        }
        let mut s = self.lock();
        loop {
            if let Some(answer) = s.answer.take() {
                s.waiting = None;
                return answer;
            }
            if s.closed {
                s.waiting = None;
                return None;
            }
            s = self.changed.wait(s).unwrap_or_else(|p| p.into_inner());
        }
    }

    /// Desde el hilo que lee el canal, con cada mensaje: la respuesta del dialogo, o lo que deja
    /// sin sentido esperarla.
    pub fn on_message(&self, m: &ToRenderer) {
        let mut s = self.lock();
        let Some((page, id)) = s.waiting else { return };
        let answer = match m {
            ToRenderer::DialogReply { page: p, dialog, accepted, text } if *p == page && *dialog == id => accepted.then(|| text.clone().unwrap_or_default()),
            ToRenderer::CookieReply { page: p, request, cookies, fresh_for } if *p == page && *request == id => {
                s.fresh_for = *fresh_for;
                Some(cookies.clone())
            }
            ToRenderer::ClosePage { page: p } | ToRenderer::Freeze { page: p } | ToRenderer::LoadDocument { page: p, .. } if *p == page => None,
            _ => return,
        };
        // Solo vale la primera.
        s.waiting = None;
        s.answer = Some(answer);
        self.changed.notify_all();
    }

    /// El canal se corto.
    pub fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }

    #[cfg(test)]
    fn waiting(&self) -> bool {
        self.lock().waiting.is_some()
    }
}

static GATE: Gate = Gate::new();
static CHANNEL: OnceLock<Arc<Channel>> = OnceLock::new();
static NEXT: AtomicU32 = AtomicU32::new(1);

/// El canal por el que salen los dialogos.
pub fn install(chan: Arc<Channel>) {
    let _ = CHANNEL.set(chan);
}

/// Desde el hilo del motor: abre un dialogo del documento `doc` de `page` y espera.
pub fn ask(page: PageId, doc: DocumentId, kind: DialogKind, message: &str, default_text: &str) -> Option<String> {
    let chan = CHANNEL.get()?;
    let dialog = NEXT.fetch_add(1, Ordering::Relaxed);
    let m = ToBrowser::Dialog { page, doc, dialog, kind, message: message.into(), default_text: default_text.into() };
    GATE.ask(page, dialog, || chan.send(&m.encode()).is_ok())
}

/// Desde el hilo del motor: las cookies que el documento `doc` de `page` ve ahora y los segundos
/// que valen, esperando a que el navegador las diga. `None` si no se pudo preguntar o la pagina ya
/// no esta.
pub fn cookies(page: PageId, doc: DocumentId) -> Option<(String, u32)> {
    let chan = CHANNEL.get()?;
    let request = NEXT.fetch_add(1, Ordering::Relaxed);
    let m = ToBrowser::GetCookies { page, doc, request };
    let cookies = GATE.ask(page, request, || chan.send(&m.encode()).is_ok())?;
    Some((cookies, GATE.lock().fresh_for))
}

pub fn on_message(m: &ToRenderer) {
    GATE.on_message(m);
}

pub fn disconnected() {
    GATE.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un motor que espera en `gate` por el dialogo 7 de la pagina 1, ya apuntado al volver.
    fn waiting(gate: &Arc<Gate>) -> std::thread::JoinHandle<Option<String>> {
        let g = gate.clone();
        let t = std::thread::spawn(move || g.ask(1, 7, || true));
        while !gate.waiting() {
            std::thread::yield_now();
        }
        t
    }

    fn reply(page: PageId, dialog: u32, accepted: bool) -> ToRenderer {
        ToRenderer::DialogReply { page, dialog, accepted, text: Some("Ana".into()) }
    }

    /// Solo la respuesta de ese dialogo, o algo que se lleva su pagina, acaba la espera.
    #[test]
    fn waits_for_its_own_answer() {
        let g = Arc::new(Gate::new());
        let t = waiting(&g);
        for m in [reply(2, 7, true), reply(1, 8, true), ToRenderer::ClosePage { page: 2 }, ToRenderer::Freeze { page: 2 }, ToRenderer::Ping { seq: 1 }] {
            g.on_message(&m);
            assert!(g.waiting(), "{m:?}");
        }
        g.on_message(&reply(1, 7, true));
        // Lo que llegue despues ya no cambia la respuesta.
        g.on_message(&reply(1, 7, false));
        assert_eq!(t.join().unwrap().as_deref(), Some("Ana"));
        for m in [reply(1, 7, false), ToRenderer::ClosePage { page: 1 }, ToRenderer::Freeze { page: 1 }] {
            let t = waiting(&g);
            g.on_message(&m);
            assert_eq!(t.join().unwrap(), None, "{m:?}");
        }
    }

    /// Con el canal cortado la espera acaba y no se vuelve a esperar.
    #[test]
    fn closed_channel_ends_the_wait() {
        let g = Arc::new(Gate::new());
        let t = waiting(&g);
        g.close();
        assert_eq!(t.join().unwrap(), None);
        assert_eq!(g.ask(1, 8, || panic!("ya no se manda nada")), None);
        // Tampoco se espera por uno que no salio.
        let g = Gate::new();
        assert_eq!(g.ask(1, 9, || false), None);
    }
}
