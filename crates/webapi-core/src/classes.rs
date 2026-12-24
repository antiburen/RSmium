//! Registro de todas las clases y eleccion de la clase de cada nodo.

use crate::bind::{Cls, Reg};
use crate::cx::{Cx, Res};
use rsm_dom::FastMap;
use rsm_dom::{Document, Namespace, NodeData, NodeId};
use rsm_js::{ClassId, Runtime, Value};
use std::rc::Rc;

#[doc(hidden)] // interno de rsm-webapi
pub struct Classes {
    pub keeper: ClassId,
    pub(crate) by_name: FastMap<String, ClassId>,
    tags: FastMap<&'static str, ClassId>,
    /// `HTMLElement` y `HTMLUnknownElement`: los de las etiquetas sin interfaz propia.
    plain: ClassId,
    unknown: ClassId,
}

impl Classes {
    pub fn get(&self, name: &str) -> ClassId {
        match self.by_name.get(name) {
            Some(c) => *c,
            None => self.keeper,
        }
    }
}

/// Constantes numericas en el constructor y el prototipo.
#[doc(hidden)] // interno de rsm-webapi
pub fn constants(rt: &mut Runtime, class: ClassId, list: &[(&str, u16)]) -> Res<()> {
    let list: Vec<(Box<str>, u16)> = list.iter().map(|&(n, v)| (n.into(), v)).collect();
    rt.when_built(class, move |rt, ctor, proto| {
        for (n, v) in list {
            // En objetos recien hechos no puede fallar.
            let _ = rt.define_constant(ctor, &n, Value::number(f64::from(v)));
            let _ = rt.define_constant(proto, &n, Value::number(f64::from(v)));
        }
    });
    Ok(())
}

/// Elementos HTML conocidos sin interfaz propia (no son `HTMLUnknownElement`).
const KNOWN_PLAIN: &[&str] = &[
    "abbr",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "cite",
    "code",
    "dd",
    "dfn",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "i",
    "kbd",
    "main",
    "mark",
    "nav",
    "noscript",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "search",
    "section",
    "small",
    "strong",
    "sub",
    "summary",
    "sup",
    "u",
    "var",
    "wbr",
    "acronym",
    "basefont",
    "big",
    "center",
    "nobr",
    "noembed",
    "noframes",
    "plaintext",
    "rb",
    "rtc",
    "strike",
    "tt",
    "listing",
    "xmp",
    "menuitem",
    "slot",
];

/// Interfaz de un elemento HTML con ese nombre local.
pub(crate) fn html_interface(cx: &Cx, name: &str) -> ClassId {
    let c = cx.c();
    if let Some(id) = c.tags.get(name) {
        return *id;
    }
    if name == "slot" {
        return c.get("HTMLSlotElement");
    }
    if name.contains('-') || KNOWN_PLAIN.contains(&name) { c.get("HTMLElement") } else { c.get("HTMLUnknownElement") }
}

pub(crate) fn class_for_node(cx: &Cx, d: &Document, n: NodeId) -> ClassId {
    let c = cx.c();
    match d.get(n).map(|x| &x.data) {
        Some(NodeData::Element(e)) => {
            let other = cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.other_ns.is_some());
            if other {
                return c.get("Element");
            }
            let name = e.name.as_str();
            match e.namespace {
                Namespace::Other => c.get("Element"),
                Namespace::Html => {
                    if let Some(id) = c.tags.get(&*name) {
                        return *id;
                    }
                    if *name == *"slot" {
                        return c.get("HTMLSlotElement");
                    }
                    if name.contains('-') || KNOWN_PLAIN.contains(&&*name) { c.plain } else { c.unknown }
                }
                Namespace::Svg => crate::elements::svg_interface(&name).map_or_else(|| c.get("SVGElement"), |i| c.get(i)),
                Namespace::MathMl => c.get("MathMLElement"),
            }
        }
        Some(NodeData::Text(_)) => c.get("Text"),
        Some(NodeData::Comment(_)) => c.get("Comment"),
        Some(NodeData::ProcessingInstruction { .. }) => c.get("ProcessingInstruction"),
        Some(NodeData::Doctype { .. }) => c.get("DocumentType"),
        Some(NodeData::DocumentFragment) if d.is_shadow_root(n) => c.get("ShadowRoot"),
        Some(NodeData::DocumentFragment) => c.get("DocumentFragment"),
        Some(NodeData::Document) => {
            if n == d.root() {
                if cx.page.borrow().content_type.contains("xml") { c.get("XMLDocument") } else { c.get("HTMLDocument") }
            } else {
                match cx.s.borrow().docs.get(&n) {
                    Some(i) if i.html => c.get("HTMLDocument"),
                    Some(_) => c.get("XMLDocument"),
                    None => c.get("Document"),
                }
            }
        }
        None => c.get("Node"),
    }
}

/// Registra todas las clases. Devuelve el registro final.
pub(crate) fn register_all(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<Classes> {
    let mut reg = Reg::default();
    let keeper = Cls::new(cx, "RsmKeeper").plain(rt, &mut reg);
    let g = rt.global_object();
    let _ = rt.delete_property(g, "RsmKeeper");
    crate::exc::register(cx, rt, &mut reg)?;
    crate::events::register(cx, rt, &mut reg)?;
    crate::node::register(cx, rt, &mut reg)?;
    crate::attrs::register(cx, rt, &mut reg)?;
    crate::element::register(cx, rt, &mut reg)?;
    crate::forms::register(cx, rt, &mut reg)?;
    let tags = crate::elements::register(cx, rt, &mut reg)?;
    (crate::areas::areas().media_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().mse_register)(cx, rt, &mut reg)?;
    crate::document::register(cx, rt, &mut reg)?;
    crate::collections::register(cx, rt, &mut reg)?;
    crate::mutation::register(cx, rt, &mut reg)?;
    crate::range::register(cx, rt, &mut reg)?;
    (crate::areas::areas().traversal_register)(cx, rt, &mut reg)?;
    crate::geometry::register(cx, rt, &mut reg)?;
    (crate::areas::areas().cssom_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().markup_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().dom_register)(cx, rt, &mut reg)?;
    crate::eventloop::register(cx, rt, &mut reg)?;
    (crate::areas::areas().observers_register)(cx, rt, &mut reg)?;
    crate::data::register(cx, rt, &mut reg)?;
    (crate::areas::areas().files_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().net_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().websocket_register)(cx, rt, &mut reg)?;
    crate::window_api::register(cx, rt, &mut reg)?;
    crate::worker::register(cx, rt, &mut reg)?;
    (crate::areas::areas().canvas_register)(cx, rt, &mut reg)?;
    (crate::areas::areas().webgl_register)(cx, rt, &mut reg)?;
    crate::custom::register(cx, rt, &mut reg)?;
    crate::shadow::register(cx, rt, &mut reg)?;
    crate::extras::register(cx, rt, &mut reg)?;
    (crate::areas::areas().frames_register)(cx, rt)?;
    crate::origin_api::register(cx, rt, &mut reg)?;
    (crate::areas::areas().animation_register)(cx, rt, &mut reg)?;
    crate::window_api::finish_realm(cx, rt)?;
    let mut c = Classes { keeper, by_name: reg.by_name.into_iter().collect(), tags: tags.into_iter().collect(), plain: keeper, unknown: keeper };
    (c.plain, c.unknown) = (c.get("HTMLElement"), c.get("HTMLUnknownElement"));
    Ok(c)
}
