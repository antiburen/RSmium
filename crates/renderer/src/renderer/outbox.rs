//! Lo que sale hacia otra ventana, con control de flujo: el navegador solo tiene a la vez una
//! ventana de `postMessage` y mensajes de puertos de este proceso
//! (`limits::MESSAGE_WINDOW_BYTES` y `MESSAGE_WINDOW_COUNT`); los demas esperan aqui, en la
//! memoria de quien los manda, hasta que dice que ya salieron (`ToRenderer::MessageCredit`). Con
//! ellos esperan, en su orden, los avisos que no deben adelantarlos. Nada se descarta: si no
//! cabe en este proceso, se cierra a la vista.

use rsm_protocol::{Bytes, DocumentId, PageId, ToBrowser, limits};
use std::collections::VecDeque;

// Lo que la pagina puede mandar es lo que el protocolo admite.
const _: () = assert!(rsm_webapi::limits::MAX_WINDOW_MESSAGE == limits::MAX_WINDOW_MESSAGE);

/// Envia al navegador, de una vez.
pub(super) type Out<'a> = dyn FnMut(ToBrowser) + 'a;

#[derive(Default)]
pub(super) struct Outbox {
    held: VecDeque<ToBrowser>,
    /// Lo mandado que el navegador aun no ha devuelto.
    bytes: usize,
    messages: usize,
}

impl Outbox {
    pub(super) fn push(&mut self, m: ToBrowser, send: &mut Out<'_>) {
        if windowed(&m) || (!self.held.is_empty() && keeps_order(&m)) {
            self.held.push_back(m);
            self.drain(send);
        } else {
            send(m);
        }
    }

    pub(super) fn credit(&mut self, bytes: u64, messages: u32, send: &mut Out<'_>) {
        self.bytes = self.bytes.saturating_sub(usize::try_from(bytes).unwrap_or(usize::MAX));
        self.messages = self.messages.saturating_sub(messages as usize);
        self.drain(send);
    }

    fn drain(&mut self, send: &mut Out<'_>) {
        loop {
            let room = self.bytes < limits::MESSAGE_WINDOW_BYTES && self.messages < limits::MESSAGE_WINDOW_COUNT;
            match self.held.pop_front() {
                Some(m) if windowed(&m) && !room => return self.held.push_front(m),
                Some(ToBrowser::PostMessage { page, doc, target, target_origin, data, ports }) => {
                    let data = self.split(page, doc, data, send);
                    send(ToBrowser::PostMessage { page, doc, target, target_origin, data, ports });
                }
                Some(ToBrowser::PortMessage { page, doc, port, data, ports }) => {
                    let data = self.split(page, doc, data, send);
                    send(ToBrowser::PortMessage { page, doc, port, data, ports });
                }
                Some(m) => send(m),
                None => return,
            }
        }
    }

    /// Cuenta un mensaje que sale y, si es grande, manda sus datos en trozos; devuelve los que
    /// quedan para el propio mensaje (ninguno).
    fn split(&mut self, page: PageId, doc: DocumentId, data: Bytes, send: &mut Out<'_>) -> Bytes {
        self.bytes += data.0.len() + limits::MESSAGE_COST;
        self.messages += 1;
        if data.0.len() <= limits::MAX_MESSAGE {
            return data;
        }
        for (i, part) in data.0.chunks(limits::MAX_MESSAGE).enumerate() {
            send(ToBrowser::MessagePart { page, doc, first: i == 0, data: Bytes(part.to_vec()) });
        }
        Bytes(Vec::new())
    }
}

fn windowed(m: &ToBrowser) -> bool {
    matches!(m, ToBrowser::PostMessage { .. } | ToBrowser::PortMessage { .. })
}

/// Lo que no debe llegar antes que un mensaje mandado antes: lo que cambia o cierra ventanas,
/// puertos o documentos (un documento que se fuera antes dejaria sus mensajes sin origen).
fn keeps_order(m: &ToBrowser) -> bool {
    use ToBrowser as B;
    matches!(
        m,
        B::PortClose { .. }
            | B::Window { .. }
            | B::Navigate { .. }
            | B::NavigateFrame { .. }
            | B::FrameNavigate { .. }
            | B::FrameDetach { .. }
            | B::Reload { .. }
            | B::HistoryGo { .. }
            | B::BeforeUnloadReply { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_protocol::WindowRef;

    fn post(len: usize) -> ToBrowser {
        ToBrowser::PostMessage { page: 1, doc: 2, target: WindowRef::Parent {}, target_origin: "*".into(), data: Bytes(vec![7; len]), ports: vec![] }
    }

    /// (clase, bytes de datos) de lo que sale.
    fn kinds(sent: &[ToBrowser]) -> Vec<(&'static str, usize)> {
        sent.iter()
            .map(|m| match m {
                ToBrowser::PostMessage { data, .. } => ("post", data.0.len()),
                ToBrowser::MessagePart { data, first, .. } => (if *first { "primero" } else { "trozo" }, data.0.len()),
                ToBrowser::PortClose { .. } => ("cierre", 0),
                ToBrowser::Pong { .. } => ("pong", 0),
                _ => ("otro", 0),
            })
            .collect()
    }

    #[test]
    fn lo_que_no_cabe_en_la_ventana_espera_en_orden() {
        let (mut o, mut sent) = (Outbox::default(), Vec::new());
        let mut send = |m| sent.push(m);
        for _ in 0..limits::MESSAGE_WINDOW_COUNT + 2 {
            o.push(post(1), &mut send);
        }
        o.push(ToBrowser::PortClose { page: 1, doc: 2, port: 3 }, &mut send);
        o.push(ToBrowser::Pong { seq: 1 }, &mut send);
        assert_eq!(sent.len(), limits::MESSAGE_WINDOW_COUNT + 1, "la ventana y el pong, que no espera");
        assert_eq!(sent.last().map(|m| kinds(std::slice::from_ref(m))[0].0), Some("pong"));
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((1 + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("post", 1)]);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((1 + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("post", 1), ("cierre", 0)], "el cierre del puerto, tras su ultimo mensaje");
    }

    #[test]
    fn un_mensaje_grande_va_en_trozos_y_ocupa_la_ventana_entero() {
        let (mut o, mut sent) = (Outbox::default(), Vec::new());
        let mut send = |m| sent.push(m);
        let big = limits::MESSAGE_WINDOW_BYTES + 3;
        o.push(post(big), &mut send);
        o.push(post(1), &mut send);
        let part = limits::MAX_MESSAGE;
        let mut expected = vec![("primero", part)];
        expected.extend(std::iter::repeat_n(("trozo", part), limits::MESSAGE_WINDOW_BYTES / part - 1));
        expected.extend([("trozo", 3), ("post", 0)]);
        assert_eq!(kinds(&sent), expected);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((big + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("post", 1)]);
    }
}
