//! Pasos de insercion, retirada y cambio de atributos de los elementos HTML
//! (scripts, recursos, manejadores `on*`, `details`, foco).

use crate::cx::{Cx, Res};
use crate::events::Tgt;
use rsm_dom::{Atom, Namespace, NodeId};
use rsm_js::Runtime;

fn is_resource(name: &str) -> bool {
    matches!(name, "img" | "link" | "style" | "iframe" | "frame" | "object" | "embed" | "video" | "audio" | "source" | "input" | "base" | "meta")
}

/// `<image>` de SVG: carga como un `<img>`.
fn is_svg_image(e: &rsm_dom::Element) -> bool {
    e.namespace == Namespace::Svg && e.name == *"image"
}

/// Tras insertar `nodes` en `parent`.
pub(crate) fn after_insert(cx: &Cx, rt: &mut Runtime, parent: NodeId, nodes: &[NodeId]) -> Res<()> {
    if nodes.iter().any(|n| cx.doc().element(*n).is_some_and(|e| e.is_html("source"))) {
        picture_changed(cx, rt, parent)?;
    }
    // Aunque el `<select>` no este aun en el documento: una opcion puede llegar ya elegida.
    for &n in nodes {
        crate::forms::options_changed(cx, rt, parent, n);
    }
    // Un `<track>` carga aunque su elemento de medios no este en el documento.
    let tracks: Vec<_> = nodes.iter().copied().filter(|n| cx.doc().element(*n).is_some_and(|e| e.is_html("track"))).collect();
    if !tracks.is_empty() {
        for n in tracks {
            (crate::areas::areas().media_track_moved)(cx, rt, n, parent)?;
        }
        cx.with_host(|h, d| h.text_tracks_changed(d, parent));
    }
    if !cx.doc().is_connected(parent) {
        return Ok(());
    }
    // Un texto nuevo dentro de un `<style>` o un `<script>` cambia su contenido (Aphrodite, en
    // Khan Academy, anade cada bloque de reglas como un nodo de texto mas).
    let text = {
        let d = cx.doc();
        nodes.iter().any(|n| d.get(*n).is_some_and(|x| x.as_text().is_some()))
    };
    if text {
        child_text_changed(cx, rt, parent)?;
    }
    let mut scripts = Vec::new();
    let mut resources = Vec::new();
    {
        let d = cx.doc();
        for &n in nodes {
            // Con los arboles de sombra: un componente suele llenar el suyo antes de conectarse.
            for x in d.shadow_including_inclusive_descendants(n) {
                let Some(e) = d.element(x) else { continue };
                if e.is_script() {
                    scripts.push(x);
                } else if e.is_style() || e.namespace == Namespace::Html && is_resource(&e.name.as_str()) || is_svg_image(e) {
                    resources.push(x);
                }
            }
        }
    }
    for r in resources {
        // Antes que los scripts del mismo lote: su politica ya los rige.
        meta_policy(cx, r);
        cx.with_host(|h, d| h.resource_element_changed(d, r));
        (crate::areas::areas().inner_frame)(cx, rt, Some(r))?;
    }
    for s in scripts {
        crate::scripts::on_connected(cx, rt, s)?;
    }
    crate::custom::after_insert(cx, rt, nodes);
    Ok(())
}

/// Politicas de `<meta>` que puede acumular un documento antes de negarlo todo.
const MAX_META_POLICIES: usize = 64;

/// Un `<meta http-equiv=content-security-policy>` que un script pone, cambia o escribe bajo un `<head>`
/// del arbol del documento: su politica rige desde ya, tambien lo que pida el integrador, y
/// quitarlo o cambiarlo despues no la retira, como en Chrome. En un arbol de sombra no cuenta.
/// (Los del parser de la red los pone el integrador.)
#[doc(hidden)] // para rsm-webapi-frames
pub fn meta_policy(cx: &Cx, el: NodeId) {
    let content = {
        let d = cx.doc();
        let Some(e) = d.element(el).filter(|e| e.is_html("meta")) else { return };
        if !e.attr("http-equiv").is_some_and(|h| h.trim_ascii().eq_ignore_ascii_case("content-security-policy")) {
            return;
        }
        let in_head = d.ancestors(el).any(|a| d.element(a).is_some_and(|e| e.is_html("head")));
        if !in_head || d.ancestors(el).last() != Some(d.root()) {
            return;
        }
        let Some(c) = e.attr("content") else { return };
        c.to_string()
    };
    let added = {
        let mut page = cx.page.borrow_mut();
        let policies = &mut page.scripts.policies;
        let full = policies.len() >= MAX_META_POLICIES;
        let text = if full { rsm_webapi_host::csp::DENY_ALL } else { &content };
        let before = policies.len();
        // Repetir la misma no restringe mas.
        for p in crate::csp::Policy::parse_list(text) {
            if !policies.iter().any(|q| q.text() == p.text() && q.disposition() == p.disposition()) {
                policies.push(p);
            }
        }
        (policies.len() > before).then(|| text.to_string())
    };
    if let Some(text) = added {
        cx.with_host(|h, d| h.csp_added(d, &text));
    }
}

