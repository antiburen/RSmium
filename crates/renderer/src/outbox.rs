//! Lo que sale hacia otra ventana o hacia un WebSocket, con control de flujo: el navegador solo
//! tiene a la vez una ventana de `postMessage`, mensajes de puertos, de `BroadcastChannel` y
//! envios de WebSocket de este proceso (`limits::MESSAGE_WINDOW_BYTES` y `MESSAGE_WINDOW_COUNT`;
//! una pagina puede mandar decenas de miles en una tarea, mas deprisa de lo que el navegador los
//! atiende); los demas esperan aqui, en la
//! memoria de quien los manda, hasta que dice que ya salieron (`ToRenderer::MessageCredit`). Con
//! ellos esperan, en su orden, los avisos que no deben adelantarlos. Nada se descarta: si no
//! cabe en este proceso, se cierra a la vista.
//!
//! De lo que espera se anuncia al navegador su destino (`BodyLater`) y despues van los datos
//! (`MessageBody`): asi llega aunque entretanto el navegador quite el documento que lo mando.
//! Solo mientras todo lo que espera esta anunciado, para que el navegador decida en el orden en
//! que se mando; lo que transfiere puertos no se anuncia (quien los recibe aun no los tendria).

use rsm_protocol::{BroadcastOp, Bytes, DocumentId, PageId, ToBrowser, limits};
use std::collections::VecDeque;

// Lo que la pagina puede mandar es lo que el protocolo admite.
const _: () = assert!(rsm_webapi::limits::MAX_WINDOW_MESSAGE == limits::MAX_WINDOW_MESSAGE);
const _: () = assert!(rsm_webapi::limits::MAX_WORKER_SOURCE == limits::MAX_WORKER_SOURCE);

/// Envia al navegador, de una vez.
pub(crate) type Out<'a> = dyn FnMut(ToBrowser) + 'a;

#[derive(Default)]
pub(crate) struct Outbox {
    /// Cada mensaje y si ya se anuncio.
    held: VecDeque<(ToBrowser, bool)>,
    /// Cuantos de `held` estan anunciados.
    announced: usize,
    /// Cuantos de `held` deciden un destino o una ventana y no se anunciaron: tras ellos no se
    /// anuncia nada.
    opaque: usize,
    /// Lo mandado que el navegador aun no ha devuelto.
    bytes: usize,
    messages: usize,
}

impl Outbox {
    pub(crate) fn push(&mut self, m: ToBrowser, send: &mut Out<'_>) {
        if windowed(&m) || (!self.held.is_empty() && keeps_order(&m)) {
            let waits = !self.held.is_empty() || !self.room();
            let announce = waits && self.opaque == 0 && self.announced < limits::MAX_ANNOUNCED;
            let header = if announce { header(&m) } else { None };
            let announced = header.is_some();
            if let Some(h) = header {
                send(ToBrowser::BodyLater {});
                send(h);
                self.announced += 1;
            }
            if !announced && !matches!(m, ToBrowser::WsSend { .. }) {
                self.opaque += 1;
            }
            self.held.push_back((m, announced));
            self.drain(send);
        } else {
            send(m);
        }
    }

    fn room(&self) -> bool {
        self.bytes < limits::MESSAGE_WINDOW_BYTES && self.messages < limits::MESSAGE_WINDOW_COUNT
    }

    pub(crate) fn credit(&mut self, bytes: u64, messages: u32, send: &mut Out<'_>) {
        self.bytes = self.bytes.saturating_sub(usize::try_from(bytes).unwrap_or(usize::MAX));
        self.messages = self.messages.saturating_sub(messages as usize);
        self.drain(send);
    }

