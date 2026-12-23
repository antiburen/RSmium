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

struct HandleData {
    id: u64,
    /// Ya se transfirio: no vale para otra vez.
    detached: bool,
    /// Ya se adjunto a un elemento: no vale para otro.
    used: bool,
    /// Se puso en `srcObject`: ya no sale de aqui, aunque luego se quite.
    assigned: bool,
}

fn data<R>(cx: &Cx, rt: &Runtime, v: Value, f: impl FnOnce(&mut HandleData) -> R) -> Option<R> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<HandleData>).map(f)
}

fn new_handle(cx: &Cx, rt: &mut Runtime, id: u64) -> Res<Value> {
    let c = cx.c().get("MediaSourceHandle");
    cx.new_obj(rt, c, ObjData::area_new(HandleData { id, detached: false, used: false, assigned: false }))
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

/// `srcObject` recibio este handle.
pub(crate) fn assign(cx: &Cx, rt: &Runtime, v: Value) {
    data(cx, rt, v, |h| h.assigned = true);
}

/// Enganche del clonado: separa el handle para transferirlo, una vez y mientras no se haya puesto
/// en `srcObject`.
///
/// El `MediaSource` se sujeta desde aqui, no antes: mientras el handle no sale, el y su objeto
/// se sostienen el uno al otro y el recolector se los lleva juntos.
pub fn export(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    let Some(Some(id)) = data(cx, rt, v, |h| (!h.detached && !h.assigned).then(|| (h.detached = true, h.id).1)) else {
        return Err(refused(cx, rt));
    };
    let ms = cx.slot_get(rt, v, "source")?;
    if ms.is_object() {
        let root = rt.root(ms);
        cx.page.borrow_mut().handle_sources.insert(id, root);
    }
    Ok(id)
}

/// Enganche del clonado: el handle llega. No se anota nada hasta que se adjunta, que solo puede
/// hacerse en la ventana.
pub fn import(cx: &Cx, rt: &mut Runtime, id: u64) -> Res<Value> {
    new_handle(cx, rt, id)
}

/// Enganche del recolector: el numero del handle que se recoge sin haberse adjuntado. Su worker
/// ya puede soltar el `MediaSource`.
pub fn dropped(o: &ObjData) -> Option<u64> {
    o.area::<HandleData>().filter(|h| !h.used && !h.detached).map(|h| h.id)
}

/// `MediaSource.handle` (en un worker): siempre el mismo objeto.
pub(crate) fn handle_of_source(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64) -> Res<Value> {
    let h = cx.slot_get(rt, ms, "handle")?;
    if h.is_object() {
        return Ok(h);
    }
    // El numero no se repite en toda la vida del worker.
    let n = {
        let mut p = cx.page.borrow_mut();
        p.handle_seq = p.handle_seq.wrapping_add(1);
        p.handle_seq
    };
    let id = (u64::from(worker::own_worker_id(cx)) << 32) | u64::from(n);
    let h = new_handle(cx, rt, id)?;
    cx.slot_set(rt, h, "source", ms)?;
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
    let bytes = crate::pace::cost(&r).map_or(64, |c| c.1);
    worker::media_up(cx, MediaUp::Request(id, r), bytes);
}

pub(crate) fn send_live(cx: &Cx, id: u64, live: Option<(f64, f64)>) {
    worker::media_up(cx, MediaUp::Live(id, live), 64);
}

/// En un worker: lo que dice la ventana. Un handle vale una sola vez: al soltarse su elemento
/// (o si la ventana lo pierde sin adjuntarlo) el `MediaSource` deja de sujetarse.
pub fn down(cx: &Cx, rt: &mut Runtime, m: MediaDown) -> Res<()> {
    let (MediaDown::Attach(id) | MediaDown::Detach(id) | MediaDown::Drop(id) | MediaDown::Time(id, _)) = m;
    let Some(ms) = cx.page.borrow().handle_sources.get(&id).map(|r| r.get(rt)) else { return Ok(()) };
    match m {
        MediaDown::Attach(_) => crate::mse::attach_handle(cx, rt, ms, true),
        MediaDown::Detach(_) => {
            crate::mse::attach_handle(cx, rt, ms, false);
            cx.page.borrow_mut().handle_sources.remove(&id);
        }
        MediaDown::Drop(_) => {
            cx.page.borrow_mut().handle_sources.remove(&id);
        }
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
    if let MediaUp::Request(_, r) = m {
        cx.with_host(|h, d| h.media_source(d, node, r));
    }
}

/// Enganche: el worker `from` ya no esta. Sus elementos se quedan sin datos y el reproductor
/// suelta lo que guardaba.
pub fn gone(cx: &Cx, from: u32) {
    let nodes: Vec<NodeId> = {
        let mut p = cx.page.borrow_mut();
        let mut nodes = Vec::new();
        p.media_handles.retain(|id, m| {
            let theirs = (*id >> 32) as u32 == from;
            if theirs {
                nodes.push(m.node);
            }
            !theirs
        });
        nodes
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
    let Ok(w) = cx.wrap(rt, node) else { return false };
    let Ok(object) = cx.slot_get(rt, w, "srcObject") else { return false };
    if data(cx, rt, object, |h| h.id == id && !h.used && !h.detached) != Some(true) || !worker::media_down(cx, id, MediaDown::Attach(id)) {
        return false;
    }
    data(cx, rt, object, |h| h.used = true);
    let mut p = cx.page.borrow_mut();
    p.remote_media = true;
    p.media_handles.insert(id, RemoteMedia { node, duration: None, buffered: Vec::new(), live: None });
    drop(p);
    let _ = cx.slot_set(rt, w, "remoteMedia", Value::number(id as f64));
    true
}

/// `node` deja de usar el `MediaSource` de un worker, si usaba uno.
pub fn detach(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    if !cx.page.borrow().remote_media {
        return;
    }
    let Some(id) = attached_to(cx, rt, node) else { return };
    if let Ok(w) = cx.wrap(rt, node) {
        let _ = cx.slot_set(rt, w, "remoteMedia", Value::UNDEFINED);
    }
    let was = cx.page.borrow_mut().media_handles.remove(&id);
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
    if !cx.page.borrow().remote_media {
        return None;
    }
    let id = attached_to(cx, rt, node)?;
    let p = cx.page.borrow();
    // Sin entrada, su worker ya no esta: no queda ningun tramo.
    let m = p.media_handles.get(&id);
    match kind {
        MediaRanges::Buffered => Some(m.map_or_else(Vec::new, |m| m.buffered.clone())),
        MediaRanges::Played => None,
        MediaRanges::Seekable => Some(match m.and_then(|m| m.duration.map(|d| (d, m))) {
            Some((d, m)) => crate::mse::seekable(d, m.live, &m.buffered),
            None => Vec::new(),
        }),
    }
}
