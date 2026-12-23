//! Popover (HTML): el atributo `popover`, `showPopover`/`hidePopover`/`togglePopover`, los
//! eventos `beforetoggle` y `toggle`, `:popover-open`, los botones con `popovertarget` y el
//! cierre ligero de los `auto` (clic fuera o Escape). Abierto, el elemento esta en la capa
//! superior.
//!
//! Simplificaciones (ver docs/estado/webapi.md): `hint` se trata como `auto`; el ancestro de un
//! popover es el popover abierto mas cercano en el arbol o el de su boton; no se devuelve el
//! foco al cerrar.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::get_attr;
use crate::element::this_element;
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use rsm_dom::{Document, NodeId};
use rsm_js::{CallInfo, Runtime, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Auto,
    Manual,
}

fn kind(d: &Document, n: NodeId) -> Option<Kind> {
    let e = d.element(n).filter(|e| e.namespace == rsm_dom::Namespace::Html)?;
    let v = e.attr("popover")?;
    Some(if v.is_empty() || v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("hint") { Kind::Auto } else { Kind::Manual })
}

/// Antes de poner `n` a pantalla completa se cierran los popovers `auto` que no lo contienen.
#[doc(hidden)] // para rsm-webapi-fullscreen
pub fn hide_for_fullscreen(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    let stack = auto_stack(cx);
    let keep = open_ancestor(cx, n, &stack);
    hide_until(cx, rt, keep, true)
}

#[doc(hidden)] // para rsm-webapi-fullscreen
pub fn is_open(cx: &Cx, n: NodeId) -> bool {
    cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.popover_open)
}

fn set_open(cx: &Cx, rt: &mut Runtime, n: NodeId, open: bool, invoker: Option<NodeId>) {
    {
        let mut s = cx.s.borrow_mut();
        if open {
            s.enter_layer(n);
        }
        let x = s.node_extra.entry(n).or_default();
        x.popover_open = open;
        x.popover_invoker = if open { invoker } else { None };
    }
    {
        let mut p = cx.page.borrow_mut();
        p.popovers.retain(|&x| x != n);
        if open {
            p.popovers.push(n);
        }
    }
    // El estilo depende de `:popover-open`.
    cx.with_host(|h, d| h.attribute_changed(d, n, "", None));
    let _ = rt;
}

/// Popovers `auto` abiertos, del mas antiguo al mas reciente.
fn auto_stack(cx: &Cx) -> Vec<NodeId> {
    let list = cx.page.borrow().popovers.clone();
    let d = cx.doc();
    list.into_iter().filter(|&n| kind(&d, n) == Some(Kind::Auto) && d.is_connected(n)).collect()
}

/// Popover `auto` abierto que contiene a `n` (en el arbol, o por el boton que lo abrio).
fn open_ancestor(cx: &Cx, n: NodeId, stack: &[NodeId]) -> Option<NodeId> {
    let d = cx.doc();
    let s = cx.s.borrow();
    for a in d.ancestors(n) {
        if stack.contains(&a) {
            return Some(a);
        }
    }
    // Un popover abierto cuyo boton esta dentro de `n`'s ancestros no cuenta; si `n` esta dentro
    // del boton de alguno, se queda abierto ese.
    stack.iter().rev().copied().find(|&p| s.node_extra.get(&p).and_then(|x| x.popover_invoker).is_some_and(|i| i == n || d.ancestors(n).any(|a| a == i)))
}

/// Cierra los popovers `auto` abiertos por encima de `keep` (todos si es `None`).
fn hide_until(cx: &Cx, rt: &mut Runtime, keep: Option<NodeId>, events: bool) -> Res<()> {
    loop {
        let stack = auto_stack(cx);
        let Some(&top) = stack.last() else { return Ok(()) };
        if Some(top) == keep {
            return Ok(());
        }
        hide(cx, rt, top, events, false)?;
        if is_open(cx, top) {
            // Un script lo volvio a abrir: no se insiste.
            return Ok(());
        }
    }
}

fn toggle_event(cx: &Cx, rt: &mut Runtime, n: NodeId, old: &str, new: &str, cancelable: bool) -> Res<bool> {
    let w = cx.wrap(rt, n)?;
    let (ev, d) = events::new_event(cx, rt, "ToggleEvent", "beforetoggle", false, cancelable)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.set_str("oldState", Some(old.into()));
        e.set_str("newState", Some(new.into()));
    });
    events::dispatch(cx, rt, Tgt::Node(n), w, ev, d)
}

