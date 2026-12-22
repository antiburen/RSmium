//! `NodeList` y `HTMLCollection` (vivas o estaticas).
//!
//! Las colecciones vivas se recalculan cuando cambia la version del documento;
//! entre cambios, `item(i)` y `length` cuestan O(1).

use crate::bind::{Cls, Reg, arg_str, to_u32};
use crate::cx::{Cx, Res};
use crate::domcore::get_attr;
use crate::obj::{NodeListData, ObjData};
use rsm_dom::{Document, Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, PartialEq)]
#[doc(hidden)] // interno de rsm-webapi
pub enum CollKind {
    /// Hijos elemento.
    Children,
    /// `getElementsByTagName` (nombre ya tal cual; se compara en minusculas para HTML).
    Tag(Rc<str>),
    TagNs(Option<Rc<str>>, Rc<str>),
    Class(Rc<[String]>),
    Forms,
    Images,
    Links,
    Scripts,
    Embeds,
    Anchors,
    FormElements,
    Options,
    SelectedOptions,
    Rows,
    Bodies,
    Cells,
    Areas,
    DatalistOptions,
    FieldsetElements,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct CollData {
    pub root: NodeId,
    pub kind: CollKind,
    cache: RefCell<(u64, Vec<NodeId>)>,
}

fn matches(cx: &Cx, d: &Document, root: NodeId, kind: &CollKind, n: NodeId) -> bool {
    let Some(e) = d.element(n) else { return false };
    let html = e.namespace == Namespace::Html;
    let name = e.name.as_str();
    match kind {
        CollKind::Children => true,
        CollKind::Tag(t) => {
            if &**t == "*" {
                return true;
            }
            let q = crate::element::qualified_name(cx, d, n);
            if html && cx_is_html_doc(cx, d, n) { *q == t.to_ascii_lowercase() } else { *q == **t }
        }
        CollKind::TagNs(ns, local) => {
            let ens = crate::element::namespace_uri(cx, d, n);
            let ns_ok = match ns.as_deref() {
                Some("*") => true,
                Some(x) => ens.as_deref() == Some(x),
                None => ens.is_none(),
            };
            ns_ok && (&**local == "*" || *name == **local)
        }
        CollKind::Class(classes) => {
            if classes.is_empty() {
                return false;
            }
            let quirks = d.quirks_mode == rsm_dom::QuirksMode::Quirks;
            let have: Vec<&str> = e.classes().collect();
            classes.iter().all(|c| have.iter().any(|h| if quirks { h.eq_ignore_ascii_case(c) } else { h == c }))
        }
        CollKind::Forms => html && *name == *"form",
        CollKind::Images => html && *name == *"img",
        CollKind::Links => html && (*name == *"a" || *name == *"area") && e.attr("href").is_some(),
        CollKind::Scripts => html && *name == *"script",
        CollKind::Embeds => html && *name == *"embed",
        CollKind::Anchors => html && *name == *"a" && e.attr("name").is_some(),
        CollKind::FormElements => crate::forms::is_listed(d, n) && crate::forms::form_owner(cx, d, n) == Some(root),
        CollKind::Options => html && *name == *"option",
        CollKind::SelectedOptions => html && *name == *"option" && crate::forms::option_selected(cx, d, n),
        CollKind::Rows => html && *name == *"tr",
        CollKind::Bodies => html && *name == *"tbody",
        CollKind::Cells => html && (*name == *"td" || *name == *"th"),
        CollKind::Areas => html && *name == *"area",
        CollKind::DatalistOptions => html && *name == *"option",
        CollKind::FieldsetElements => crate::forms::is_listed(d, n),
    }
}

fn cx_is_html_doc(cx: &Cx, d: &Document, n: NodeId) -> bool {
    crate::document::is_html_document(cx, d, n)
}

fn compute(cx: &Cx, d: &Document, c: &CollData) -> Vec<NodeId> {
    let root = c.root;
    match &c.kind {
        CollKind::Children => d.children(root).filter(|&n| d.element(n).is_some()).collect(),
        CollKind::Rows => crate::forms::table_rows(d, root),
        CollKind::Cells => d.children(root).filter(|&n| matches(cx, d, root, &c.kind, n)).collect(),
        CollKind::Bodies => d.children(root).filter(|&n| matches(cx, d, root, &c.kind, n)).collect(),
        CollKind::FormElements => {
            // Los controles asociados con `form=` pueden estar fuera del formulario.
            let top = crate::domcore::root_of(d, root);
            let mut v: Vec<NodeId> = d.descendants(top).filter(|&n| matches(cx, d, root, &c.kind, n)).collect();
            v.retain(|&n| d.element(n).is_some_and(|e| !(e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")))));
            v
        }
        CollKind::Options | CollKind::SelectedOptions => {
            crate::forms::select_options(d, root).into_iter().filter(|&n| c.kind == CollKind::Options || crate::forms::option_selected(cx, d, n)).collect()
        }
        _ => d.descendants(root).filter(|&n| matches(cx, d, root, &c.kind, n)).collect(),
    }
}

fn with_items<R>(cx: &Cx, data: u64, f: impl FnOnce(&Document, &[NodeId]) -> R) -> Option<R> {
    let d = cx.doc();
    let s = cx.s.borrow();
    match s.objs.get(data)? {
        ObjData::Collection(c) => {
            let v = d.version();
            {
                let cache = c.cache.borrow();
                if cache.0 == v && v != 0 {
                    return Some(f(&d, &cache.1));
                }
            }
            let items = compute(cx, &d, c);
            *c.cache.borrow_mut() = (v, items);
            let cache = c.cache.borrow();
            Some(f(&d, &cache.1))
        }
        ObjData::NodeList(l) => match l {
            NodeListData::Static(items) => Some(f(&d, items)),
            NodeListData::Children(p) => {
                let v: Vec<NodeId> = d.children(*p).collect();
                Some(f(&d, &v))
            }
            NodeListData::ByName(root, name) => {
                let v: Vec<NodeId> =
                    d.descendants(*root).filter(|&n| d.element(n).is_some_and(|e| e.namespace == Namespace::Html && e.attr("name") == Some(name))).collect();
                Some(f(&d, &v))
            }
            NodeListData::Labels(ctrl) => {
                let v = crate::forms::labels_of(cx, &d, *ctrl);
                Some(f(&d, &v))
            }
            NodeListData::Empty => Some(f(&d, &[])),
        },
        _ => None,
    }
}

/// Elementos actuales de una coleccion o lista.
pub(crate) fn items(cx: &Cx, rt: &Runtime, v: Value) -> Option<Vec<NodeId>> {
    let d = cx.obj_data(rt, v)?;
    with_items(cx, d, |_, it| it.to_vec())
}

fn length(cx: &Cx, data: u64) -> u32 {
    if let Some(ObjData::NodeList(NodeListData::Children(p))) = cx.s.borrow().objs.get(data) {
        return cx.doc().children(*p).count() as u32;
    }
    with_items(cx, data, |_, it| it.len() as u32).unwrap_or(0)
}
fn item(cx: &Cx, data: u64, i: u32) -> Option<NodeId> {
    if let Some(ObjData::NodeList(NodeListData::Children(p))) = cx.s.borrow().objs.get(data) {
        return cx.doc().children(*p).nth(i as usize);
    }
    with_items(cx, data, |_, it| it.get(i as usize).copied()).flatten()
}

fn named(cx: &Cx, data: u64, name: &str) -> Option<NodeId> {
    // Los miembros de la interfaz no los tapa un elemento con ese `id` o `name`; ademas,
    // `length` se lee en cada vuelta de cada bucle y buscarlo recorria la coleccion entera.
    if matches!(name, "" | "length" | "item" | "namedItem" | "constructor") {
        return None;
    }
    with_items(cx, data, |d, it| {
        it.iter().copied().find(|&n| {
            let Some(e) = d.element(n) else { return false };
            e.attr("id") == Some(name) || (e.namespace == Namespace::Html && e.attr("name") == Some(name))
        })
    })
    .flatten()
}

fn names(cx: &Cx, data: u64) -> Vec<String> {
    with_items(cx, data, |d, it| {
        let mut out: Vec<String> = Vec::new();
        for &n in it {
            let Some(e) = d.element(n) else { continue };
            if let Some(id) = e.attr("id").filter(|x| !x.is_empty())
                && !out.iter().any(|x| x == id)
            {
                out.push(id.to_string());
            }
            if e.namespace == Namespace::Html
                && let Some(nm) = e.attr("name").filter(|x| !x.is_empty())
                && !out.iter().any(|x| x == nm)
            {
                out.push(nm.to_string());
            }
        }
        out
    })
    .unwrap_or_default()
}

fn this_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if matches!(cx.s.borrow().objs.get(d), Some(ObjData::NodeList(_) | ObjData::Collection(_))) => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `NodeList` estatica. `pin` es un nodo cuyo arbol debe seguir vivo mientras
/// viva la lista.
pub(crate) fn static_list_pinned(cx: &Cx, rt: &mut Runtime, nodes: &[NodeId], pin: Option<NodeId>) -> Res<Value> {
    let c = cx.c().get("NodeList");
    let v = cx.new_obj(rt, c, ObjData::NodeList(NodeListData::Static(nodes.into())))?;
    if let Some(p) = pin.or_else(|| nodes.first().copied()) {
        let root = cx.tree_root(p);
        let k = cx.keeper_for(rt, root)?;
        cx.slot_set(rt, v, "pin", k)?;
    }
    Ok(v)
}
pub(crate) fn static_list(cx: &Cx, rt: &mut Runtime, nodes: &[NodeId]) -> Res<Value> {
    static_list_pinned(cx, rt, nodes, None)
}
/// `NodeList` viva; `owner` es el nodo que la conserva.
pub(crate) fn live_list(cx: &Cx, rt: &mut Runtime, owner: NodeId, data: NodeListData) -> Res<Value> {
    let c = cx.c().get("NodeList");
    let v = cx.new_obj(rt, c, ObjData::NodeList(data))?;
    let w = cx.wrap(rt, owner)?;
    cx.slot_set(rt, v, "owner", w)?;
    Ok(v)
}
/// `HTMLCollection` viva (o `HTMLFormControlsCollection`/`HTMLOptionsCollection`).
pub(crate) fn collection(cx: &Cx, rt: &mut Runtime, root: NodeId, kind: CollKind) -> Res<Value> {
    let class = match kind {
        CollKind::FormElements => "HTMLFormControlsCollection",
        CollKind::Options => "HTMLOptionsCollection",
        _ => "HTMLCollection",
    };
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::Collection(Box::new(CollData { root, kind, cache: RefCell::new((0, Vec::new())) })))?;
    let w = cx.wrap(rt, root)?;
    cx.slot_set(rt, v, "owner", w)?;
    Ok(v)
}
/// `document.all`: todos los elementos del documento, en un objeto que emula `undefined`
/// (`typeof document.all == 'undefined'`, falso en condiciones) como en los navegadores. Hay
/// codigo que lo usa como centinela, como el saneador de plantillas de Polymer de YouTube
/// (`!v && v !== document.all`).
pub(crate) fn all_collection(cx: &Cx, rt: &mut Runtime, doc: NodeId) -> HostResult {
    let w = cx.wrap(rt, doc)?;
    let v = cx.slot_get(rt, w, "all")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("HTMLAllCollection");
    let v = cx.new_obj(rt, c, ObjData::Collection(Box::new(CollData { root: doc, kind: CollKind::Tag("*".into()), cache: RefCell::new((0, Vec::new())) })))?;
    cx.slot_set(rt, v, "owner", w)?;
    rt.set_emulates_undefined(v);
    cx.slot_set(rt, w, "all", v)?;
    Ok(v)
}

/// Coleccion cacheada en una ranura del nodo raiz (misma identidad en cada acceso).
pub(crate) fn cached_collection(cx: &Cx, rt: &mut Runtime, root: NodeId, key: &str, kind: CollKind) -> HostResult {
    let w = cx.wrap(rt, root)?;
    let v = cx.slot_get(rt, w, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = collection(cx, rt, root, kind)?;
    cx.slot_set(rt, w, key, c)?;
    Ok(c)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "NodeList")
        .getter("length", |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            Ok(Value::number(length(cx, d) as f64))
        })
        .method("item", 1, |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            let n = item(cx, d, i);
            cx.wrap_opt(rt, n)
        })
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .obj(rt, reg);
    let coll = Cls::new(cx, "HTMLCollection")
        .getter("length", |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            Ok(Value::number(length(cx, d) as f64))
        })
        .method("item", 1, |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            let n = item(cx, d, i);
            cx.wrap_opt(rt, n)
        })
        .method("namedItem", 1, |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let n = named(cx, d, &name);
            cx.wrap_opt(rt, n)
        })
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .named_getter(|cx, rt, d, name| match named(cx, d, name) {
            Some(n) => cx.wrap(rt, n).map(Some),
            None => Ok(None),
        })
        .named_enum(|cx, _, d| names(cx, d))
        .obj(rt, reg);
    // Sin `[[Call]]`: `document.all(0)` no se admite.
    Cls::new(cx, "HTMLAllCollection")
        .getter("length", |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            Ok(Value::number(length(cx, d) as f64))
        })
        .method("item", 0, |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            let v = call.arg(0);
            if v.is_undefined() {
                return Ok(Value::NULL);
            }
            let s = crate::bind::to_str(cx, rt, v)?;
            let n = match s.parse::<u32>() {
                Ok(i) if i.to_string() == s => item(cx, d, i),
                _ => named(cx, d, &s),
            };
            cx.wrap_opt(rt, n)
        })
        .method("namedItem", 1, |cx, rt, call| {
            let d = this_data(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let n = named(cx, d, &name);
            cx.wrap_opt(rt, n)
        })
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .named_getter(|cx, rt, d, name| match named(cx, d, name) {
            Some(n) => cx.wrap(rt, n).map(Some),
            None => Ok(None),
        })
        .named_enum(|cx, _, d| names(cx, d))
        .obj(rt, reg);
    Cls::new(cx, "HTMLFormControlsCollection")
        .parent(coll)
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .method("namedItem", 1, form_named_item)
        .named_getter(|cx, rt, d, name| {
            let v = form_named(cx, rt, d, name)?;
            Ok((!v.is_undefined() && !v.is_null()).then_some(v))
        })
        .obj(rt, reg);
    Cls::new(cx, "RadioNodeList")
        .parent(reg.get("NodeList"))
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .accessor(
            "value",
            |cx, rt, call| {
                let items = items(cx, rt, call.this).unwrap_or_default();
                let d = cx.doc();
                for n in items {
                    if d.element(n).is_some_and(|e| e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio")))
                        && crate::forms::checked(cx, &d, n)
                    {
                        let v = get_attr(&d, n, "value").unwrap_or_else(|| "on".into());
                        drop(d);
                        return crate::bind::sv(rt, &v);
                    }
                }
                drop(d);
                crate::bind::sv(rt, "")
            },
            |cx, rt, call| {
                let want = arg_str(cx, rt, call, 0)?;
                let items = items(cx, rt, call.this).unwrap_or_default();
                let target = {
                    let d = cx.doc();
                    items.into_iter().find(|&n| {
                        d.element(n).is_some_and(|e| e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio")))
                            && get_attr(&d, n, "value").unwrap_or_else(|| "on".into()) == want
                    })
                };
                if let Some(n) = target {
                    crate::forms::set_checked(cx, rt, n, true)?;
                }
                crate::cx::UNDEF
            },
        )
        .obj(rt, reg);
    Cls::new(cx, "HTMLOptionsCollection")
        .parent(coll)
        .accessor(
            "length",
            |cx, rt, call| {
                let d = this_data(cx, rt, call)?;
                Ok(Value::number(length(cx, d) as f64))
            },
            crate::forms::options_set_length,
        )
        .accessor("selectedIndex", crate::forms::options_selected_index_get, crate::forms::options_selected_index_set)
        .method("add", 2, crate::forms::options_add)
        .method("remove", 1, crate::forms::options_remove)
        .indexed_setter(crate::forms::options_index_set)
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .named_getter(|cx, rt, d, name| match named(cx, d, name) {
            Some(n) => cx.wrap(rt, n).map(Some),
            None => Ok(None),
        })
        .obj(rt, reg);
    Ok(())
}

fn form_named(cx: &Cx, rt: &mut Runtime, data: u64, name: &str) -> Res<Value> {
    if name.is_empty() {
        return Ok(Value::UNDEFINED);
    }
    let found: Vec<NodeId> = with_items(cx, data, |d, it| {
        it.iter().copied().filter(|&n| d.element(n).is_some_and(|e| e.attr("id") == Some(name) || e.attr("name") == Some(name))).collect()
    })
    .unwrap_or_default();
    match found.len() {
        0 => Ok(Value::UNDEFINED),
        1 => cx.wrap(rt, found[0]),
        _ => {
            let c = cx.c().get("RadioNodeList");
            let v = cx.new_obj(rt, c, ObjData::NodeList(NodeListData::Static(found.as_slice().into())))?;
            if let Some(&f) = found.first() {
                let root = cx.tree_root(f);
                let k = cx.keeper_for(rt, root)?;
                cx.slot_set(rt, v, "pin", k)?;
            }
            Ok(v)
        }
    }
}

fn form_named_item(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_data(cx, rt, call)?;
    let name = arg_str(cx, rt, call, 0)?;
    let v = form_named(cx, rt, d, &name)?;
    Ok(if v.is_undefined() { Value::NULL } else { v })
}

/// Instala iteradores y `forEach` copiando los de `Array.prototype`.
pub(crate) fn install(rt: &mut Runtime) -> Result<(), rsm_js::JsError> {
    rt.eval(
        "(() => { const A = Array.prototype, d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: typeof k === 'string' });\
         for (const C of [NodeList, RadioNodeList]) { const p = C.prototype; d(p, 'forEach', A.forEach); d(p, 'entries', A.entries); d(p, 'keys', A.keys); d(p, 'values', A.values); d(p, Symbol.iterator, A.values); }\
         for (const C of [HTMLCollection, typeof DOMRectList === 'function' && DOMRectList].filter(Boolean)) d(C.prototype, Symbol.iterator, A.values); })()",
        "colecciones",
    )?;
    Ok(())
}

pub(crate) fn _unused(_: &NodeData) {}