/// Tras quitar `node` de `parent`.
pub(crate) fn after_remove(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, was_connected: bool) -> Res<()> {
    if cx.doc().element(node).is_some_and(|e| e.is_html("source")) {
        picture_changed(cx, rt, parent)?;
    }
    crate::forms::options_changed(cx, rt, parent, node);
    if cx.doc().element(node).is_some_and(|e| e.is_html("track")) {
        (crate::areas::areas().media_track_moved)(cx, rt, node, parent)?;
    }
    if !was_connected {
        return Ok(());
    }
    if cx.doc().element(parent).is_some_and(|e| e.is_style()) {
        cx.with_host(|h, d| h.resource_element_changed(d, parent));
    }
    crate::custom::after_remove(cx, rt, node);
    // Un marco que sale del documento pierde su ventana aunque se vuelva a insertar enseguida.
    crate::blank::close_disconnected(cx, rt);
    if !cx.page.borrow().popovers.is_empty() {
        crate::popover::removed(cx, rt)?;
    }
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
    if ns.is_none() && local == "popover" {
        crate::popover::attribute_changed(cx, rt, el)?;
    }
    if ns.is_none() && (local == "slot" || local == "name") {
        crate::shadow::slot_attribute_changed(cx, rt, el)?;
    }
    // La imagen de un `<image>`: `href`, o `xlink:href` si no lo hay, y `crossorigin`.
    if (local == "href" || local == "crossorigin") && {
        let d = cx.doc();
        d.element(el).is_some_and(|e| {
            is_svg_image(e)
                && match ns.as_ref().map(|a| a.as_str()).as_deref() {
                    None => true,
                    Some("http://www.w3.org/1999/xlink") => local == "href" && e.attr("href").is_none(),
                    Some(_) => false,
                }
        })
    } {
        image_changed(cx, rt, el, true)?;
    }
    if ns.is_some() {
        return Ok(());
    }
    let (name, html, present) = {
        let d = cx.doc();
        let Some(e) = d.element(el) else { return Ok(()) };
        (e.name.as_str(), e.namespace == Namespace::Html, crate::domcore::has_attr(&d, el, local))
    };
    let connected = || cx.doc().is_connected(el);
    if let Some(ty) = local.strip_prefix("on").map(crate::events::handler_type)
        && !ty.is_empty()
        && (crate::events::GLOBAL_HANDLERS.contains(&ty) || crate::events::WINDOW_HANDLERS.contains(&ty) || ty == "readystatechange")
    {
        let value = crate::domcore::get_attr(&cx.doc(), el, local);
        crate::events::attribute_handler_changed(cx, rt, el, ty, value.as_deref())?;
    }
    if !html {
        return Ok(());
    }
    match (&*name, local) {
        ("option", "selected") => {
            let parent = cx.doc().get(el).and_then(|x| x.parent());
            if let Some(parent) = parent {
                crate::forms::options_changed(cx, rt, parent, el);
            }
        }
        ("details", "open") if old.is_some() != present => {
            let (o, n) = if present { ("closed", "open") } else { ("open", "closed") };
            crate::eventloop::queue_toggle(cx, rt, el, o, n)?;
        }
        // Aunque no este en el documento: `new Audio(src)` se reproduce igual.
        ("audio" | "video", "src") if present => {
            (crate::areas::areas().media_unload)(cx, rt, el);
            // Antes de que nada pueda recogerlo: el recurso se elige al acabar el script.
            crate::areas::hold_media(cx, rt, el)?;
            cx.with_host(|h, d| {
                h.media_action(d, el, crate::host::MediaAction::Source);
            });
        }
        ("track", "src" | "default") => {
            let parent = cx.doc().get(el).and_then(|n| n.parent());
            if let Some(p) = parent {
                cx.with_host(|h, d| h.text_tracks_changed(d, p));
            }
        }
        ("meta", "content" | "http-equiv") => meta_policy(cx, el),
        ("script", "src") if connected() && old.is_none() && present => crate::scripts::on_connected(cx, rt, el)?,
        ("img", "src" | "srcset" | "sizes" | "crossorigin" | "referrerpolicy") => image_changed(cx, rt, el, true)?,
        ("source", "srcset" | "sizes" | "media" | "type") => {
            let parent = cx.doc().get(el).and_then(|n| n.parent());
            if let Some(p) = parent {
                picture_changed(cx, rt, p)?;
            }
        }
        // Un `<link>` al que se le pone el valor que ya tenia no se vuelve a pedir ni avisa otra vez,
        // como en Chrome: `onload="this.rel='stylesheet'"` entraria en bucle y `load` no llegaria.
        ("link", _) if old == crate::domcore::get_attr(&cx.doc(), el, local).as_deref() => {}
        ("iframe" | "frame", "src" | "srcdoc") if connected() && crate::blank::is_blank_frame(cx) => (crate::areas::areas().inner_frame)(cx, rt, Some(el))?,
        (n, "src" | "href" | "srcset" | "rel" | "media" | "type" | "disabled" | "data") if is_resource(n) && connected() => {
            cx.with_host(|h, d| h.resource_element_changed(d, el));
        }
        _ => {}
    }
    let _ = Tgt::Window;
    Ok(())
}