fn check(cx: &Cx, rt: &mut Runtime, n: NodeId, showing: bool, throw: bool) -> Res<bool> {
    let err = |cx: &Cx, rt: &mut Runtime, name: &str, msg: &str| if throw { Err(dom_err(cx, rt, name, msg)) } else { Ok(false) };
    if kind(&cx.doc(), n).is_none() {
        return err(cx, rt, "NotSupportedError", "Not supported on elements that do not have a valid value for the 'popover' attribute.");
    }
    if is_open(cx, n) != showing {
        return Ok(false);
    }
    if !cx.doc().is_connected(n) {
        return err(cx, rt, "InvalidStateError", "Invalid on disconnected popover elements.");
    }
    let d = cx.doc();
    if d.element(n).is_some_and(|e| e.is_html("dialog")) && d.element(n).and_then(|e| e.attr("open")).is_some() && !showing {
        drop(d);
        return err(cx, rt, "InvalidStateError", "The dialog is already open.");
    }
    Ok(true)
}

/// "show popover".
pub(crate) fn show(cx: &Cx, rt: &mut Runtime, n: NodeId, throw: bool, invoker: Option<NodeId>) -> Res<()> {
    if !check(cx, rt, n, false, throw)? {
        return Ok(());
    }
    if !toggle_event(cx, rt, n, "closed", "open", true)? || !check(cx, rt, n, false, throw)? {
        return Ok(());
    }
    if kind(&cx.doc(), n) == Some(Kind::Auto) {
        let stack = auto_stack(cx);
        let anc = match invoker {
            Some(i) => open_ancestor(cx, i, &stack).or_else(|| open_ancestor(cx, n, &stack)),
            None => open_ancestor(cx, n, &stack),
        };
        hide_until(cx, rt, anc, true)?;
        if !check(cx, rt, n, false, throw)? {
            return Ok(());
        }
    }
    set_open(cx, rt, n, true, invoker);
    queue_toggle(cx, rt, n, "closed", "open")?;
    Ok(())
}

/// `toggle`: los cambios seguidos se funden en uno, con el estado de antes del primero y la
/// posicion en la cola del ultimo.
fn queue_toggle(cx: &Cx, rt: &mut Runtime, n: NodeId, old: &'static str, new: &'static str) -> Res<()> {
    let (seq, old) = {
        let mut s = cx.s.borrow_mut();
        let x = s.node_extra.entry(n).or_default();
        x.popover_toggle.0 = x.popover_toggle.0.wrapping_add(1);
        let first = *x.popover_toggle.1.get_or_insert(old);
        (x.popover_toggle.0, first)
    };
    let w = cx.wrap(rt, n)?;
    let r = rt.root(w);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let w = r.get(rt);
            let Some(n) = cx.node_of(rt, w) else { return Ok(()) };
            {
                let mut s = cx.s.borrow_mut();
                let x = s.node_extra.entry(n).or_default();
                if x.popover_toggle.0 != seq {
                    return Ok(());
                }
                x.popover_toggle.1 = None;
            }
            let (ev, d) = events::new_event(cx, rt, "ToggleEvent", "toggle", false, false)?;
            events::with_event(cx, d, |e| {
                e.trusted = true;
                e.set_str("oldState", Some(old.into()));
                e.set_str("newState", Some(new.into()));
            });
            events::dispatch(cx, rt, Tgt::Node(n), w, ev, d)?;
            Ok(())
        }),
    );
    Ok(())
}

/// "hide popover".
pub(crate) fn hide(cx: &Cx, rt: &mut Runtime, n: NodeId, events: bool, throw: bool) -> Res<()> {
    if !check(cx, rt, n, true, throw)? {
        return Ok(());
    }
    if kind(&cx.doc(), n) == Some(Kind::Auto) {
        let stack = auto_stack(cx);
        if stack.contains(&n) {
            hide_until(cx, rt, Some(n), events)?;
        }
    }
    if events {
        toggle_event(cx, rt, n, "open", "closed", false)?;
        if !is_open(cx, n) {
            return Ok(());
        }
    }
    set_open(cx, rt, n, false, None);
    if events {
        queue_toggle(cx, rt, n, "open", "closed")?;
    }
    Ok(())
}

/// Un elemento salio del documento: sus popovers abiertos se cierran sin eventos.
pub(crate) fn removed(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let list = cx.page.borrow().popovers.clone();
    for n in list {
        if !cx.doc().is_connected(n) {
            set_open(cx, rt, n, false, None);
        }
    }
    Ok(())
}

/// Cambio el atributo `popover` de un popover abierto: se cierra.
pub(crate) fn attribute_changed(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    if is_open(cx, n) {
        if kind(&cx.doc(), n).is_none() {
            set_open(cx, rt, n, false, None);
            return Ok(());
        }
        hide(cx, rt, n, true, false)?;
    }
    Ok(())
}

/// Pulsacion del usuario en `target`: cierra los `auto` que no lo contienen.
pub(crate) fn light_dismiss(cx: &Cx, rt: &mut Runtime, target: Option<NodeId>) -> Res<()> {
    let stack = auto_stack(cx);
    if stack.is_empty() {
        return Ok(());
    }
    let keep = target.and_then(|t| if stack.contains(&t) { Some(t) } else { open_ancestor(cx, t, &stack) });
    hide_until(cx, rt, keep, true)
}

