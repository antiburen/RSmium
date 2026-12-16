//! Pasos de insercion, retirada y cambio de atributos de los elementos HTML
//! (scripts, recursos, manejadores `on*`, `details`, foco).

use crate::cx::{Cx, Res};
use crate::events::Tgt;
use rsm_dom::{Atom, Namespace, NodeId};
use rsm_js::Runtime;

fn is_resource(name: &str) -> bool {
    matches!(name, "img" | "link" | "style" | "iframe" | "object" | "embed" | "video" | "audio" | "source" | "input" | "base" | "meta")
}

/// Tras insertar `nodes` en `parent`.
pub(crate) fn after_insert(cx: &Cx, rt: &mut Runtime, parent: NodeId, nodes: &[NodeId]) -> Res<()> {
    if !cx.doc().is_connected(parent) {
        return Ok(());
    }
    let mut scripts = Vec::new();
    let mut resources = Vec::new();
    {
        let d = cx.doc();
        for &n in nodes {
            for x in std::iter::once(n).chain(d.descendants(n)) {
                let Some(e) = d.element(x) else { continue };
                if e.namespace == Namespace::MathMl {
                    continue;
                }
                let name = e.name.as_str();
                if *name == *"script" {
                    scripts.push(x);
                } else if e.namespace == Namespace::Html && is_resource(&name) {
                    resources.push(x);
                }
            }
        }
    }
    for r in resources {
        cx.with_host(|h, d| h.resource_element_changed(d, r));
    }
    for s in scripts {
        crate::scripts::on_connected(cx, rt, s)?;
    }
    crate::custom::after_insert(cx, rt, nodes);
    Ok(())
}

/// Tras quitar `node` de `parent`.
pub(crate) fn after_remove(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, was_connected: bool) -> Res<()> {
    let _ = parent;
    if !was_connected {
        return Ok(());
    }
    crate::custom::after_remove(cx, rt, node);
    // "focus fixup": el foco que estaba dentro vuelve al cuerpo, sin eventos.
    let focused = cx.page.borrow().focused;
    if let Some(f) = focused
        && crate::domcore::is_inclusive_ancestor(&cx.doc(), node, f)
    {
        cx.page.borrow_mut().focused = None;
        cx.with_host(|h, d| h.focus_changed(d, None));
    }
    Ok(())
}

/// Tras cambiar un atributo.
pub(crate) fn attribute_steps(cx: &Cx, rt: &mut Runtime, el: NodeId, local: &str, ns: Option<Atom>, old: Option<&str>) -> Res<()> {
    crate::custom::attribute_changed(cx, rt, el, local, ns, old);
    if ns.is_none() && (local == "slot" || local == "name") {
        crate::shadow::slot_attribute_changed(cx, rt, el)?;
    }
    if ns.is_some() {
        return Ok(());
    }
    let (name, html, value, connected) = {
        let d = cx.doc();
        let Some(e) = d.element(el) else { return Ok(()) };
        (e.name.as_str().to_string(), e.namespace == Namespace::Html, crate::domcore::get_attr(&d, el, local), d.is_connected(el))
    };
    if let Some(ty) = local.strip_prefix("on")
        && !ty.is_empty()
        && (crate::events::GLOBAL_HANDLERS.contains(&ty) || crate::events::WINDOW_HANDLERS.contains(&ty) || ty == "readystatechange")
    {
        crate::events::attribute_handler_changed(cx, rt, el, ty, value.as_deref())?;
    }
    if !html {
        return Ok(());
    }
    match (name.as_str(), local) {
        ("details", "open") if old.is_some() != value.is_some() => {
            let (o, n) = if value.is_some() { ("closed", "open") } else { ("open", "closed") };
            crate::eventloop::queue_toggle(cx, rt, el, o, n)?;
        }
        // Aunque no este en el documento: `new Audio(src)` se reproduce igual.
        ("audio" | "video", "src") if value.is_some() => cx.with_host(|h, d| {
            h.media_action(d, el, crate::host::MediaAction::Source);
        }),
        ("script", "src") if connected && old.is_none() && value.is_some() => crate::scripts::on_connected(cx, rt, el)?,
        (n, "src" | "href" | "srcset" | "rel" | "media" | "type" | "disabled" | "data") if is_resource(n) && connected => {
            cx.with_host(|h, d| h.resource_element_changed(d, el));
        }
        _ => {}
    }
    let _ = Tgt::Window;
    Ok(())
}

/// Cambio el texto directo de `parent`.
pub(crate) fn child_text_changed(cx: &Cx, rt: &mut Runtime, parent: NodeId) -> Res<()> {
    let (is_script, is_style, connected) = {
        let d = cx.doc();
        let e = d.element(parent);
        (e.is_some_and(|e| e.namespace != Namespace::MathMl && *e.name.as_str() == *"script"), e.is_some_and(|e| e.is_html("style")), d.is_connected(parent))
    };
    if is_style && connected {
        cx.with_host(|h, d| h.resource_element_changed(d, parent));
    }
    if is_script && connected {
        crate::scripts::on_connected(cx, rt, parent)?;
    }
    Ok(())
}