/// Cambiaron los `<source>` de `parent`: si es un `<picture>`, sus `<img>` vuelven a elegir.
fn picture_changed(cx: &Cx, rt: &mut Runtime, parent: NodeId) -> Res<()> {
    let images: Vec<NodeId> = {
        let d = cx.doc();
        if !d.element(parent).is_some_and(|e| e.is_html("picture")) {
            return Ok(());
        }
        d.children(parent).filter(|c| d.element(*c).is_some_and(|e| e.is_html("img"))).collect()
    };
    for i in images {
        image_changed(cx, rt, i, true)?;
    }
    Ok(())
}

/// La imagen de un `<img>` puede ser otra: rechaza los `decode()` que esperaban la anterior y
/// mantiene vivo el elemento mientras se carga, aunque nadie lo referencie.
fn image_changed(cx: &Cx, rt: &mut Runtime, el: NodeId, forced: bool) -> Res<()> {
    if forced {
        crate::eventloop::settle_decodes(cx, rt, el, false);
    }
    if !cx.doc().is_connected(el) {
        let w = cx.wrap(rt, el)?;
        let r = rt.root(w);
        cx.page.borrow_mut().ev.held_images.insert(el, r);
    }
    cx.with_host(|h, d| h.image_changed(d, el, forced));
    Ok(())
}

/// Las imagenes de un subarbol recien creado (marcado, clon) cargan aunque este separado, salvo
/// que su documento sea inerte: el contenido de una plantilla o un documento secundario.
pub(crate) fn detached_images(cx: &Cx, rt: &mut Runtime, root: NodeId) -> Res<()> {
    let found: Vec<NodeId> = {
        let d = cx.doc();
        if d.is_connected(root) {
            return Ok(());
        }
        let top = d.ancestors(root).last().unwrap_or(root);
        let inert = cx.s.borrow().template_of.contains_key(&top) || crate::document::doc_of(cx, &d, root) != d.root();
        if inert {
            return Ok(());
        }
        let wants = |n: &NodeId| {
            d.element(*n).is_some_and(|e| {
                e.is_html("img") && (e.attr("src").is_some() || e.attr("srcset").is_some()) || is_svg_image(e) && e.attributes.iter().any(|a| a.name == *"href")
            })
        };
        std::iter::once(root).chain(d.descendants(root)).filter(wants).collect()
    };
    for n in found {
        image_changed(cx, rt, n, false)?;
    }
    Ok(())
}

/// Cambio el texto directo de `parent`.
pub(crate) fn child_text_changed(cx: &Cx, rt: &mut Runtime, parent: NodeId) -> Res<()> {
    let (is_script, is_style, connected) = {
        let d = cx.doc();
        let e = d.element(parent);
        (e.is_some_and(|e| e.is_script()), e.is_some_and(|e| e.is_style()), d.is_connected(parent))
    };
    if is_style && connected {
        cx.with_host(|h, d| h.resource_element_changed(d, parent));
    }
    if is_script && connected {
        crate::scripts::on_connected(cx, rt, parent)?;
    }
    Ok(())
}
