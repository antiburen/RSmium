//! Ventanas de otros marcos: `parent`, `top`, `contentWindow` y `postMessage` entre ellas.
//!
//! Cada documento cargado tiene su propio `Runtime`, tambien cuando dos marcos son del mismo
//! origen y comparten proceso. Por eso otra ventana se ve como la veria un documento de otro
//! origen: un objeto con `postMessage`, `location` (solo para navegarla), `parent`, `top`,
//! `frames`, `closed`, `focus`, `blur` y `close`; leer o escribir cualquier otra cosa lanza
//! `SecurityError`. La excepcion es el documento inicial en blanco de un marco, que vive en el
//! runtime de quien lo contiene (ver `blank.rs`).
//!
//! El mensaje viaja serializado con el formato de los workers (ver `message.rs`) por el
//! integrador, y es el navegador quien pone el origen del remitente y decide a quien llega:
//! este crate no puede elegir ninguna de las dos cosas. Los puertos transferidos siguen
//! hablando entre ventanas por el mismo camino.
//!
//! Los marcos de otra ventana se piden por posicion o nombre (`w.frames[x]`) con una referencia
//! que el navegador resuelve al usarla; la de la propia ventana por su nombre es ella misma.
//!
//! No soportado: `length` de ventanas ajenas (0), `frameElement` fuera de los documentos en
//! blanco y `window.open` con `opener`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::{FrameSel, NamedBase, WindowRef};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Lo que el integrador dice de la ventana cuando es un marco.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct FrameState {
    /// 0 en la ventana de nivel superior.
    pub depth: u8,
    /// Origen que fijo el navegador, si no es el de la URL (`about:srcdoc`, aislados).
    pub origin: Option<rsm_url::Origin>,
    /// URL base de un documento `about:`: la de quien lo contiene.
    pub base: Option<rsm_url::Url>,
    /// Objetos ya creados para otras ventanas: siempre el mismo para la misma ventana.
    pub remotes: Vec<(WindowRef, rsm_js::Rooted)>,
}

/// Nombre de marco mas largo que se busca.
const MAX_NAME: usize = 1024;

/// Marco hijo de la ventana remota del objeto con dato `d`, por nombre o posicion.
fn child_ref(cx: &Cx, d: u64, sel: FrameSel) -> Option<WindowRef> {
    let base = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Remote(r)) => match r {
            WindowRef::Top => NamedBase::Top,
            WindowRef::Parent => NamedBase::Parent,
            WindowRef::Child(k) => NamedBase::Child(*k),
            WindowRef::Frame(id) => NamedBase::Frame(*id),
            WindowRef::Named(..) => return None,
        },
        _ => return None,
    };
    Some(WindowRef::Named(base, sel))
}

/// Lo que se puede tocar de una ventana de otro origen.
const CROSS_ORIGIN: &[&str] = &["window", "self", "location", "close", "closed", "focus", "blur", "frames", "length", "top", "opener", "parent", "postMessage"];

/// `location` de otra ventana: solo se puede navegar.
const LOCATION: &str = r#"(function (nav) {
'use strict';
return Object.freeze({ __proto__: null, set href(u) { nav(String(u), false); }, assign(u) { nav(String(u), false); }, replace(u) { nav(String(u), true); } });
})"#;

fn depth(cx: &Cx) -> u8 {
    cx.page.borrow().frame.depth
}

/// La misma ventana vista siempre con la misma referencia: en un marco de primer nivel el
/// padre es la ventana superior. `None` es la propia ventana.
fn canonical(cx: &Cx, r: WindowRef) -> Option<WindowRef> {
    match (&r, depth(cx)) {
        (WindowRef::Top | WindowRef::Parent, 0) => None,
        (WindowRef::Parent, 1) => Some(WindowRef::Top),
        // `parent.frames[mi nombre]` es esta misma ventana.
        (WindowRef::Named(NamedBase::Parent, FrameSel::Name(n)), d) if d > 0 && **n == *cx.page.borrow().window_name => None,
        (WindowRef::Named(NamedBase::Top, FrameSel::Name(n)), 1) if **n == *cx.page.borrow().window_name => None,
        (WindowRef::Named(NamedBase::Parent, s), 1) => Some(WindowRef::Named(NamedBase::Top, s.clone())),
        _ => Some(r),
    }
}

/// Objeto de otra ventana; siempre el mismo para la misma ventana.
pub(crate) fn remote(cx: &Cx, rt: &mut Runtime, r: WindowRef) -> HostResult {
    let Some(r) = canonical(cx, r) else { return Ok(rt.global_object()) };
    if let Some(v) = cx.page.borrow().frame.remotes.iter().find(|x| x.0 == r).map(|x| x.1.get(rt)) {
        return Ok(v);
    }
    let c = cx.c().get("RsmWindowProxy");
    let v = cx.new_obj(rt, c, ObjData::Remote(r.clone()))?;
    let root = rt.root(v);
    let mut p = cx.page.borrow_mut();
    // Las de marcos que ya no existen se olvidan cuando la tabla crece.
    if p.frame.remotes.len() >= 4096 {
        p.frame.remotes.clear();
    }
    p.frame.remotes.push((r, root));
    Ok(v)
}

