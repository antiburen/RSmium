//! `MediaSource` en un worker dedicado: el `MediaSourceHandle` que la ventana pone en
//! `srcObject`, y lo que va de un lado a otro.
//!
//! El `MediaSource` y sus `SourceBuffer` viven enteros en el worker. La ventana solo conoce el
//! numero del handle: entrega al reproductor las mismas [`MseRequest`] y guarda duracion y tramos
//! para `buffered` y `seekable`. El numero lleva el del worker en la mitad alta: lo que llega de
//! un worker con un numero que no es suyo se descarta.

use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::host::{MediaRanges, MseRequest};
use crate::obj::ObjData;
use crate::page::RemoteMedia;
use crate::worker::{self, MediaDown, MediaUp};
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};

/// Handles que puede dar un worker y guardar una pagina.
const MAX_HANDLES: usize = 1 << 10;

struct HandleData {
    id: u64,
    /// Ya se transfirio: no vale para otra vez.
    detached: bool,
}

fn data<R>(cx: &Cx, rt: &Runtime, v: Value, f: impl FnOnce(&mut HandleData) -> R) -> Option<R> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<HandleData>).map(f)
}

fn new_handle(cx: &Cx, rt: &mut Runtime, id: u64) -> Res<Value> {
    let c = cx.c().get("MediaSourceHandle");
    cx.new_obj(rt, c, ObjData::area_new(HandleData { id, detached: false }))
}

fn refused(cx: &Cx, rt: &mut Runtime) -> Value {
    dom_err(cx, rt, "DataCloneError", "The MediaSourceHandle could not be transferred: it is detached or does not belong here.")
}

/// El numero del handle `v`, si lo es.
pub(crate) fn handle_id(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    data(cx, rt, v, |h| h.id)
}

/// Enganche del clonado: `v` es un `MediaSourceHandle`.
pub fn is_handle(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    handle_id(cx, rt, v).is_some()
}

/// Enganche del clonado: separa el handle para transferirlo. Solo sale de su worker, y una vez.
pub fn export(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    match data(cx, rt, v, |h| (h.id, std::mem::replace(&mut h.detached, true))) {
        Some((id, false)) if worker::is_worker(cx) => Ok(id),
        _ => Err(refused(cx, rt)),
    }
}

/// Enganche del clonado: el handle llega. A un worker solo vuelve el suyo.
pub fn import(cx: &Cx, rt: &mut Runtime, id: u64) -> Res<Value> {
    if worker::is_worker(cx) {
        if (id >> 32) as u32 != worker::own_worker_id(cx) {
            return Err(refused(cx, rt));
        }
    } else {
        let full = {
            let p = cx.page.borrow();
            p.media_handles.len() >= MAX_HANDLES && !p.media_handles.contains_key(&id)
        };
        if full {
            return Err(refused(cx, rt));
        }
        cx.page.borrow_mut().media_handles.entry(id).or_default();
    }
    new_handle(cx, rt, id)
}

/// `MediaSource.handle` (en un worker): siempre el mismo objeto.
pub(crate) fn handle_of_source(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64) -> Res<Value> {
    let h = cx.slot_get(rt, ms, "handle")?;
    if h.is_object() {
        return Ok(h);
    }
    let n = cx.page.borrow().handle_sources.len();
    if n >= MAX_HANDLES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Failed to read the 'handle' property from 'MediaSource': Too many handles."));
    }
    let id = (u64::from(worker::own_worker_id(cx)) << 32) | (n as u64 + 1);
    let h = new_handle(cx, rt, id)?;
    let root = rt.root(ms);
    cx.page.borrow_mut().handle_sources.insert(id, root);
    crate::mse::set_handle(cx, d, id);
    cx.slot_set(rt, ms, "handle", h)?;
    Ok(h)
}

/// La ventana no tiene `MediaSource.prototype.handle`.
pub fn hide_in_window(cx: &Cx, rt: &mut Runtime) {
    let c = cx.c().get("MediaSource");
    let proto = rt.class_prototype(c);
    let _ = rt.delete_property(proto, "handle");
}

/// En un worker: lo que el `MediaSource` del handle `id` manda a su elemento.
pub(crate) fn send(cx: &Cx, id: u64, r: MseRequest) {
    let bytes = match &r {
        MseRequest::Samples { samples, data, .. } => data.len() + samples.len() * 40,
        MseRequest::Tracks(t) => t.iter().map(|t| t.config.len() + 64).sum(),
        _ => 64,
    };
    worker::media_up(cx, MediaUp::Request(id, r), bytes);
}

pub(crate) fn send_live(cx: &Cx, id: u64, live: Option<(f64, f64)>) {
    worker::media_up(cx, MediaUp::Live(id, live), 64);
}