    fn drain(&mut self, send: &mut Out<'_>) {
        loop {
            let room = self.room();
            let (m, announced) = match self.held.pop_front() {
                Some((m, a)) if windowed(&m) && !room => return self.held.push_front((m, a)),
                Some(m) => m,
                None => return,
            };
            if announced {
                self.announced -= 1;
            } else if !matches!(m, ToBrowser::WsSend { .. }) {
                self.opaque -= 1;
            }
            match m {
                ToBrowser::PostMessage { page, doc, target, target_origin, data, ports } => {
                    let data = self.split(page, doc, data, send);
                    if announced {
                        send(ToBrowser::MessageBody { page, doc, data });
                    } else {
                        send(ToBrowser::PostMessage { page, doc, target, target_origin, data, ports });
                    }
                }
                ToBrowser::PortMessage { page, doc, port, data, ports } => {
                    let data = self.split(page, doc, data, send);
                    if announced {
                        send(ToBrowser::MessageBody { page, doc, data });
                    } else {
                        send(ToBrowser::PortMessage { page, doc, port, data, ports });
                    }
                }
                ToBrowser::Broadcast { page, doc, ctx, op: BroadcastOp::Post { channel, data } } => {
                    let data = self.split(page, doc, data, send);
                    if announced {
                        send(ToBrowser::MessageBody { page, doc, data });
                    } else {
                        send(ToBrowser::Broadcast { page, doc, ctx, op: BroadcastOp::Post { channel, data } });
                    }
                }
                ToBrowser::SharedWorker { page, doc, id, url, name, module, credentials, port, peer, csp_src, source: Some(data) } => {
                    let source = Some(self.split(page, doc, data, send));
                    send(ToBrowser::SharedWorker { page, doc, id, url, name, module, credentials, port, peer, csp_src, source });
                }
                ToBrowser::WsSend { page, doc, socket, binary, data } => {
                    self.bytes += data.0.len() + limits::MESSAGE_COST;
                    self.messages += 1;
                    send(ToBrowser::WsSend { page, doc, socket, binary, data });
                }
                m => send(m),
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

/// El mensaje sin sus datos, para anunciarlo; `None` si no se puede anunciar.
fn header(m: &ToBrowser) -> Option<ToBrowser> {
    let empty = || Bytes(Vec::new());
    match m {
        ToBrowser::PostMessage { page, doc, target, target_origin, ports, .. } if ports.is_empty() => Some(ToBrowser::PostMessage {
            page: *page,
            doc: *doc,
            target: target.clone(),
            target_origin: target_origin.clone(),
            data: empty(),
            ports: Vec::new(),
        }),
        ToBrowser::PortMessage { page, doc, port, ports, .. } if ports.is_empty() => {
            Some(ToBrowser::PortMessage { page: *page, doc: *doc, port: *port, data: empty(), ports: Vec::new() })
        }
        ToBrowser::Broadcast { page, doc, ctx, op: BroadcastOp::Post { channel, .. } } => {
            Some(ToBrowser::Broadcast { page: *page, doc: *doc, ctx: *ctx, op: BroadcastOp::Post { channel: *channel, data: empty() } })
        }
        _ => None,
    }
}

fn windowed(m: &ToBrowser) -> bool {
    matches!(
        m,
        ToBrowser::PostMessage { .. }
            | ToBrowser::PortMessage { .. }
            | ToBrowser::Broadcast { op: BroadcastOp::Post { .. }, .. }
            | ToBrowser::WsSend { .. }
            | ToBrowser::SharedWorker { source: Some(_), .. }
    )
}

/// Lo que no debe llegar antes que un mensaje mandado antes: lo que cambia o cierra ventanas,
/// puertos o documentos (un documento que se fuera antes dejaria sus mensajes sin origen).
fn keeps_order(m: &ToBrowser) -> bool {
    use ToBrowser as B;
    matches!(
        m,
        B::PortClose { .. }
            | B::WsClose { .. }
            | B::WsAbort { .. }
            // Una conexion sin script no adelanta a la que lo lleva y crea el worker.
            | B::SharedWorker { .. }
            | B::Window { .. }
            | B::Navigate { .. }
            | B::NavigateFrame { .. }
            | B::MetaPolicy { .. }
            | B::FrameNavigate { .. }
            | B::FrameDetach { .. }
            // Detras de la carga que se pidio antes del cambio, que se rige por el de entonces.
            | B::FrameSandbox { .. }
            | B::Reload { .. }
            | B::HistoryGo { .. }
            | B::BeforeUnloadReply { .. }
            // Un canal que se cierra o un worker que termina, despues de lo que mandaron. Los
            // acuses (`Delivered`) no esperan: quien los recibe puede estar esperando a ese.
            | B::Broadcast { op: BroadcastOp::Close { .. }, .. }
            | B::CoordGone { .. }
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
                ToBrowser::MessageBody { data, .. } => ("datos", data.0.len()),
                ToBrowser::BodyLater {} => ("anuncio", 0),
                ToBrowser::PortClose { .. } => ("cierre", 0),
                ToBrowser::Broadcast { op: BroadcastOp::Post { data, .. }, .. } => ("difusion", data.0.len()),
                ToBrowser::Broadcast { op: BroadcastOp::Close { .. }, .. } => ("cierra canal", 0),
                ToBrowser::Broadcast { op: BroadcastOp::Delivered { .. }, .. } => ("acuse", 0),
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
        assert_eq!(sent.len(), limits::MESSAGE_WINDOW_COUNT + 5, "la ventana, los dos anuncios y el pong, que no espera");
        assert_eq!(kinds(&sent[limits::MESSAGE_WINDOW_COUNT..]), [("anuncio", 0), ("post", 0), ("anuncio", 0), ("post", 0), ("pong", 0)]);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((1 + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("datos", 1)]);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((1 + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("datos", 1), ("cierre", 0)], "el cierre del puerto, tras su ultimo mensaje");
    }

    fn broadcast(op: BroadcastOp) -> ToBrowser {
        ToBrowser::Broadcast { page: 1, doc: 2, ctx: 0, op }
    }

    #[test]
    fn los_envios_de_broadcast_channel_usan_la_ventana_y_el_acuse_no_espera() {
        let (mut o, mut sent) = (Outbox::default(), Vec::new());
        let mut send = |m| sent.push(m);
        let big = limits::MESSAGE_WINDOW_BYTES + 3;
        let post = |len| broadcast(BroadcastOp::Post { channel: 1, data: Bytes(vec![7; len]) });
        o.push(post(big), &mut send);
        o.push(post(1), &mut send);
        o.push(broadcast(BroadcastOp::Close { channel: 1 }), &mut send);
        o.push(broadcast(BroadcastOp::Delivered { bytes: 5 }), &mut send);
        let parts = limits::MESSAGE_WINDOW_BYTES / limits::MAX_MESSAGE + 1;
        let kinds_sent = kinds(&sent);
        assert_eq!(kinds_sent.len(), parts + 4, "{kinds_sent:?}");
        assert_eq!(kinds_sent[parts..], [("difusion", 0), ("anuncio", 0), ("difusion", 0), ("acuse", 0)]);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((big + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("datos", 1), ("cierra canal", 0)], "el canal se cierra tras su ultimo mensaje");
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
        expected.extend([("trozo", 3), ("post", 0), ("anuncio", 0), ("post", 0)]);
        assert_eq!(kinds(&sent), expected);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit((big + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("datos", 1)]);
    }

    #[test]
    fn los_envios_de_websocket_usan_la_ventana_y_el_cierre_va_detras() {
        let (mut o, mut sent) = (Outbox::default(), Vec::new());
        let mut send = |m| sent.push(m);
        for _ in 0..limits::MESSAGE_WINDOW_COUNT + 2 {
            o.push(ToBrowser::WsSend { page: 1, doc: 2, socket: 3, binary: false, data: Bytes(vec![7]) }, &mut send);
        }
        o.push(ToBrowser::WsClose { page: 1, doc: 2, socket: 3, code: None, reason: String::new() }, &mut send);
        assert_eq!(sent.len(), limits::MESSAGE_WINDOW_COUNT);
        sent.clear();
        let mut send = |m| sent.push(m);
        o.credit(2 * (1 + limits::MESSAGE_COST) as u64, 2, &mut send);
        assert!(matches!(sent[..], [ToBrowser::WsSend { .. }, ToBrowser::WsSend { .. }, ToBrowser::WsClose { .. }]), "{}", sent.len());
    }

    /// Lo que transfiere puertos no se anuncia, ni nada tras el: el navegador debe decidir los
    /// destinos en el orden en que se mandaron.
    #[test]
    fn tras_lo_que_no_se_puede_anunciar_no_se_anuncia_nada() {
        let (mut o, mut sent) = (Outbox::default(), Vec::new());
        let mut send = |m| sent.push(m);
        o.push(post(limits::MESSAGE_WINDOW_BYTES), &mut send);
        let mut with_port = post(1);
        if let ToBrowser::PostMessage { ports, .. } = &mut with_port {
            ports.push((1, 2));
        }
        sent.clear();
        let mut send = |m| sent.push(m);
        o.push(with_port, &mut send);
        o.push(post(1), &mut send);
        assert_eq!(kinds(&sent), [], "nada sale todavia");
        let mut send = |m| sent.push(m);
        o.credit((limits::MESSAGE_WINDOW_BYTES + limits::MESSAGE_COST) as u64, 1, &mut send);
        assert_eq!(kinds(&sent), [("post", 1), ("post", 1)]);
    }
}