fn this_ref(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<WindowRef> {
    let d = cx.obj_data(rt, call.this);
    match d.and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::Remote(r)) => Some(r.clone()),
        _ => None,
    }) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `window.parent` y `window.top`.
pub(crate) fn parent(cx: &Cx, rt: &mut Runtime) -> HostResult {
    if let Some(p) = crate::blank::parent(cx, rt) {
        return Ok(p);
    }
    remote(cx, rt, WindowRef::Parent)
}
pub(crate) fn top(cx: &Cx, rt: &mut Runtime) -> HostResult {
    if let Some(t) = crate::blank::top(cx, rt) {
        return t;
    }
    remote(cx, rt, WindowRef::Top)
}

/// Clave con la que el integrador conoce al marco de un elemento.
pub fn frame_key(n: NodeId) -> u32 {
    n.index() as u32
}

/// El elemento aloja un marco: `<iframe>` o `<frame>` (los dos por el mismo camino).
pub(crate) fn hosts_frame(e: &rsm_dom::Element) -> bool {
    e.is_html("iframe") || e.is_html("frame")
}

fn is_frame_element(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    d.is_connected(n) && d.element(n).is_some_and(hosts_frame)
}

/// `iframe.contentWindow`: la ventana del marco mientras el elemento esta en el documento.
pub(crate) fn content_window(cx: &Cx, rt: &mut Runtime, n: NodeId) -> HostResult {
    if !is_frame_element(cx, n) {
        return Ok(Value::NULL);
    }
    // Mientras muestra su documento inicial, la ventana de verdad.
    if let Some(c) = crate::blank::child(cx, rt, n)? {
        return Ok(rt.realm_global(c.realm).unwrap_or(Value::NULL));
    }
    remote(cx, rt, WindowRef::Child(frame_key(n)))
}

/// Ventana del marco `i` del documento, en orden.
pub(crate) fn nth_frame(cx: &Cx, rt: &mut Runtime, i: u32) -> Res<Option<Value>> {
    let n = {
        let d = cx.doc();
        d.descendants(d.root()).filter(|n| d.element(*n).is_some_and(hosts_frame)).take(crate::limits::MAX_FRAMES).nth(i as usize)
    };
    match n {
        Some(n) => content_window(cx, rt, n).map(Some),
        None => Ok(None),
    }
}

/// `window.length`: marcos del documento.
pub(crate) fn frame_count(cx: &Cx) -> u32 {
    let d = cx.doc();
    d.descendants(d.root()).filter(|n| d.element(*n).is_some_and(hosts_frame)).take(crate::limits::MAX_FRAMES).count() as u32
}

fn post(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let target = this_ref(cx, rt, call)?;
    need(cx, rt, call, 1, "postMessage")?;
    let (origin, transfer) = if call.arg(1).is_object() {
        (dict_str(cx, rt, call.arg(1), "targetOrigin")?.unwrap_or_else(|| "/".into()), dict_get(cx, rt, call.arg(1), "transfer")?)
    } else {
        (opt_str(cx, rt, call.arg(1))?.unwrap_or_else(|| "/".into()), call.arg(2))
    };
    let origin = match origin.as_str() {
        "*" => "*".to_string(),
        "/" => cx.page.borrow().origin().serialize(),
        o => match rsm_url::Url::parse(o) {
            Ok(u) => u.origin().serialize(),
            Err(_) => return Err(dom_err(cx, rt, "SyntaxError", "Invalid target origin in the call to 'postMessage'.")),
        },
    };
    let items = crate::worker::serialize(cx, rt, call.arg(0), transfer)?;
    let (data, ports) = match crate::worker::export(cx, 0, &items, crate::limits::MAX_WINDOW_MESSAGE) {
        Ok(x) => x,
        Err(why) => return Err(dom_err(cx, rt, "DataCloneError", why)),
    };
    cx.host().post_message(target, &origin, data, ports);
    UNDEF
}