/// En un worker: lo que dice la ventana.
pub fn down(cx: &Cx, rt: &mut Runtime, m: MediaDown) -> Res<()> {
    let (MediaDown::Attach(id) | MediaDown::Detach(id) | MediaDown::Time(id, _)) = m;
    let Some(ms) = cx.page.borrow().handle_sources.get(&id).map(|r| r.get(rt)) else { return Ok(()) };
    match m {
        MediaDown::Attach(_) => crate::mse::attach_handle(cx, rt, ms, true),
        MediaDown::Detach(_) => crate::mse::attach_handle(cx, rt, ms, false),
        MediaDown::Time(_, t) => {
            if let Some(d) = cx.obj_data(rt, ms) {
                crate::mse::set_time(cx, d, t);
            }
        }
    }
    Ok(())
}

// ---- lado de la ventana ----

/// Enganche: lo que manda el worker `from`.
pub fn up(cx: &Cx, from: u32, m: MediaUp) {
    let (MediaUp::Request(id, _) | MediaUp::Live(id, _)) = m;
    if (id >> 32) as u32 != from {
        return;
    }
    let node = {
        let mut p = cx.page.borrow_mut();
        let Some(known) = p.media_handles.get_mut(&id) else { return };
        match &m {
            MediaUp::Request(_, MseRequest::Duration(d)) => known.duration = Some(*d),
            MediaUp::Request(_, MseRequest::Buffered(b)) => known.buffered = b.clone(),
            MediaUp::Live(_, live) => known.live = *live,
            MediaUp::Request(..) => {}
        }
        known.node
    };
    if let (Some(n), MediaUp::Request(_, r)) = (node, m) {
        cx.with_host(|h, d| h.media_source(d, n, r));
    }
}

/// Enganche: el worker `from` ya no esta. Sus elementos se quedan sin datos y el reproductor
/// suelta lo que guardaba.
pub fn gone(cx: &Cx, from: u32) {
    let nodes: Vec<NodeId> = {
        let mut p = cx.page.borrow_mut();
        let theirs = p.media_handles.iter_mut().filter(|(id, _)| (**id >> 32) as u32 == from);
        theirs
            .filter_map(|(_, m)| {
                let node = m.node.take();
                *m = RemoteMedia { used: true, ..Default::default() };
                node
            })
            .collect()
    };
    for n in nodes {
        cx.with_host(|h, d| h.media_source(d, n, MseRequest::Gone));
    }
}

/// El handle que tiene adjunto `node`, si tiene.
fn attached_to(cx: &Cx, rt: &mut Runtime, node: NodeId) -> Option<u64> {
    let w = cx.wrap(rt, node).ok()?;
    cx.slot_get(rt, w, "remoteMedia").ok()?.as_number().map(|n| n as u64)
}

/// El motor eligio el `srcObject` de `node`: se adjunta. `false` si el handle ya se uso o su
/// worker no esta.
pub fn attach(cx: &Cx, rt: &mut Runtime, id: u64, node: NodeId) -> bool {
    if cx.page.borrow().media_handles.get(&id).is_none_or(|m| m.used) || !worker::media_down(cx, id, MediaDown::Attach(id)) {
        return false;
    }
    if let Some(m) = cx.page.borrow_mut().media_handles.get_mut(&id) {
        (m.used, m.node) = (true, Some(node));
    }
    if let Ok(w) = cx.wrap(rt, node) {
        let _ = cx.slot_set(rt, w, "remoteMedia", Value::number(id as f64));
    }
    true
}

/// `node` deja de usar el `MediaSource` de un worker, si usaba uno.
pub fn detach(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    let Some(id) = attached_to(cx, rt, node) else { return };
    if let Ok(w) = cx.wrap(rt, node) {
        let _ = cx.slot_set(rt, w, "remoteMedia", Value::UNDEFINED);
    }
    let was = cx.page.borrow_mut().media_handles.get_mut(&id).and_then(|m| {
        let node = m.node.take();
        *m = RemoteMedia { used: true, ..Default::default() };
        node
    });
    if was.is_some() {
        worker::media_down(cx, id, MediaDown::Detach(id));
    }
}

/// El elemento avanzo o salta: su worker necesita el instante para saber que puede expulsar.
pub fn tick(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    if cx.page.borrow().media_handles.is_empty() {
        return;
    }
    let Some(id) = attached_to(cx, rt, node) else { return };
    if let Some(s) = cx.with_host(|h, d| h.media_state(d, node)) {
        worker::media_down(cx, id, MediaDown::Time(id, s.current_time));
    }
}

/// `buffered` o `seekable` de un elemento con el `MediaSource` de un worker, si lo tiene.
pub(crate) fn element_ranges(cx: &Cx, rt: &mut Runtime, node: NodeId, kind: MediaRanges) -> Option<Vec<(f64, f64)>> {
    if cx.page.borrow().media_handles.is_empty() {
        return None;
    }
    let id = attached_to(cx, rt, node)?;
    let p = cx.page.borrow();
    let m = p.media_handles.get(&id)?;
    match kind {
        MediaRanges::Buffered => Some(m.buffered.clone()),
        MediaRanges::Played => None,
        MediaRanges::Seekable => Some(match m.duration {
            Some(d) => crate::mse::seekable(d, m.live, &m.buffered),
            None => Vec::new(),
        }),
    }
}
