//! `NodeList` y `HTMLCollection` (vivas o estaticas).
//!
//! `childNodes` y `children` no guardan lista: cuentan y avanzan sobre los hermanos con un
//! cursor. Las demas guardan la suya y la recalculan solo cuando cambia aquello de lo que
//! dependen (marcas por nodo de `rsm-dom`); entre cambios, `item(i)` y `length` cuestan O(1).

use crate::bind::{Cls, Reg, arg_str, to_u32};
use crate::cx::{Cx, Res};
use crate::domcore::get_attr;
use crate::obj::{NodeListData, ObjData};
use rsm_dom::{ChildCursor, DEP_CLASS, DEP_HREF, DEP_NAME, DEP_OWNER, Document, Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::{Cell, RefCell};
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
    /// `childNodes`.
    ChildNodes,
    /// `getElementsByName`.
    Name(Rc<str>),
    /// `control.labels`.
    Labels,
    /// `document[name]` y `window[name]` cuando hay varios.
    DocumentNamed(Rc<str>),
    WindowNamed(Rc<str>),
}

#[doc(hidden)] // interno de rsm-webapi
pub struct CollData {
    pub root: NodeId,
    pub kind: CollKind,
    /// Version y estado con que se calculo la lista, y la lista.
    cache: RefCell<(u64, u64, Vec<NodeId>)>,
    cursor: Cell<ChildCursor>,
    /// Version y numero de hijos, para no leer el nodo en cada `length`.
    count: Cell<(u64, u32)>,
}

impl CollData {
    fn new(root: NodeId, kind: CollKind) -> Box<Self> {
        Box::new(CollData { root, kind, cache: RefCell::default(), cursor: Cell::default(), count: Cell::default() })
    }
    /// La misma lista de hijos sobre `n`, sin lo ya calculado, y su interfaz (ver `transplant.rs`).
    pub(crate) fn moved(&self, n: NodeId) -> Option<(ObjData, &'static str)> {
        let class = match self.kind {
            CollKind::Children => "HTMLCollection",
            CollKind::ChildNodes => "NodeList",
            _ => return None,
        };
        Some((ObjData::Collection(CollData::new(n, self.kind.clone())), class))
    }
    /// Las que se leen de los hermanos: si cuentan solo elementos.
    fn siblings(&self) -> Option<bool> {
        match self.kind {
            CollKind::Children => Some(true),
            CollKind::ChildNodes => Some(false),
            _ => None,
        }
    }
    /// Donde pueden estar los controles de un formulario o las etiquetas de un control: en el
    /// formulario, salvo que algo apunte desde fuera (`form=`, `for=`).
    fn owned_scope(&self, d: &Document) -> NodeId {
        if self.kind == CollKind::FormElements && !d.has_outside_form_owners() { self.root } else { crate::domcore::root_of(d, self.root) }
    }
    /// La lista calculada en la version `at` sigue valiendo.
    fn valid(&self, d: &Document, at: u64, state: u64) -> bool {
        use CollKind as K;
        // La seleccion no esta en el arbol: cualquier cambio de uno u otra la recalcula.
        if at == 0 || self.kind == K::SelectedOptions {
            return at != 0 && at == d.version() && state == d.state_stamp();
        }
        let changed = |n| d.children_changed_since(n, at);
        // Las filas y opciones estan en los hijos y en los de sus secciones o grupos.
        let two_levels = |groups: &[&str]| {
            !changed(self.root) && d.children(self.root).all(|c| !d.element(c).is_some_and(|e| groups.iter().any(|g| e.is_html(g))) || !changed(c))
        };
        let subtree = |top, deps| !d.subtree_changed_since(top, at) && !d.attrs_changed_since(deps, at);
        match self.kind {
            // Dependen de `id` y `name`, sin marca propia: cualquier cambio las recalcula.
            K::DocumentNamed(_) | K::WindowNamed(_) => at == d.version(),
            K::Cells | K::Bodies => !changed(self.root),
            K::Rows => two_levels(&["thead", "tbody", "tfoot"]),
            K::Options => two_levels(&["optgroup"]),
            K::FormElements | K::Labels => subtree(self.owned_scope(d), DEP_OWNER),
            K::Class(_) => subtree(self.root, DEP_CLASS),
            K::Links => subtree(self.root, DEP_HREF),
            K::Anchors | K::Name(_) => subtree(self.root, DEP_NAME),
            _ => subtree(self.root, 0),
        }
    }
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
        CollKind::Name(name) => html && e.attr("name") == Some(name),
        CollKind::DocumentNamed(name) => rsm_dom::document_names(e, name),
        CollKind::WindowNamed(name) => rsm_dom::window_names(e, name),
        CollKind::ChildNodes | CollKind::Labels => false,
    }
}

fn cx_is_html_doc(cx: &Cx, d: &Document, n: NodeId) -> bool {
    crate::document::is_html_document(cx, d, n)
}