fn navigate(cx: &Cx, target: WindowRef, url: &str, replace: bool) {
    if let Some(u) = crate::page::resolve(cx, url).filter(|u| matches!(u.scheme(), "http" | "https" | "about" | "data")) {
        let gesture = crate::page::transient_activation(cx);
        cx.host().navigate_window(target, u.as_str(), replace, gesture);
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let me = |_: &Cx, _: &mut Runtime, call: &CallInfo| -> HostResult { Ok(call.this) };
    Cls::new(cx, "RsmWindowProxy")
        // De otro origen ni lo heredado se puede leer: el getter se consulta siempre.
        .named_properties_first()
        // De una ventana de otro origen se leen sus marcos por nombre o posicion; lo demas que
        // no este en la lista no se puede leer. Un nombre que tambien es de la API de `Window`
        // lanza siempre, para que nadie confunda otra ventana con una del mismo origen.
        .named_getter(|cx, rt, d, name| {
            if CROSS_ORIGIN.contains(&name) || name == "then" {
                return Ok(None);
            }
            let g = rt.global_object();
            let api = rt.has_property(g, name).unwrap_or(true);
            if !api
                && name.len() <= MAX_NAME
                && let Some(r) = child_ref(cx, d, FrameSel::Name(name.into()))
            {
                return remote(cx, rt, r).map(Some);
            }
            Err(dom_err(
                cx,
                rt,
                "SecurityError",
                &format!("Blocked a frame from accessing a cross-origin frame (property '{}').", name.chars().take(64).collect::<String>()),
            ))
        })
        .indexed(
            |cx, rt, d, i| match child_ref(cx, d, FrameSel::Index(i)) {
                Some(r) if (i as usize) < crate::limits::MAX_FRAMES => remote(cx, rt, r).map(Some),
                _ => Ok(None),
            },
            // Cuantos marcos tiene no se sabe aqui: no se enumeran.
            |_, _, _| 0,
        )
        .named_setter(|cx, rt, _, name, _| {
            if name == "location" {
                return Ok(false);
            }
            Err(dom_err(cx, rt, "SecurityError", "Blocked a frame from accessing a cross-origin frame."))
        })
        .method("postMessage", 1, post)
        .getter("window", me)
        .getter("self", me)
        .getter("frames", me)
        .getter("parent", |cx, rt, call| match this_ref(cx, rt, call)? {
            WindowRef::Child(_) => Ok(rt.global_object()),
            WindowRef::Top => Ok(call.this),
            _ => remote(cx, rt, WindowRef::Top),
        })
        .getter("top", |cx, rt, call| {
            this_ref(cx, rt, call)?;
            remote(cx, rt, WindowRef::Top)
        })
        .getter("opener", |_, _, _| Ok(Value::NULL))
        .getter("closed", |_, _, _| boolean(false))
        .getter("length", |_, _, _| num(0.0))
        .accessor(
            "location",
            |cx, rt, call| {
                let target = this_ref(cx, rt, call)?;
                let cached = cx.slot_get(rt, call.this, "location")?;
                if cached.is_object() {
                    return Ok(cached);
                }
                let c2 = cx.self_rc();
                let nav = rt.new_function("", 2, move |rt, call| {
                    let url = rt.value_to_string(call.arg(0)).map_err(|e| c2.jerr(e))?;
                    navigate(&c2, target.clone(), &url, to_bool(rt, call.arg(1)));
                    UNDEF
                });
                let make = rt.eval(LOCATION, "rsm:frames").map_err(|e| cx.jerr(e))?;
                let o = crate::bind::call(cx, rt, make, Value::UNDEFINED, &[nav])?;
                cx.slot_set(rt, call.this, "location", o)?;
                Ok(o)
            },
            |cx, rt, call| {
                let target = this_ref(cx, rt, call)?;
                let url = arg_str(cx, rt, call, 0)?;
                navigate(cx, target, &url, false);
                UNDEF
            },
        )
        .method("focus", 0, |_, _, _| UNDEF)
        .method("blur", 0, |_, _, _| UNDEF)
        .method("close", 0, |_, _, _| UNDEF)
        .obj(rt, reg);
    let g = rt.global_object();
    let _ = rt.delete_property(g, "RsmWindowProxy");
    Ok(())
}

/// Entrega un mensaje de otra ventana: evento `message` con el origen que dio el navegador.
#[doc(hidden)] // interno de rsm-webapi
pub fn receive(cx: &Cx, rt: &mut Runtime, source: WindowRef, origin: &str, items: Option<Vec<crate::worker::Item>>) -> Res<()> {
    let g = rt.global_object();
    // Un mensaje mal formado solo puede venir de un renderer hostil.
    let read = match items {
        Some(items) => crate::worker::deserialize_ports(cx, rt, items),
        None => Err(Value::NULL),
    };
    let (v, ports) = match read {
        Ok(x) => x,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(_) => {
            crate::events::fire(cx, rt, crate::events::Tgt::Window, "messageerror", false, false, true)?;
            return Ok(());
        }
    };
    let src = remote(cx, rt, source)?;
    crate::eventloop::deliver_message_ports(cx, rt, g, v, origin, src, &ports)
}
