//! Picture in Picture: `requestPictureInPicture`, `exitPictureInPicture`,
//! `pictureInPictureElement`, `PictureInPictureWindow` y sus eventos. La ventana flotante es del
//! navegador (una para todo el navegador); aqui estan las reglas de la especificacion y lo que la
//! pagina ve. El integrador recibe la peticion ([`Host::picture_in_picture`]) y contesta con
//! [`notice`].

use crate::areas::PictureInPicture;
use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::element::this_element;
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::host::PipNotice;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use std::rc::Rc;

/// Peticiones sin contestar de una pagina, como mucho.
const MAX_WAITING: usize = 64;

/// Lo que guarda un `PictureInPictureWindow`: que ventana es. Cerrada, mide cero.
struct WindowData(u32);

fn this_video(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_element(cx, rt, call)?;
    if cx.doc().element(n).is_some_and(|e| e.is_html("video")) { Ok(n) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

fn disabled(cx: &Cx, n: NodeId) -> bool {
    cx.doc().element(n).is_some_and(|e| e.attr("disablepictureinpicture").is_some())
}

fn reject(cx: &Cx, rt: &mut Runtime, promise: Value, name: &str, message: &str) -> Res<()> {
    let e = dom_err(cx, rt, name, message);
    rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))
}

/// Por que `requestPictureInPicture` no puede seguir, si algo lo impide.
fn refusal(cx: &Cx, n: NodeId) -> Option<(&'static str, &'static str)> {
    if !cx.host().picture_in_picture_allowed() {
        return Some(("SecurityError", "Access to the feature \"picture-in-picture\" is disallowed by permissions policy."));
    }
    if disabled(cx, n) {
        return Some(("InvalidStateError", "\"disablePictureInPicture\" attribute is present."));
    }
    let state = cx.with_host(|h, d| h.media_state(d, n)).unwrap_or_default();
    if state.ready == 0 {
        return Some(("InvalidStateError", "Metadata for the video element are not loaded yet."));
    }
    if state.width == 0 || state.height == 0 {
        return Some(("InvalidStateError", "The video element has no video track."));
    }
    let another = cx.page.borrow().media.pip.is_some();
    if !another && !crate::page::transient_activation(cx) {
        return Some(("NotAllowedError", "Must be handling a user gesture if there isn't already an element in Picture-in-Picture."));
    }
    None
}

fn request(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_video(cx, rt, call)?;
    let p = rt.create_promise();
    let held = cx.page.borrow().media.pip.as_ref().filter(|s| s.node == n).map(|s| s.window.get(rt));
    if let Some(window) = held {
        rt.fulfill_promise(p, window).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    if let Some((name, message)) = refusal(cx, n) {
        reject(cx, rt, p, name, message)?;
        return Ok(p);
    }
    let root = rt.root(p);
    let ask = {
        let mut page = cx.page.borrow_mut();
        if page.media.pip_asked.len() >= MAX_WAITING {
            drop(page);
            reject(cx, rt, p, "QuotaExceededError", "Too many Picture-in-Picture requests are waiting.")?;
            return Ok(p);
        }
        let first = !page.media.pip_asked.iter().any(|a| a.0 == n);
        page.media.pip_asked.push((n, Some(root)));
        first
    };
    // Como pide la especificacion, el gesto queda gastado.
    crate::page::consume_activation(cx);
    if ask {
        cx.with_host(|h, d| h.picture_in_picture(d, n, true));
    }
    Ok(p)
}

fn exit(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = rsm_webapi_core::document::this_doc(cx, rt, call)?;
    let p = rt.create_promise();
    let node = cx.page.borrow().media.pip.as_ref().map(|s| s.node);
    let Some(n) = node.filter(|_| doc == cx.doc().root()) else {
        reject(cx, rt, p, "InvalidStateError", "There is no Picture-in-Picture element in this document.")?;
        return Ok(p);
    };
    let root = rt.root(p);
    let ask = {
        let mut page = cx.page.borrow_mut();
        let first = page.media.pip_exits.is_empty();
        if page.media.pip_exits.len() < MAX_WAITING {
            page.media.pip_exits.push(root);
        }
        first
    };
    if ask {
        cx.with_host(|h, d| h.picture_in_picture(d, n, false));
    }
    Ok(p)
}

/// El elemento en la ventana cambio: el estilo (`:picture-in-picture`) tiene que saberlo.
fn publish(cx: &Cx) {
    let n = cx.page.borrow().media.pip.as_ref().map(|s| s.node);
    cx.with_host(|h, d| h.picture_in_picture_element(d, n));
}

/// `pictureInPictureElement` de `root` (el documento o un arbol de sombra): el video, o el
/// anfitrion del arbol de sombra que lo contiene, que se ve desde `root`. Como en Chrome, un
/// elemento fuera del documento (y de todo arbol de sombra) es del documento.
fn element_in(cx: &Cx, root: NodeId) -> Option<NodeId> {
    let mut n = cx.page.borrow().media.pip.as_ref().map(|s| s.node)?;
    let d = cx.doc();
    // Un arbol de sombra cuyo anfitrion no esta en el documento no tiene ninguno.
    if d.is_shadow_root(root) && !d.is_connected(root) {
        return None;
    }
    loop {
        let top = d.root_of(n);
        let scope = if d.is_shadow_root(top) { top } else { d.root() };
        if scope == root {
            return Some(n);
        }
        if !d.is_shadow_root(scope) {
            return None;
        }
        n = d.shadow_host(scope)?;
    }
}

fn element_getter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = rsm_webapi_core::document::this_doc(cx, rt, call)?;
    let n = if doc == cx.doc().root() { element_in(cx, doc) } else { None };
    cx.wrap_opt(rt, n)
}

