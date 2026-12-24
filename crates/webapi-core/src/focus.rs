//! Foco: `focus()`, `blur()`, `activeElement` y eventos de foco.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events::{self, Tgt};
use crate::forms;
use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime};

/// `document.activeElement`: el elemento con foco o el cuerpo.
pub(crate) fn active_element(cx: &Cx, doc: NodeId) -> Option<NodeId> {
    let d = cx.doc();
    if doc != d.root() {
        return None;
    }
    if let Some(f) = cx.page.borrow().focused.filter(|&f| d.is_connected(f)) {
        return Some(f);
    }
    crate::document::body_of(&d, doc).or_else(|| d.document_element())
}

fn focusable(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    let Some(e) = d.element(n) else { return false };
    if !d.is_connected(n) || crate::domcore::has_attr(&d, n, "inert") || d.ancestors(n).any(|a| crate::domcore::has_attr(&d, a, "inert")) {
        return false;
    }
    if e.namespace == Namespace::Html && matches!(&*e.name.as_str(), "button" | "input" | "select" | "textarea") && crate::domcore::has_attr(&d, n, "disabled")
    {
        return false;
    }
    let media = (e.is_html("audio") || e.is_html("video")) && crate::domcore::has_attr(&d, n, "controls");
    media
        || crate::domcore::has_attr(&d, n, "tabindex")
        || crate::elements::default_focusable(&d, n)
        || e.is_html("dialog")
        || crate::elements::is_editing_host(&d, n)
}

/// Mueve el foco con sus eventos (`blur`, `focusout`, `focus`, `focusin`).
#[doc(hidden)] // interno de rsm-webapi
pub fn set_focus(cx: &Cx, rt: &mut Runtime, new: Option<NodeId>, trusted: bool) -> Res<()> {
    let old = cx.page.borrow().focused;
    if old == new {
        return Ok(());
    }
    cx.page.borrow_mut().focused = new;
    cx.with_host(|h, d| h.focus_changed(d, new));
    if let Some(o) = old.filter(|&o| cx.doc().is_connected(o)) {
        fire_focus(cx, rt, o, "blur", false, new, trusted)?;
        fire_focus(cx, rt, o, "focusout", true, new, trusted)?;
    }
    if let Some(n) = new
        && cx.page.borrow().focused == Some(n)
    {
        fire_focus(cx, rt, n, "focus", false, old, trusted)?;
        fire_focus(cx, rt, n, "focusin", true, old, trusted)?;
    }
    // Al enfocar un editable el cursor va a su principio, si no estaba ya dentro.
    if let Some(n) = new
        && cx.page.borrow().focused == Some(n)
        && crate::elements::is_editing_host(&cx.doc(), n)
    {
        crate::range::caret_into(cx, rt, n)?;
    }
    Ok(())
}
fn fire_focus(cx: &Cx, rt: &mut Runtime, n: NodeId, ty: &str, bubbles: bool, related: Option<NodeId>, trusted: bool) -> Res<()> {
    let w = cx.wrap(rt, n)?;
    let (ev, d) = events::new_event(cx, rt, "FocusEvent", ty, bubbles, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = trusted;
        e.composed = true
    });
    let r = cx.wrap_opt(rt, related)?;
    cx.slot_set(rt, ev, "relatedTarget", r)?;
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    events::dispatch(cx, rt, Tgt::Node(n), w, ev, d)?;
    Ok(())
}

/// `focus` o `blur` de la propia ventana: su documento gana o pierde el foco.
#[doc(hidden)] // interno de rsm-webapi
pub fn window_focus_event(cx: &Cx, rt: &mut Runtime, on: bool) -> Res<()> {
    let (ev, d) = events::new_event(cx, rt, "FocusEvent", if on { "focus" } else { "blur" }, false, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.composed = true
    });
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
    Ok(())
}

/// La ventana del sistema se va o vuelve con este documento teniendo el foco: como en Chrome,
/// pierden el foco el elemento activo y despues la ventana, y lo recuperan al reves.
/// `activeElement` no cambia.
#[doc(hidden)] // interno de rsm-webapi
pub fn window_switched(cx: &Cx, rt: &mut Runtime, on: bool) -> Res<()> {
    if on {
        window_focus_event(cx, rt, true)?;
    }
    let focused = cx.page.borrow().focused.filter(|&n| cx.doc().is_connected(n));
    if let Some(n) = focused {
        let (own, bubbling) = if on { ("focus", "focusin") } else { ("blur", "focusout") };
        fire_focus(cx, rt, n, own, false, None, true)?;
        fire_focus(cx, rt, n, bubbling, true, None, true)?;
    }
    if !on {
        window_focus_event(cx, rt, false)?;
    }
    Ok(())
}

pub(crate) fn focus_node(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    if !focusable(cx, n) {
        return Ok(());
    }
    set_focus(cx, rt, Some(n), false)
}

pub(crate) fn focus_method(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    let prevent = dict_bool(cx, rt, call.arg(0), "preventScroll", false)?;
    let visible = dict_get(cx, rt, call.arg(0), "focusVisible")?;
    focus_node(cx, rt, n)?;
    if cx.page.borrow().focused == Some(n) {
        cx.host().focus_wanted(Some(n));
        cx.page.borrow_mut().focus_visible = rt.to_boolean(visible);
        if !prevent {
            cx.with_host(|h, d| h.scroll_into_view(d, n, "nearest", "nearest", crate::host::ScrollBehavior::Auto));
        }
    }
    let _ = forms::is_listed;
    UNDEF
}
pub(crate) fn blur_method(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    if cx.page.borrow().focused == Some(n) {
        set_focus(cx, rt, None, false)?;
    }
    UNDEF
}