fn compute(cx: &Cx, d: &Document, c: &CollData) -> Vec<NodeId> {
    let root = c.root;
    let walked = Cell::new(0u64);
    let descendants = |top| d.descendants(top).inspect(|_| walked.set(walked.get() + 1)).filter(|&n| matches(cx, d, root, &c.kind, n));
    let out: Vec<NodeId> = match &c.kind {
        CollKind::ChildNodes => d.children(root).collect(),
        CollKind::Children | CollKind::Cells | CollKind::Bodies => d.children(root).filter(|&n| matches(cx, d, root, &c.kind, n)).collect(),
        CollKind::Rows => crate::forms::table_rows(d, root),
        CollKind::FormElements => {
            let mut v: Vec<NodeId> = descendants(c.owned_scope(d)).collect();
            v.retain(|&n| d.element(n).is_some_and(|e| !(e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")))));
            v
        }
        CollKind::Options | CollKind::SelectedOptions => {
            crate::forms::select_options(d, root).into_iter().filter(|&n| c.kind == CollKind::Options || crate::forms::option_selected(cx, d, n)).collect()
        }
        CollKind::Labels => crate::forms::labels_of(cx, d, root),
        _ => descendants(root).collect(),
    };
    d.note_walk(walked.get().max(out.len() as u64));
    out
}

fn with_items<R>(cx: &Cx, data: u64, f: impl FnOnce(&Document, &[NodeId]) -> R) -> Option<R> {
    let d = cx.doc();
    let s = cx.s.borrow();
    match s.objs.get(data)? {
        ObjData::Collection(c) => {
            // Las de hermanos solo se juntan para buscar por nombre o copiarlas enteras.
            if c.siblings().is_some() {
                return Some(f(&d, &compute(cx, &d, c)));
            }
            let stale = {
                let cache = c.cache.borrow();
                !c.valid(&d, cache.0, cache.1)
            };
            if stale {
                let (version, state) = (d.version(), d.state_stamp());
                d.mark_read();
                let items = compute(cx, &d, c);
                *c.cache.borrow_mut() = (version, state, items);
            }
            let cache = c.cache.borrow();
            Some(f(&d, &cache.2))
        }
        ObjData::NodeList(NodeListData::Static(items)) => Some(f(&d, items)),
        ObjData::NodeList(NodeListData::Empty) => Some(f(&d, &[])),
        _ => None,
    }
}

/// Elementos actuales de una coleccion o lista.
pub(crate) fn items(cx: &Cx, rt: &Runtime, v: Value) -> Option<Vec<NodeId>> {
    let d = cx.obj_data(rt, v)?;
    with_items(cx, d, |_, it| it.to_vec())
}

fn length(cx: &Cx, data: u64) -> u32 {
    if let Some(ObjData::Collection(c)) = cx.s.borrow().objs.get(data)
        && let Some(elements) = c.siblings()
    {
        let d = cx.doc();
        let (at, count) = c.count.get();
        if at == d.version() {
            return count;
        }
        let count = d.child_count(c.root, elements);
        c.count.set((d.version(), count));
        return count;
    }
    with_items(cx, data, |_, it| it.len() as u32).unwrap_or(0)
}
fn item(cx: &Cx, data: u64, i: u32) -> Option<NodeId> {
    if let Some(ObjData::Collection(c)) = cx.s.borrow().objs.get(data)
        && let Some(elements) = c.siblings()
    {
        return cx.doc().child_at(c.root, elements, i, &c.cursor);
    }
    with_items(cx, data, |_, it| it.get(i as usize).copied()).flatten()
}

/// Longitud y elemento `i` de una coleccion creada con [`cached_collection`].
pub(crate) fn len_of(cx: &Cx, rt: &Runtime, v: Value) -> u32 {
    cx.obj_data(rt, v).map_or(0, |d| length(cx, d))
}
pub(crate) fn item_of(cx: &Cx, rt: &Runtime, v: Value, i: u32) -> Option<NodeId> {
    cx.obj_data(rt, v).and_then(|d| item(cx, d, i))
}

fn named(cx: &Cx, data: u64, name: &str) -> Option<NodeId> {
    if name.is_empty() {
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
    static_list_of(cx, rt, "NodeList", nodes, pin)
}

/// Lista estatica de clase `class` que mantiene vivos sus nodos. Con `pin`, todos estan en su arbol.
fn static_list_of(cx: &Cx, rt: &mut Runtime, class: &'static str, nodes: &[NodeId], pin: Option<NodeId>) -> Res<Value> {
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::NodeList(NodeListData::Static(nodes.into())))?;
    if let Some(p) = pin.or_else(|| nodes.first().copied()) {
        let root = cx.tree_root(p);
        let k = cx.keeper_for(rt, root)?;
        cx.slot_set(rt, v, "pin", k)?;
        if !nodes.is_empty() {
            cx.hold_list(rt, v, nodes, root, pin.is_none())?;
        }
    }
    Ok(v)
}
pub(crate) fn static_list(cx: &Cx, rt: &mut Runtime, nodes: &[NodeId]) -> Res<Value> {
    static_list_pinned(cx, rt, nodes, None)
}
/// `NodeList` viva sobre `owner`, que la conserva.
pub(crate) fn live_list(cx: &Cx, rt: &mut Runtime, owner: NodeId, kind: CollKind) -> Res<Value> {
    let c = cx.c().get("NodeList");
    let v = cx.new_obj(rt, c, ObjData::Collection(CollData::new(owner, kind)))?;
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
    let v = cx.new_obj(rt, c, ObjData::Collection(CollData::new(root, kind)))?;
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
    let v = cx.new_obj(rt, c, ObjData::Collection(CollData::new(doc, CollKind::Tag("*".into()))))?;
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
        .movable()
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
        .movable()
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
        _ => static_list_of(cx, rt, "RadioNodeList", &found, None),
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
    rt.eval_internal(
        "(() => { const A = Array.prototype, d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: typeof k === 'string' });\
         for (const C of [NodeList, RadioNodeList]) { const p = C.prototype; d(p, 'forEach', A.forEach); d(p, 'entries', A.entries); d(p, 'keys', A.keys); d(p, 'values', A.values); d(p, Symbol.iterator, A.values); }\
         for (const C of [HTMLCollection, typeof DOMRectList === 'function' && DOMRectList].filter(Boolean)) d(C.prototype, Symbol.iterator, A.values); })()",
        "rsm:colecciones",
    )?;
    Ok(())
}

pub(crate) fn _unused(_: &NodeData) {}