/// Encola `name` en el video, con su ventana.
fn fire(cx: &Cx, rt: &mut Runtime, n: NodeId, name: &'static str, window: &Rooted) -> Res<()> {
    let w = cx.wrap(rt, n)?;
    let target = rt.root(w);
    let window = window.get(rt);
    let (ev, data) = events::new_event(cx, rt, "PictureInPictureEvent", name, true, false)?;
    events::with_event(cx, data, |e| e.trusted = true);
    cx.slot_set(rt, ev, "pictureInPictureWindow", window)?;
    let at = target.get(rt);
    if let Some(node) = cx.node_of(rt, at) {
        events::dispatch(cx, rt, Tgt::Node(node), at, ev, data)?;
    }
    Ok(())
}

/// El video deja de estar en la ventana: su evento, y lo que esperaba salir.
fn leave(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let (left, exits) = {
        let mut page = cx.page.borrow_mut();
        (page.media.pip.take(), std::mem::take(&mut page.media.pip_exits))
    };
    if let Some(s) = left {
        publish(cx);
        fire(cx, rt, s.node, "leavepictureinpicture", &s.window)?;
    }
    for p in exits {
        let v = p.get(rt);
        rt.fulfill_promise(v, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Lo que esperaba la ventana para `n`; `None`, el menu contextual.
fn asked(cx: &Cx, n: NodeId) -> Vec<Option<Rooted>> {
    let mut page = cx.page.borrow_mut();
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut page.media.pip_asked).into_iter().partition(|a| a.0 == n);
    page.media.pip_asked = rest;
    mine.into_iter().map(|a| a.1).collect()
}

fn entered(cx: &Cx, rt: &mut Runtime, n: NodeId, size: (u32, u32)) -> Res<()> {
    let promises = asked(cx, n);
    // Sin nadie que lo espere, o con el atributo puesto entretanto, la ventana se devuelve.
    let refused = disabled(cx, n);
    if promises.is_empty() || refused {
        for p in promises.into_iter().flatten() {
            let v = p.get(rt);
            reject(cx, rt, v, "InvalidStateError", "\"disablePictureInPicture\" attribute is present.")?;
        }
        cx.with_host(|h, d| h.picture_in_picture(d, n, false));
        return Ok(());
    }
    // El que habia en este documento sale antes de que entre el nuevo.
    leave(cx, rt)?;
    let serial = {
        let mut page = cx.page.borrow_mut();
        page.media.next = page.media.next.wrapping_add(1).max(1);
        page.media.next
    };
    let class = cx.c().get("PictureInPictureWindow");
    let window = cx.new_obj(rt, class, ObjData::area_new(WindowData(serial)))?;
    let root = rt.root(window);
    let held = rt.root(window);
    cx.page.borrow_mut().media.pip = Some(PictureInPicture { node: n, window: held, serial, size });
    publish(cx);
    fire(cx, rt, n, "enterpictureinpicture", &root)?;
    for p in promises.into_iter().flatten() {
        let v = p.get(rt);
        let window = root.get(rt);
        rt.fulfill_promise(v, window).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// «Imagen en imagen» del menu contextual de `n`: entra o sale. El gesto es del usuario sobre
/// el navegador, asi que no hace falta la activacion de la pagina.
#[doc(hidden)] // interno de rsm-webapi
pub fn from_menu(cx: &Cx, n: NodeId) {
    let held = cx.page.borrow().media.pip.as_ref().map(|s| s.node);
    if held == Some(n) {
        cx.with_host(|h, d| h.picture_in_picture(d, n, false));
    } else if !disabled(cx, n) {
        cx.page.borrow_mut().media.pip_asked.push((n, None));
        cx.with_host(|h, d| h.picture_in_picture(d, n, true));
    }
}

/// Lo que cuenta el integrador sobre la ventana del video `n`.
#[doc(hidden)] // interno de rsm-webapi
pub fn notice(cx: &Cx, rt: &mut Runtime, n: NodeId, what: PipNotice) -> Res<()> {
    match what {
        PipNotice::Entered { width, height } => entered(cx, rt, n, (width, height)),
        PipNotice::Refused => {
            for p in asked(cx, n).into_iter().flatten() {
                let v = p.get(rt);
                reject(cx, rt, v, "NotSupportedError", "Picture-in-Picture is not available.")?;
            }
            Ok(())
        }
        PipNotice::Resized { width, height } => {
            let window = {
                let mut page = cx.page.borrow_mut();
                let s = page.media.pip.as_mut().filter(|s| s.node == n && s.size != (width, height));
                s.map(|s| {
                    s.size = (width, height);
                    s.window.get(rt)
                })
            };
            let Some(window) = window else { return Ok(()) };
            let target = events::target_of(cx, rt, window)?;
            let (ev, data) = events::new_event(cx, rt, "Event", "resize", false, false)?;
            events::with_event(cx, data, |e| e.trusted = true);
            events::dispatch(cx, rt, target, window, ev, data)?;
            Ok(())
        }
        PipNotice::Left => {
            if cx.page.borrow().media.pip.as_ref().is_some_and(|s| s.node == n) {
                leave(cx, rt)?;
            }
            Ok(())
        }
    }
}

/// Miembros de `HTMLVideoElement`.
#[doc(hidden)] // interno de rsm-webapi
pub fn video(c: Cls) -> Cls {
    let c = c.method("requestPictureInPicture", 0, request).accessor(
        "disablePictureInPicture",
        |cx, rt, call| {
            let n = this_video(cx, rt, call)?;
            Ok(Value::boolean(disabled(cx, n)))
        },
        |cx, rt, call| {
            let n = this_video(cx, rt, call)?;
            if rt.to_boolean(call.arg(0)) {
                rsm_webapi_core::domcore::set_attribute(cx, rt, n, None, None, "disablepictureinpicture", "")?;
            } else {
                rsm_webapi_core::domcore::remove_attribute(cx, rt, n, None, "disablepictureinpicture")?;
            }
            UNDEF
        },
    );
    events::handler_props(c, &["enterpictureinpicture", "leavepictureinpicture"])
}

/// Miembros de `ShadowRoot`.
#[doc(hidden)] // interno de rsm-webapi
pub fn shadow_root(c: Cls) -> Cls {
    c.getter("pictureInPictureElement", |cx, rt, call| {
        let root = cx.node_of(rt, call.this).filter(|&r| cx.doc().is_shadow_root(r));
        let Some(root) = root else { return Err(cx.type_error(rt, "Illegal invocation")) };
        let n = element_in(cx, root);
        cx.wrap_opt(rt, n)
    })
}

/// Miembros de `Document`.
#[doc(hidden)] // interno de rsm-webapi
pub fn document(c: Cls) -> Cls {
    c.method("exitPictureInPicture", 0, exit).getter("pictureInPictureElement", element_getter).getter("pictureInPictureEnabled", |cx, rt, call| {
        let doc = rsm_webapi_core::document::this_doc(cx, rt, call)?;
        Ok(Value::boolean(doc == cx.doc().root() && cx.host().picture_in_picture_allowed()))
    })
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    fn size(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u32, u32)> {
        let d = cx.obj_data(rt, call.this);
        let Some(serial) = d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<WindowData>).map(|w| w.0)) else {
            return Err(cx.type_error(rt, "Illegal invocation"));
        };
        Ok(cx.page.borrow().media.pip.as_ref().filter(|s| s.serial == serial).map_or((0, 0), |s| s.size))
    }
    let c = Cls::new(cx, "PictureInPictureWindow")
        .parent(reg.get("EventTarget"))
        .getter("width", |cx, rt, call| num(f64::from(size(cx, rt, call)?.0)))
        .getter("height", |cx, rt, call| num(f64::from(size(cx, rt, call)?.1)));
    events::handler_props(c, &["resize"]).obj(rt, reg);
    Ok(())
}