/// Escape: cierra el `auto` de encima.
pub(crate) fn close_request(cx: &Cx, rt: &mut Runtime) -> Res<bool> {
    let Some(&top) = auto_stack(cx).last() else { return Ok(false) };
    hide(cx, rt, top, true, false)?;
    Ok(true)
}

/// Activacion de un boton con `popovertarget`. Devuelve si lo atendio.
pub(crate) fn invoke(cx: &Cx, rt: &mut Runtime, button: NodeId) -> Res<bool> {
    let Some(target) = target_of(cx, button) else { return Ok(false) };
    let action = get_attr(&cx.doc(), button, "popovertargetaction").unwrap_or_default().to_ascii_lowercase();
    let open = is_open(cx, target);
    match action.as_str() {
        "show" if !open => show(cx, rt, target, false, Some(button))?,
        "hide" if open => hide(cx, rt, target, true, false)?,
        "show" | "hide" => {}
        _ if open => hide(cx, rt, target, true, false)?,
        _ => show(cx, rt, target, false, Some(button))?,
    }
    Ok(true)
}

fn target_of(cx: &Cx, button: NodeId) -> Option<NodeId> {
    let d = cx.doc();
    let id = get_attr(&d, button, "popovertarget")?;
    if id.is_empty() || crate::forms::is_disabled(&d, button) {
        return None;
    }
    let t = d.element_by_id(&id)?;
    kind(&d, t).map(|_| t)
}

fn this_popover(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    this_element(cx, rt, call)
}

/// Miembros de `HTMLElement`.
pub(crate) fn element_members(c: Cls) -> Cls {
    c.accessor(
        "popover",
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = get_attr(&cx.doc(), n, "popover");
            match v {
                None => Ok(Value::NULL),
                Some(v) if v.is_empty() || v.eq_ignore_ascii_case("auto") => sv(rt, "auto"),
                Some(v) if v.eq_ignore_ascii_case("hint") => sv(rt, "hint"),
                Some(_) => sv(rt, "manual"),
            }
        },
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            if call.arg(0).is_null() {
                crate::domcore::remove_attribute(cx, rt, n, None, "popover")?;
            } else {
                let v = arg_str(cx, rt, call, 0)?;
                crate::domcore::set_attribute(cx, rt, n, None, None, "popover", &v)?;
            }
            UNDEF
        },
    )
    .method("showPopover", 0, |cx, rt, call| {
        let n = this_popover(cx, rt, call)?;
        let source = options_source(cx, rt, call.arg(0))?;
        show(cx, rt, n, true, source)?;
        UNDEF
    })
    .method("hidePopover", 0, |cx, rt, call| {
        let n = this_popover(cx, rt, call)?;
        hide(cx, rt, n, true, true)?;
        UNDEF
    })
    .method("togglePopover", 0, |cx, rt, call| {
        let n = this_popover(cx, rt, call)?;
        let a = call.arg(0);
        let (force, source) = if a.is_object() {
            let f = rt.get_property(a, "force").map_err(|e| cx.jerr(e))?;
            (if f.is_undefined() { None } else { Some(to_bool(rt, f)) }, options_source(cx, rt, a)?)
        } else if a.is_undefined() {
            (None, None)
        } else {
            (Some(to_bool(rt, a)), None)
        };
        let open = is_open(cx, n);
        if open && force != Some(true) {
            hide(cx, rt, n, true, true)?;
        } else if !open && force != Some(false) {
            show(cx, rt, n, true, source)?;
        } else {
            // Comprueba que sea un popover valido aunque no cambie nada.
            check(cx, rt, n, open, true)?;
        }
        boolean(is_open(cx, n))
    })
}

fn options_source(cx: &Cx, rt: &mut Runtime, o: Value) -> Res<Option<NodeId>> {
    if !o.is_object() {
        return Ok(None);
    }
    let s = rt.get_property(o, "source").map_err(|e| cx.jerr(e))?;
    Ok(cx.node_of(rt, s))
}

/// `popoverTargetElement` de botones y entradas.
pub(crate) fn invoker_members(c: Cls) -> Cls {
    c.accessor(
        "popoverTargetElement",
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let t = {
                let d = cx.doc();
                get_attr(&d, n, "popovertarget").filter(|s| !s.is_empty()).and_then(|id| d.element_by_id(&id)).filter(|&t| kind(&d, t).is_some())
            };
            cx.wrap_opt(rt, t)
        },
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = call.arg(0);
            if v.is_nullish() {
                crate::domcore::remove_attribute(cx, rt, n, None, "popovertarget")?;
                return UNDEF;
            }
            let Some(t) = cx.node_of(rt, v).filter(|&t| cx.doc().element(t).is_some()) else {
                return Err(cx.type_error(rt, "Failed to set the 'popoverTargetElement' property: The provided value is not of type 'Element'."));
            };
            let id = get_attr(&cx.doc(), t, "id").unwrap_or_default();
            crate::domcore::set_attribute(cx, rt, n, None, None, "popovertarget", &id)?;
            UNDEF
        },
    )
}
