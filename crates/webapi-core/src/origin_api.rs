//! La interfaz `Origin` (HTML, "The Origin interface"): el origen como valor, que se compara sin
//! serializar. Solo dice el de lo que el documento ya podia saber: otra ventana (que aqui se ve
//! siempre como de otro origen, ver `rsm-webapi-frames`) no lo da.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_url::{Origin, Url};
use std::rc::Rc;

/// Ranura de un `message` que entrego el navegador: el origen de quien lo envio de verdad. Los que
/// construye la pagina no la tienen.
pub(crate) const SENDER: &str = "senderOrigin";

fn of(cx: &Cx, rt: &Runtime, v: Value) -> Option<Origin> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Origin(o)) => Some((**o).clone()),
        _ => None,
    }
}

fn wrap(cx: &Cx, rt: &mut Runtime, o: Origin) -> HostResult {
    let class = cx.c().get("Origin");
    cx.new_obj(rt, class, ObjData::Origin(Box::new(o)))
}

/// El destino del `href` de un enlace (`<a>`, `<area>`, tambien en SVG y MathML).
fn link_origin(cx: &Cx, n: NodeId) -> Option<Origin> {
    let href = {
        let d = cx.doc();
        let e = d.element(n)?;
        let name = e.name.as_str();
        if !(*name == *"a" || *name == *"area" && e.namespace == Namespace::Html) {
            return None;
        }
        e.attributes.iter().find(|a| *a.name.as_str() == *"href")?.value.to_string()
    };
    crate::page::resolve(cx, &href).map(|u| u.origin())
}

/// "Extract an origin" de un objeto de la plataforma.
fn extract(cx: &Rc<Cx>, rt: &mut Runtime, v: Value) -> Res<Option<Origin>> {
    if let Some(o) = of(cx, rt, v) {
        return Ok(Some(o));
    }
    if let Some(window) = crate::blank::window_of(cx, rt, v) {
        return Ok(Some(window.page.borrow().origin()));
    }
    if let Some(n) = cx.node_of(rt, v) {
        return Ok(link_origin(cx, n));
    }
    if let Some(d) = cx.obj_data(rt, v)
        && let Some(ObjData::Url(u)) = cx.s.borrow().objs.get(d)
    {
        return Ok(Some(u.url.origin()));
    }
    // Un mensaje: la primera vez que se pide, su texto pasa a ser un `Origin`, para que un origen
    // opaco siga siendo el mismo al volver a pedirlo.
    let sender = cx.slot_get(rt, v, SENDER)?;
    if let Some(o) = of(cx, rt, sender) {
        return Ok(Some(o));
    }
    if !sender.is_string() {
        return Ok(None);
    }
    let text = rt.value_to_string(sender).map_err(|e| cx.jerr(e))?;
    let origin = Url::parse(&text).map_or_else(|_| Origin::new_opaque(), |u| u.origin());
    let cached = wrap(cx, rt, origin.clone())?;
    cx.slot_set(rt, v, SENDER, cached)?;
    Ok(Some(origin))
}

fn from(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let v = call.arg(0);
    let origin = if v.is_object() {
        extract(&cx.self_rc(), rt, v)?
    } else if v.is_string() {
        let text = rt.value_to_string(v).map_err(|e| cx.jerr(e))?;
        Url::parse(&text).ok().map(|u| u.origin())
    } else {
        None
    };
    match origin {
        Some(o) => wrap(cx, rt, o),
        None => Err(cx.type_error(rt, "Failed to execute 'from' on 'Origin': the value has no origin.")),
    }
}

fn compare(cx: &Cx, rt: &mut Runtime, call: &CallInfo, name: &str, same: fn(&Origin, &Origin) -> bool) -> HostResult {
    let Some(me) = of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    need(cx, rt, call, 1, name)?;
    match of(cx, rt, call.arg(0)) {
        Some(other) => boolean(same(&me, &other)),
        None => Err(cx.type_error(rt, "The argument is not of type 'Origin'.")),
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "Origin")
        .ctor(|cx, rt, call| {
            if call.new_target.is_none() {
                return Err(cx.type_error(rt, "Failed to construct 'Origin': Please use the 'new' operator."));
            }
            let class = cx.c().get("Origin");
            cx.new_obj_for(rt, call, class, ObjData::Origin(Box::new(Origin::new_opaque())))
        })
        .static_method("from", 1, from)
        .getter("opaque", |cx, rt, call| match of(cx, rt, call.this) {
            Some(o) => boolean(o.is_opaque()),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        })
        .method("isSameOrigin", 1, |cx, rt, call| compare(cx, rt, call, "isSameOrigin", Origin::same_origin))
        .method("isSameSite", 1, |cx, rt, call| compare(cx, rt, call, "isSameSite", Origin::same_site))
        .obj(rt, reg);
    Ok(())
}
