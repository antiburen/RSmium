//! Construccion del arbol (HTML Standard 13.2.6): modos de insercion, pila de elementos
//! abiertos, lista de elementos de formato activos, foster parenting, agencia de adopcion y
//! contenido foraneo.
//!
//! El constructor no posee el documento: cada llamada recibe `&mut Document`. Los datos que
//! necesita de cada elemento abierto (espacio de nombres, nombre) se guardan en la propia pila,
//! asi que un script que mueva o libere nodos no puede provocar un panic.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use rsm_dom::{
    Atom, Attribute, Document, Element, Namespace, NodeData, NodeId, QuirksMode, ShadowMode, ShadowRoot, XLINK_NAMESPACE, XML_NAMESPACE, XMLNS_NAMESPACE,
};

use crate::tags::{N, adjust_foreign_attr, adjust_svg_attr, adjust_svg_tag};
use crate::tokenizer::{Attr, Doctype, State, Tag, Token};

/// Profundidad maxima de la pila de elementos abiertos (y por tanto del arbol de elementos),
/// como `kMaximumHTMLParserDOMTreeDepth` de Chromium. Al llegar al limite el nodo actual se
/// cierra antes de abrir otro, de modo que el contenido mas profundo queda como hermano.
pub const MAX_DEPTH: usize = 512;

/// Entradas maximas de la lista de elementos de formato activos. Por encima se descarta la
/// mas antigua; solo afecta a documentos con cientos de elementos de formato sin cerrar.
pub const MAX_ACTIVE_FORMATTING: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// Aviso para el integrador.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Notification {
    /// Elemento recien insertado en el documento (no se avisa dentro de `<template>`).
    ElementInserted(NodeId),
    /// Elemento que sale de la pila de elementos abiertos: sus hijos estan completos.
    ElementClosed(NodeId),
}

/// Cambio que el parser hizo en los hijos de `parent`, con los hermanos de ese momento (para
/// los registros `childList` de `MutationObserver`). Solo se anotan con
/// [`crate::Parser::set_record_insertions`]; el texto que se anade a un nodo de texto ya
/// insertado no cuenta (como en Chrome, no genera registros).
///
/// Casi siempre es un nodo nuevo (`node`). Al rehacer un `<selectedcontent>` es un cambio de
/// todos sus hijos (`node` vacio): los quitados (`removed`) quedan separados, sin liberar, y los
/// libera quien recoge la lista.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Insertion {
    pub parent: NodeId,
    pub node: Option<NodeId>,
    pub added: Vec<NodeId>,
    pub removed: Vec<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
}

#[derive(Clone, Debug)]
struct Entry {
    id: NodeId,
    ns: Namespace,
    local: N,
    name: Atom,
    /// `annotation-xml` con `encoding` text/html o application/xhtml+xml.
    html_annotation: bool,
}

impl Entry {
    fn is(&self, n: N) -> bool {
        self.ns == Namespace::Html && self.local == n
    }

    fn is_any(&self, ns: &[N]) -> bool {
        self.ns == Namespace::Html && ns.contains(&self.local)
    }

    fn is_mathml_text_ip(&self) -> bool {
        self.ns == Namespace::MathMl && matches!(self.local, N::Mi | N::Mo | N::Mn | N::Ms | N::Mtext)
    }

    fn is_html_ip(&self) -> bool {
        match self.ns {
            Namespace::MathMl => self.html_annotation,
            Namespace::Svg => matches!(self.local, N::ForeignObject | N::Desc | N::Title),
            Namespace::Html | Namespace::Other => false,
        }
    }

    fn is_special(&self) -> bool {
        match self.ns {
            Namespace::Html => self.local.is_special_html(),
            Namespace::MathMl => {
                matches!(self.local, N::Mi | N::Mo | N::Mn | N::Ms | N::Mtext | N::AnnotationXml)
            }
            Namespace::Svg => matches!(self.local, N::ForeignObject | N::Desc | N::Title),
            // El parser de HTML no crea ninguno.
            Namespace::Other => false,
        }
    }

    fn is_scope_boundary(&self) -> bool {
        match self.ns {
            Namespace::Html => {
                matches!(self.local, N::Applet | N::Caption | N::Html | N::Table | N::Td | N::Th | N::Marquee | N::Object | N::Select | N::Template)
            }
            _ => self.is_special(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

#[derive(Clone, Debug)]
enum Fmt {
    Marker,
    El { id: NodeId, tag: Tag },
}

struct PendingText {
    parent: NodeId,
    reference: Option<NodeId>,
    text: String,
}

const WS: &[char] = &['\t', '\n', '\x0C', '\r', ' '];

fn is_ws(c: char) -> bool {
    WS.contains(&c)
}

/// Separa el prefijo de espacios de una tirada de caracteres.
fn split_ws(s: String) -> (String, String) {
    let n = s.find(|c| !is_ws(c)).unwrap_or(s.len());
    if n == s.len() {
        return (s, String::new());
    }
    let rest = s[n..].to_owned();
    let mut ws = s;
    ws.truncate(n);
    (ws, rest)
}

fn synthetic(name: &str) -> Tag {
    Tag { name: name.to_owned(), attrs: Vec::new(), self_closing: false }
}

pub(crate) struct TreeBuilder {
    pub(crate) mode: Mode,
    original_mode: Mode,
    template_modes: Vec<Mode>,
    stack: Vec<Entry>,
    in_stack: HashSet<NodeId>,
    counts: Vec<u32>,
    af: Vec<Fmt>,
    head: Option<NodeId>,
    form: Option<NodeId>,
    frameset_ok: bool,
    foster: bool,
    scripting: bool,
    iframe_srcdoc: bool,
    context: Option<Entry>,
    /// Raiz `html` provisional del analisis de fragmentos y el fragmento al que se redirige.
    fragment_root: Option<(NodeId, NodeId)>,
    pending_text: Option<PendingText>,
    table_text: String,
    ignore_lf: bool,
    pub(crate) stopped: bool,
    // Salidas para el controlador.
    pub(crate) tokenizer_state: Option<State>,
    pub(crate) script: Option<NodeId>,
    pub(crate) charset_request: Option<String>,
    pub(crate) notify: bool,
    pub(crate) notes: Vec<Notification>,
    /// Anotar las inserciones en `inserted`.
    pub(crate) record: bool,
    pub(crate) inserted: Vec<Insertion>,
    /// `select` con `selectedcontent`: (selectedcontent, opcion seleccionada).
    selects: HashMap<NodeId, (NodeId, Option<NodeId>)>,
    /// Opciones cerradas pendientes de reflejar en `selectedcontent`: (option, select).
    closed_options: Vec<(NodeId, NodeId)>,
    /// Plantillas `shadowrootmode` abiertas: su contenido es una raiz de sombra.
    shadow_templates: Vec<NodeId>,
    /// Plantillas declarativas ya cerradas, pendientes de liberar.
    finished_shadow_templates: Vec<NodeId>,
    /// Se admiten raices de sombra declarativas: si al cargar un documento, no con `innerHTML`.
    pub(crate) shadows: bool,
}

impl TreeBuilder {
    pub(crate) fn new(scripting: bool) -> Self {
        Self {
            mode: Mode::Initial,
            original_mode: Mode::Initial,
            template_modes: Vec::new(),
            stack: Vec::new(),
            in_stack: HashSet::new(),
            counts: vec![0; N::COUNT],
            af: Vec::new(),
            head: None,
            form: None,
            frameset_ok: true,
            foster: false,
            scripting,
            iframe_srcdoc: false,
            context: None,
            fragment_root: None,
            pending_text: None,
            table_text: String::new(),
            ignore_lf: false,
            stopped: false,
            tokenizer_state: None,
            script: None,
            charset_request: None,
            notify: false,
            notes: Vec::new(),
            record: false,
            inserted: Vec::new(),
            selects: HashMap::new(),
            closed_options: Vec::new(),
            shadow_templates: Vec::new(),
            finished_shadow_templates: Vec::new(),
            shadows: true,
        }
    }

    pub(crate) fn set_iframe_srcdoc(&mut self, v: bool) {
        self.iframe_srcdoc = v;
    }

    /// Prepara el analisis de un fragmento con `context` como elemento de contexto. Devuelve el
    /// `DocumentFragment` que recibira el resultado y el estado inicial del tokenizador.
    pub(crate) fn init_fragment(&mut self, doc: &mut Document, context: NodeId) -> (NodeId, State) {
        let ctx = match doc.element(context) {
            Some(e) => entry_for(context, e),
            None => Entry { id: context, ns: Namespace::Html, local: N::Body, name: Atom::new("body"), html_annotation: false },
        };
        let root = doc.create_element("html");
        let fragment = doc.create(NodeData::DocumentFragment);
        self.fragment_root = Some((root, fragment));
        self.push(Entry { id: root, ns: Namespace::Html, local: N::Html, name: Atom::new("html"), html_annotation: false });
        let state = if ctx.ns == Namespace::Html {
            match ctx.local {
                N::Title | N::Textarea => State::Rcdata,
                N::Style | N::Xmp | N::Iframe | N::Noembed | N::Noframes => State::Rawtext,
                N::Script => State::ScriptData,
                N::Noscript if self.scripting => State::Rawtext,
                N::Plaintext => State::Plaintext,
                _ => State::Data,
            }
        } else {
            State::Data
        };
        if ctx.is(N::Template) {
            self.template_modes.push(Mode::InTemplate);
        }
        // Puntero de formulario: el `form` mas cercano subiendo desde el contexto.
        let mut node = Some(context);
        while let Some(n) = node {
            crate::work::add(1);
            if doc.element(n).is_some_and(|e| e.is_html("form")) {
                self.form = Some(n);
                break;
            }
            node = doc.get(n).and_then(|x| x.parent());
        }
        self.context = Some(ctx);
        self.shadows = false;
        self.reset_insertion_mode();
        (fragment, state)
    }

    /// Termina un fragmento: libera la raiz provisional.
    pub(crate) fn finish_fragment(&mut self, doc: &mut Document) {
        self.flush_text(doc);
        if let Some((root, _)) = self.fragment_root {
            doc.free_subtree(root);
        }
        let mut left = std::mem::take(&mut self.finished_shadow_templates);
        left.append(&mut self.shadow_templates);
        self.free_templates(doc, left);
    }

    // ------------------------------------------------------------------ pila

    fn push(&mut self, e: Entry) {
        if e.ns == Namespace::Html {
            self.counts[e.local as usize] += 1;
        }
        self.in_stack.insert(e.id);
        self.stack.push(e);
    }

    fn forget(&mut self, e: &Entry) {
        if e.ns == Namespace::Html {
            let c = &mut self.counts[e.local as usize];
            *c = c.saturating_sub(1);
        }
        self.in_stack.remove(&e.id);
        if self.notify {
            self.notes.push(Notification::ElementClosed(e.id));
        }
        if e.is(N::Option)
            && !self.selects.is_empty()
            && let Some(sel) = crate::work::counted(&self.stack).rev().find(|x| x.is(N::Select))
        {
            self.closed_options.push((e.id, sel.id));
        }
    }

    /// Pasos de "hijos analizados" de `option`: si es la opcion seleccionada de un `select`
    /// con `selectedcontent`, se copia su contenido alli.
    fn update_selected_content(&mut self, doc: &mut Document) {
        for (option, select) in std::mem::take(&mut self.closed_options) {
            crate::work::add(1);
            let Some(&(content, selected)) = self.selects.get(&select) else { continue };
            if selected != Some(option) {
                continue;
            }
            let kids: Vec<NodeId> = doc.children(option).collect();
            let copies = kids
                .into_iter()
                .map(|k| {
                    crate::work::add(1);
                    clone_subtree(doc, k)
                })
                .collect();
            self.replace_selected_content(doc, content, copies);
        }
    }

    /// Una `option` entra en un `select` con `selectedcontent`: si pasa a ser la seleccionada,
    /// el contenido se vacia ya (como Chrome) y se rellena al cerrarse la opcion.
    fn option_inserted(&mut self, doc: &mut Document, option: NodeId, explicit: bool) {
        let Some(sel) = crate::work::counted(&self.stack).rev().find(|x| x.is(N::Select)).map(|x| x.id) else { return };
        let Some((content, selected)) = self.selects.get_mut(&sel) else { return };
        if !explicit && selected.is_some() {
            return;
        }
        *selected = Some(option);
        let content = *content;
        self.replace_selected_content(doc, content, Vec::new());
    }

    /// "Reemplazar todo" en `content`: un unico cambio con lo quitado y lo anadido.
    fn replace_selected_content(&mut self, doc: &mut Document, content: NodeId, copies: Vec<NodeId>) {
        let record = self.record && self.fragment_root.is_none() && !self.inside_template() && doc.is_connected(content);
        let mut removed = Vec::new();
        while let Some(c) = doc.get(content).and_then(|n| n.first_child()) {
            crate::work::add(1);
            if record {
                doc.detach(c);
                removed.push(c);
            } else {
                doc.free_subtree(c);
            }
        }
        let mut added = Vec::new();
        for copy in copies {
            if doc.append(content, copy).is_err() {
                doc.free_subtree(copy);
            } else if record {
                added.push(copy);
            }
        }
        if !removed.is_empty() || !added.is_empty() {
            self.inserted.push(Insertion { parent: content, node: None, added, removed, prev: None, next: None });
        }
    }

    fn pop(&mut self) -> Option<Entry> {
        let e = self.stack.pop()?;
        self.forget(&e);
        Some(e)
    }

    fn remove_at(&mut self, i: usize) {
        if i < self.stack.len() {
            let e = self.stack.remove(i);
            self.forget(&e);
        }
    }

    fn remove_node(&mut self, id: NodeId) {
        if let Some(i) = crate::work::counted(&self.stack).rposition(|e| e.id == id) {
            self.remove_at(i);
        }
    }

    pub(crate) fn current_node(&self) -> Option<NodeId> {
        self.current().map(|e| e.id)
    }

    fn current(&self) -> Option<&Entry> {
        self.stack.last()
    }

    fn current_is(&self, n: N) -> bool {
        self.current().is_some_and(|e| e.is(n))
    }

    fn adjusted_current(&self) -> Option<&Entry> {
        if self.stack.len() == 1 && self.context.is_some() {
            return self.context.as_ref();
        }
        self.current()
    }

    /// El nodo actual ajustado esta fuera del espacio HTML (habilita CDATA).
    pub(crate) fn adjusted_current_is_foreign(&self) -> bool {
        self.adjusted_current().is_some_and(|e| e.ns != Namespace::Html)
    }

    fn has(&self, n: N) -> bool {
        self.counts[n as usize] > 0
    }

    fn pop_until(&mut self, pred: impl Fn(&Entry) -> bool) {
        let Some(i) = crate::work::counted(&self.stack).rposition(pred) else { return };
        while self.stack.len() > i {
            crate::work::add(1);
            self.pop();
        }
    }

    fn pop_until_html(&mut self, n: N) {
        if self.has(n) {
            self.pop_until(|e| e.is(n));
        }
    }

    fn in_scope_by(&self, pred: impl Fn(&Entry) -> bool, scope: Scope) -> bool {
        for e in crate::work::counted(&self.stack).rev() {
            crate::work::add(1);
            if pred(e) {
                return true;
            }
            let boundary = match scope {
                Scope::Default => e.is_scope_boundary(),
                Scope::ListItem => e.is_scope_boundary() || e.is_any(&[N::Ol, N::Ul]),
                Scope::Button => e.is_scope_boundary() || e.is(N::Button),
                Scope::Table => e.is_any(&[N::Html, N::Table, N::Template]),
            };
            if boundary {
                return false;
            }
        }
        false
    }

    fn in_scope(&self, n: N, scope: Scope) -> bool {
        // Sin ningun elemento de ese tipo abierto la respuesta es inmediata.
        self.has(n) && self.in_scope_by(|e| e.is(n), scope)
    }

    fn node_in_scope(&self, id: NodeId) -> bool {
        self.in_stack.contains(&id) && self.in_scope_by(|e| e.id == id, Scope::Default)
    }

    fn generate_implied(&mut self, except: Option<N>) {
        while let Some(e) = self.current() {
            crate::work::add(1);
            let implied = e.is_any(&[N::Dd, N::Dt, N::Li, N::Optgroup, N::Option, N::P, N::Rb, N::Rp, N::Rt, N::Rtc]);
            if !implied || except.is_some_and(|x| e.is(x)) {
                break;
            }
            self.pop();
        }
    }

    fn generate_implied_thoroughly(&mut self) {
        while let Some(e) = self.current() {
            crate::work::add(1);
            if !e.is_any(&[
                N::Caption,
                N::Colgroup,
                N::Dd,
                N::Dt,
                N::Li,
                N::Optgroup,
                N::Option,
                N::P,
                N::Rb,
                N::Rp,
                N::Rt,
                N::Rtc,
                N::Tbody,
                N::Td,
                N::Tfoot,
                N::Th,
                N::Thead,
                N::Tr,
            ]) {
                break;
            }
            self.pop();
        }
    }

    fn close_p(&mut self) {
        self.generate_implied(Some(N::P));
        self.pop_until_html(N::P);
    }

    fn close_p_if_in_button_scope(&mut self) {
        if self.in_scope(N::P, Scope::Button) {
            self.close_p();
        }
    }

    fn clear_to_context(&mut self, keep: &[N]) {
        while let Some(e) = self.current() {
            crate::work::add(1);
            if e.is_any(keep) || e.is_any(&[N::Template, N::Html]) || self.stack.len() <= 1 {
                break;
            }
            self.pop();
        }
    }

    fn reset_insertion_mode(&mut self) {
        let mut i = self.stack.len();
        while i > 0 {
            crate::work::add(1);
            i -= 1;
            let last = i == 0;
            let node = if last { self.context.as_ref().unwrap_or(&self.stack[0]) } else { &self.stack[i] };
            if node.ns == Namespace::Html {
                let mode = match node.local {
                    N::Td | N::Th if !last => Some(Mode::InCell),
                    N::Tr => Some(Mode::InRow),
                    N::Tbody | N::Thead | N::Tfoot => Some(Mode::InTableBody),
                    N::Caption => Some(Mode::InCaption),
                    N::Colgroup => Some(Mode::InColumnGroup),
                    N::Table => Some(Mode::InTable),
                    N::Template => Some(*self.template_modes.last().unwrap_or(&Mode::InBody)),
                    N::Head if !last => Some(Mode::InHead),
                    N::Body => Some(Mode::InBody),
                    N::Frameset => Some(Mode::InFrameset),
                    N::Html => Some(if self.head.is_none() { Mode::BeforeHead } else { Mode::AfterHead }),
                    _ => None,
                };
                if let Some(m) = mode {
                    self.mode = m;
                    return;
                }
            }
            if last {
                break;
            }
        }
        self.mode = Mode::InBody;
    }

    // ------------------------------------------------------------- insercion

    fn template_contents(doc: &Document, id: NodeId) -> Option<NodeId> {
        doc.element(id).and_then(|e| e.template_contents)
    }

    /// Lugar apropiado para insertar un nodo, ya ajustado (plantillas y fragmentos).
    fn place(&self, doc: &Document, target: Option<usize>) -> (NodeId, Option<NodeId>) {
        let Some(top) = self.stack.len().checked_sub(1) else {
            return (self.document_target(doc), None);
        };
        let idx = target.unwrap_or(top).min(top);
        let t = &self.stack[idx];
        let (mut parent, mut reference) = (t.id, None);
        if self.foster && t.is_any(&[N::Table, N::Tbody, N::Tfoot, N::Thead, N::Tr]) {
            match crate::work::counted(&self.stack).rposition(|e| e.is(N::Template) || e.is(N::Table)) {
                None => parent = self.stack[0].id,
                Some(i) if self.stack[i].is(N::Template) => parent = self.stack[i].id,
                Some(i) => {
                    let table = self.stack[i].id;
                    match doc.get(table).and_then(|n| n.parent()) {
                        Some(p) => {
                            parent = p;
                            reference = Some(table);
                        }
                        None => parent = self.stack[i.saturating_sub(1)].id,
                    }
                }
            }
        }
        if reference.is_none()
            && let Some(c) = Self::template_contents(doc, parent)
        {
            parent = c;
        }
        if let Some((root, fragment)) = self.fragment_root
            && parent == root
        {
            parent = fragment;
        }
        (parent, reference)
    }

    fn document_target(&self, doc: &Document) -> NodeId {
        match self.fragment_root {
            Some((_, f)) => f,
            None => doc.root(),
        }
    }

    fn inside_template(&self) -> bool {
        let templates = self.counts[N::Template as usize] as usize;
        templates > self.shadow_templates.len() || self.context.as_ref().is_some_and(|c| c.is(N::Template))
    }

    /// Anota la insercion de `node`, recien hecha, si se piden (nunca en fragmentos ni dentro
    /// de `<template>`).
    fn note_insert(&mut self, doc: &Document, node: NodeId) {
        if !self.record || self.fragment_root.is_some() || self.inside_template() {
            return;
        }
        let Some(n) = doc.get(node) else { return };
        let Some(parent) = n.parent() else { return };
        self.inserted.push(Insertion { parent, node: Some(node), added: Vec::new(), removed: Vec::new(), prev: n.prev_sibling(), next: n.next_sibling() });
    }

    fn create_element(&mut self, doc: &mut Document, tag: &Tag, ns: Namespace) -> (NodeId, Entry) {
        let mut el = Self::element_without_values(tag, ns);
        for (to, from) in el.attributes.iter_mut().zip(&tag.attrs) {
            to.value = from.value.as_str().into();
        }
        self.add_element(doc, el, tag, ns)
    }

    /// El elemento de `tag` con sus atributos en el mismo orden, todavia sin valores.
    fn element_without_values(tag: &Tag, ns: Namespace) -> Element {
        let mut el = Element::new(ns, tag.name.as_str());
        el.attributes.reserve(tag.attrs.len());
        for a in &tag.attrs {
            crate::work::add(1);
            let (prefix, local) = if ns == Namespace::Html {
                (None, a.name.as_str())
            } else {
                match adjust_foreign_attr(&a.name) {
                    Some((p, l)) => (p, l),
                    None => (None, a.name.as_str()),
                }
            };
            let namespace = match (prefix, local) {
                (Some("xlink"), _) => Some(XLINK_NAMESPACE),
                (Some("xml"), _) => Some(XML_NAMESPACE),
                (Some("xmlns"), _) => Some(XMLNS_NAMESPACE),
                (None, "xmlns") if ns != Namespace::Html => Some(XMLNS_NAMESPACE),
                _ => None,
            };
            el.attributes.push(Attribute { namespace: namespace.map(Atom::new), prefix: prefix.map(Atom::new), name: Atom::new(local), value: Box::default() });
        }
        el
    }

    fn add_element(&mut self, doc: &mut Document, el: Element, tag: &Tag, ns: Namespace) -> (NodeId, Entry) {
        let is_template = ns == Namespace::Html && tag.name == "template";
        let name = el.name;
        let id = doc.create(NodeData::Element(el));
        if is_template {
            let contents = doc.create(NodeData::DocumentFragment);
            if let Some(e) = doc.element_mut(id) {
                e.template_contents = Some(contents);
            }
        }
        let html_annotation = ns == Namespace::MathMl
            && tag.name == "annotation-xml"
            && tag.attr("encoding").is_some_and(|v| v.eq_ignore_ascii_case("text/html") || v.eq_ignore_ascii_case("application/xhtml+xml"));
        let entry = Entry { id, ns, local: N::of(&tag.name), name, html_annotation };
        (id, entry)
    }

    fn insert_node_at(&mut self, doc: &mut Document, node: NodeId, (parent, reference): (NodeId, Option<NodeId>)) -> bool {
        if let Some(r) = reference
            && doc.get(r).and_then(|n| n.parent()) != Some(parent)
        {
            return false;
        }
        if matches!(doc.get(parent).map(|n| &n.data), Some(NodeData::Document))
            && doc.get(node).is_some_and(|n| n.as_element().is_some())
            && doc.children(parent).any(|c| doc.element(c).is_some())
        {
            return false;
        }
        doc.insert_before(parent, node, reference).is_ok()
    }

    /// Libera las plantillas declarativas: su contenido es la raiz de sombra y se queda.
    fn free_templates(&mut self, doc: &mut Document, templates: Vec<NodeId>) {
        for t in templates {
            crate::work::add(1);
            if let Some(e) = doc.element_mut(t) {
                e.template_contents = None;
            }
            doc.free_subtree(t);
        }
    }

    fn insert_element(&mut self, doc: &mut Document, tag: &Tag, ns: Namespace) -> NodeId {
        self.before_element(doc);
        let made = self.create_element(doc, tag, ns);
        self.place_element(doc, made, tag, ns)
    }

    /// `insert_html` de una etiqueta que ya no se va a mirar: sus valores pasan al elemento sin
    /// copiarse. En `tag` los atributos siguen estando, vacios.
    fn insert_owned(&mut self, doc: &mut Document, mut tag: Tag) -> NodeId {
        self.before_element(doc);
        let mut el = Self::element_without_values(&tag, Namespace::Html);
        for (to, from) in el.attributes.iter_mut().zip(&mut tag.attrs) {
            to.value = std::mem::take(&mut from.value).into_boxed_str();
        }
        let made = self.add_element(doc, el, &tag, Namespace::Html);
        self.place_element(doc, made, &tag, Namespace::Html)
    }

    fn before_element(&mut self, doc: &mut Document) {
        self.flush_text(doc);
        let finished = std::mem::take(&mut self.finished_shadow_templates);
        self.free_templates(doc, finished);
        while self.stack.len() >= MAX_DEPTH {
            crate::work::add(1);
            self.pop();
        }
    }

    /// Cuelga el elemento recien creado. De los atributos de `tag` solo mira cuales estan.
    fn place_element(&mut self, doc: &mut Document, (id, entry): (NodeId, Entry), tag: &Tag, ns: Namespace) -> NodeId {
        let loc = self.place(doc, None);
        // Asociacion con el formulario en curso, aunque el control quede fuera de el en el arbol.
        if let Some(form) = self.form
            && ns == Namespace::Html
            && matches!(tag.name.as_str(), "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea" | "img")
            && (tag.name == "img" || tag.attr("form").is_none())
            && !self.has(N::Template)
            && same_tree(doc, form, loc.0)
            // Dentro del formulario basta mirar los ancestros.
            && loc.0 != form
            && !doc.ancestors(loc.0).any(|a| a == form)
        {
            doc.set_parser_form_owner(id, Some(form));
        }
        let inserted = self.insert_node_at(doc, id, loc);
        if inserted {
            self.note_insert(doc, id);
        }
        if inserted && self.notify && !self.inside_template() && self.fragment_root.is_none() {
            self.notes.push(Notification::ElementInserted(id));
        }
        if inserted && ns == Namespace::Html && tag.name == "option" && !self.selects.is_empty() {
            self.option_inserted(doc, id, tag.attr("selected").is_some());
        }
        if ns == Namespace::Html
            && tag.name == "selectedcontent"
            && let Some(sel) = crate::work::counted(&self.stack).rev().find(|x| x.is(N::Select))
            && doc.attr(sel.id, "multiple").is_none()
        {
            self.selects.entry(sel.id).or_insert((id, None));
        }
        self.push(entry);
        id
    }

    fn insert_html(&mut self, doc: &mut Document, tag: &Tag) -> NodeId {
        self.insert_element(doc, tag, Namespace::Html)
    }

    fn insert_void(&mut self, doc: &mut Document, tag: &Tag) -> NodeId {
        let id = self.insert_html(doc, tag);
        self.pop();
        id
    }

    fn insert_text<'a>(&mut self, doc: &mut Document, s: impl Into<Cow<'a, str>>) {
        let s = s.into();
        if s.is_empty() {
            return;
        }
        let (parent, reference) = self.place(doc, None);
        if let Some(p) = &self.pending_text
            && (p.parent != parent || p.reference != reference)
        {
            self.flush_text(doc);
        }
        if matches!(doc.get(parent).map(|n| &n.data), Some(NodeData::Document) | None) {
            return;
        }
        match &mut self.pending_text {
            Some(p) => p.text.push_str(&s),
            None => self.pending_text = Some(PendingText { parent, reference, text: s.into_owned() }),
        }
    }

    pub(crate) fn flush_text(&mut self, doc: &mut Document) {
        let Some(p) = self.pending_text.take() else { return };
        if let Some(r) = p.reference
            && doc.get(r).and_then(|n| n.parent()) != Some(p.parent)
        {
            return;
        }
        let prev = match p.reference {
            Some(r) => doc.get(r).and_then(|n| n.prev_sibling()),
            None => doc.get(p.parent).and_then(|n| n.last_child()),
        };
        if let Some(prev) = prev
            && let Some(NodeData::Text(t)) = doc.data_mut(prev)
        {
            t.push_str(&p.text);
            return;
        }
        let t = doc.create_text(p.text);
        if doc.insert_before(p.parent, t, p.reference).is_err() {
            doc.free_subtree(t);
        } else {
            self.note_insert(doc, t);
        }
    }

    fn insert_data_node(&mut self, doc: &mut Document, data: NodeData, at: Option<(NodeId, Option<NodeId>)>) {
        let loc = at.unwrap_or_else(|| self.place(doc, None));
        let n = doc.create(data);
        if self.insert_node_at(doc, n, loc) {
            self.note_insert(doc, n);
        } else {
            doc.free_subtree(n);
        }
    }

    fn insert_comment(&mut self, doc: &mut Document, text: String, at: Option<(NodeId, Option<NodeId>)>) {
        self.insert_data_node(doc, NodeData::Comment(text), at);
    }

    fn insert_pi(&mut self, doc: &mut Document, target: String, data: String, at: Option<(NodeId, Option<NodeId>)>) {
        self.insert_data_node(doc, NodeData::ProcessingInstruction { target: target.into(), data: data.into() }, at);
    }

    fn at_document(&self, doc: &Document) -> Option<(NodeId, Option<NodeId>)> {
        Some((self.document_target(doc), None))
    }

    fn at_html(&self, doc: &Document) -> Option<(NodeId, Option<NodeId>)> {
        match self.stack.first() {
            Some(e) => {
                let id = match self.fragment_root {
                    Some((root, f)) if root == e.id => f,
                    _ => e.id,
                };
                Some((id, None))
            }
            None => self.at_document(doc),
        }
    }

    fn add_missing_attrs(doc: &mut Document, id: NodeId, tag: &Tag) {
        let Some(e) = doc.element_mut(id) else { return };
        for a in &tag.attrs {
            crate::work::add(1);
            if !crate::work::counted(&e.attributes).any(|x| x.prefix.is_none() && x.name == *a.name.as_str()) {
                e.attributes.push(Attribute::new(a.name.as_str(), &a.value));
            }
        }
    }

    // ------------------------------------------------ formato activo

    fn af_contains_in_stack(&self, i: usize) -> bool {
        match &self.af[i] {
            Fmt::Marker => true,
            Fmt::El { id, .. } => self.in_stack.contains(id),
        }
    }

    fn push_af(&mut self, id: NodeId, tag: &Tag) {
        // Arca de Noe: como mucho tres iguales desde la ultima marca.
        let start = crate::work::counted(&self.af).rposition(|f| matches!(f, Fmt::Marker)).map_or(0, |i| i + 1);
        let mut same = Vec::new();
        for (i, f) in crate::work::counted(&self.af).enumerate().skip(start) {
            crate::work::add(1);
            if let Fmt::El { tag: t, .. } = f
                && t.name == tag.name
                && same_attrs(&t.attrs, &tag.attrs)
            {
                same.push(i);
            }
        }
        if same.len() >= 3 {
            self.af.remove(same[0]);
        }
        if self.af.len() >= MAX_ACTIVE_FORMATTING {
            self.af.remove(0);
        }
        self.af.push(Fmt::El { id, tag: tag.clone() });
    }

    fn push_marker(&mut self) {
        if self.af.len() >= MAX_ACTIVE_FORMATTING {
            self.af.remove(0);
        }
        self.af.push(Fmt::Marker);
    }

    fn clear_af_to_marker(&mut self) {
        while let Some(f) = self.af.pop() {
            crate::work::add(1);
            if matches!(f, Fmt::Marker) {
                break;
            }
        }
    }

    fn af_index(&self, id: NodeId) -> Option<usize> {
        crate::work::counted(&self.af).rposition(|f| matches!(f, Fmt::El { id: x, .. } if *x == id))
    }

    fn reconstruct(&mut self, doc: &mut Document) {
        let Some(last) = self.af.len().checked_sub(1) else { return };
        if self.af_contains_in_stack(last) {
            return;
        }
        let mut i = last;
        while i > 0 {
            crate::work::add(1);
            if self.af_contains_in_stack(i - 1) {
                break;
            }
            i -= 1;
        }
        while i < self.af.len() {
            crate::work::add(1);
            if self.stack.len() >= MAX_DEPTH {
                return;
            }
            let tag = match &self.af[i] {
                Fmt::El { tag, .. } => tag.clone(),
                Fmt::Marker => return,
            };
            let id = self.insert_html(doc, &tag);
            self.af[i] = Fmt::El { id, tag };
            i += 1;
        }
    }

    /// Algoritmo de la agencia de adopcion. Devuelve falso si hay que actuar como "cualquier
    /// otra etiqueta de cierre".
    fn adoption_agency(&mut self, doc: &mut Document, subject: &str) -> bool {
        if let Some(cur) = self.current()
            && cur.ns == Namespace::Html
            && cur.name == *subject
            && self.af_index(cur.id).is_none()
        {
            self.pop();
            return true;
        }
        for _ in 0..8 {
            crate::work::add(1);
            let marker = crate::work::counted(&self.af).rposition(|f| matches!(f, Fmt::Marker)).map_or(0, |i| i + 1);
            let Some(fi) = (marker..self.af.len()).rev().find(|&i| matches!(&self.af[i], Fmt::El { tag, .. } if tag.name == subject)) else {
                return false;
            };
            let Fmt::El { id: fe, tag: fe_tag } = self.af[fi].clone() else { return false };
            let Some(fe_idx) = crate::work::counted(&self.stack).rposition(|e| e.id == fe) else {
                self.af.remove(fi);
                return true;
            };
            if !self.node_in_scope(fe) {
                return true;
            }
            let Some(fb_idx) = (fe_idx + 1..self.stack.len()).find(|&i| self.stack[i].is_special()) else {
                while self.stack.len() > fe_idx {
                    crate::work::add(1);
                    self.pop();
                }
                self.af.remove(fi);
                return true;
            };
            let common = fe_idx.saturating_sub(1);
            let common_id = self.stack[common].id;
            let fb = self.stack[fb_idx].id;
            let mut bookmark = fi;
            let mut node_idx = fb_idx;
            let mut last_node = fb;
            let mut inner = 0;
            loop {
                inner += 1;
                node_idx -= 1;
                let node = self.stack[node_idx].id;
                if node == fe {
                    break;
                }
                let mut ai = self.af_index(node);
                if inner > 3
                    && let Some(i) = ai
                {
                    self.af.remove(i);
                    if i < bookmark {
                        bookmark -= 1;
                    }
                    ai = None;
                }
                let Some(ai) = ai else {
                    self.remove_at(node_idx);
                    continue;
                };
                let Fmt::El { tag, .. } = self.af[ai].clone() else { break };
                let (new_id, entry) = self.create_element(doc, &tag, Namespace::Html);
                self.af[ai] = Fmt::El { id: new_id, tag };
                let old = std::mem::replace(&mut self.stack[node_idx], entry.clone());
                self.in_stack.remove(&old.id);
                self.in_stack.insert(new_id);
                if self.notify {
                    self.notes.push(Notification::ElementClosed(old.id));
                }
                if last_node == fb {
                    bookmark = ai + 1;
                }
                let _ = doc.append(new_id, last_node);
                last_node = new_id;
            }
            // Insertar el ultimo nodo en el lugar apropiado con el ancestro comun como destino.
            let common_now = crate::work::counted(&self.stack).rposition(|e| e.id == common_id);
            let loc = self.place(doc, common_now);
            doc.detach(last_node);
            let _ = self.insert_node_at(doc, last_node, loc);
            // Nuevo elemento para el de formato, con los hijos del bloque mas lejano.
            let (new_id, entry) = self.create_element(doc, &fe_tag, Namespace::Html);
            while let Some(c) = doc.get(fb).and_then(|n| n.first_child()) {
                crate::work::add(1);
                if doc.append(new_id, c).is_err() {
                    doc.detach(c);
                }
            }
            if doc.append(fb, new_id).is_ok() {
                self.note_insert(doc, new_id);
            }
            if self.notify && !self.inside_template() && self.fragment_root.is_none() {
                self.notes.push(Notification::ElementInserted(new_id));
            }
            if let Some(i) = self.af_index(fe) {
                self.af.remove(i);
                if i < bookmark {
                    bookmark -= 1;
                }
            }
            let bookmark = bookmark.min(self.af.len());
            self.af.insert(bookmark, Fmt::El { id: new_id, tag: fe_tag });
            self.remove_node(fe);
            if let Some(fb_pos) = crate::work::counted(&self.stack).rposition(|e| e.id == fb) {
                if entry.ns == Namespace::Html {
                    self.counts[entry.local as usize] += 1;
                }
                self.in_stack.insert(new_id);
                self.stack.insert(fb_pos + 1, entry);
            }
        }
        true
    }

    // ------------------------------------------------------------- despacho

    pub(crate) fn process(&mut self, doc: &mut Document, token: Token) {
        let mut token = token;
        if !matches!(token, Token::Chars(_) | Token::Null) {
            self.flush_text(doc);
        }
        if self.ignore_lf {
            self.ignore_lf = false;
            if let Token::Chars(s) = &mut token
                && s.starts_with('\n')
            {
                s.remove(0);
                if s.is_empty() {
                    return;
                }
            }
        }
        let mut guard = 0u32;
        loop {
            let next = if self.use_html_rules(&token) { self.by_mode(doc, self.mode, token) } else { self.foreign(doc, token) };
            match next {
                Some(t) => token = t,
                None => break,
            }
            // Salvaguarda: el estandar garantiza que el reprocesado termina.
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        if !self.closed_options.is_empty() {
            self.flush_text(doc);
            self.update_selected_content(doc);
        }
    }

    fn use_html_rules(&self, token: &Token) -> bool {
        let Some(acn) = self.adjusted_current() else { return true };
        if acn.ns == Namespace::Html || matches!(token, Token::Eof) {
            return true;
        }
        let is_chars = matches!(token, Token::Chars(_) | Token::Null);
        if acn.is_mathml_text_ip() {
            match token {
                Token::StartTag(t) if t.name != "mglyph" && t.name != "malignmark" => return true,
                _ if is_chars => return true,
                _ => {}
            }
        }
        if acn.ns == Namespace::MathMl && acn.local == N::AnnotationXml && matches!(token, Token::StartTag(t) if t.name == "svg") {
            return true;
        }
        acn.is_html_ip() && (is_chars || matches!(token, Token::StartTag(_)))
    }

    fn by_mode(&mut self, doc: &mut Document, mode: Mode, token: Token) -> Option<Token> {
        match mode {
            Mode::Initial => self.initial(doc, token),
            Mode::BeforeHtml => self.before_html(doc, token),
            Mode::BeforeHead => self.before_head(doc, token),
            Mode::InHead => self.in_head(doc, token),
            Mode::InHeadNoscript => self.in_head_noscript(doc, token),
            Mode::AfterHead => self.after_head(doc, token),
            Mode::InBody => self.in_body(doc, token),
            Mode::Text => self.text(doc, token),
            Mode::InTable => self.in_table(doc, token),
            Mode::InTableText => self.in_table_text(doc, token),
            Mode::InCaption => self.in_caption(doc, token),
            Mode::InColumnGroup => self.in_column_group(doc, token),
            Mode::InTableBody => self.in_table_body(doc, token),
            Mode::InRow => self.in_row(doc, token),
            Mode::InCell => self.in_cell(doc, token),
            Mode::InTemplate => self.in_template(doc, token),
            Mode::AfterBody => self.after_body(doc, token),
            Mode::InFrameset => self.in_frameset(doc, token),
            Mode::AfterFrameset => self.after_frameset(doc, token),
            Mode::AfterAfterBody => self.after_after_body(doc, token),
            Mode::AfterAfterFrameset => self.after_after_frameset(doc, token),
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        while self.pop().is_some() {}
    }

    // ------------------------------------------------------------- modos

    fn initial(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return None;
                }
                self.initial_anything(doc);
                Some(Token::Chars(rest))
            }
            Token::Comment(c) => {
                let at = self.at_document(doc);
                self.insert_comment(doc, c, at);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                let at = self.at_document(doc);
                self.insert_pi(doc, target, data, at);
                None
            }
            Token::Doctype(d) => {
                let root = doc.root();
                let has = doc.children(root).any(|c| matches!(doc.get(c).map(|n| &n.data), Some(NodeData::Doctype { .. } | NodeData::Element(_))));
                if !has {
                    let n = doc.create(NodeData::Doctype {
                        name: d.name.clone().unwrap_or_default().into(),
                        public_id: d.public_id.clone().unwrap_or_default().into(),
                        system_id: d.system_id.clone().unwrap_or_default().into(),
                    });
                    let _ = doc.append(root, n);
                }
                if !self.iframe_srcdoc {
                    doc.quirks_mode = doctype_quirks(&d);
                }
                self.mode = Mode::BeforeHtml;
                None
            }
            t => {
                self.initial_anything(doc);
                Some(t)
            }
        }
    }

    fn initial_anything(&mut self, doc: &mut Document) {
        if !self.iframe_srcdoc {
            doc.quirks_mode = QuirksMode::Quirks;
        }
        self.mode = Mode::BeforeHtml;
    }

    fn before_html(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Doctype(_) => None,
            Token::Comment(c) => {
                let at = self.at_document(doc);
                self.insert_comment(doc, c, at);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                let at = self.at_document(doc);
                self.insert_pi(doc, target, data, at);
                None
            }
            Token::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return None;
                }
                self.create_root(doc, &synthetic("html"));
                Some(Token::Chars(rest))
            }
            Token::StartTag(t) if t.name == "html" => {
                self.create_root(doc, &t);
                None
            }
            Token::EndTag(t) if !matches!(t.name.as_str(), "head" | "body" | "html" | "br") => None,
            t => {
                self.create_root(doc, &synthetic("html"));
                Some(t)
            }
        }
    }

    fn create_root(&mut self, doc: &mut Document, tag: &Tag) {
        let (id, entry) = self.create_element(doc, tag, Namespace::Html);
        let loc = (self.document_target(doc), None);
        if self.insert_node_at(doc, id, loc) {
            self.note_insert(doc, id);
            if self.notify {
                self.notes.push(Notification::ElementInserted(id));
            }
        }
        self.push(entry);
        self.mode = Mode::BeforeHead;
    }

    fn before_head(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return None;
                }
                self.insert_head(doc, &synthetic("head"));
                Some(Token::Chars(rest))
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) if t.name == "html" => self.in_body(doc, Token::StartTag(t)),
            Token::StartTag(t) if t.name == "head" => {
                self.insert_head(doc, &t);
                None
            }
            Token::EndTag(t) if !matches!(t.name.as_str(), "head" | "body" | "html" | "br") => None,
            t => {
                self.insert_head(doc, &synthetic("head"));
                Some(t)
            }
        }
    }

    fn insert_head(&mut self, doc: &mut Document, tag: &Tag) {
        let id = self.insert_html(doc, tag);
        self.head = Some(id);
        self.mode = Mode::InHead;
    }

    fn in_head(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_text(doc, &ws);
                if rest.is_empty() {
                    return None;
                }
                self.pop();
                self.mode = Mode::AfterHead;
                Some(Token::Chars(rest))
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) => match t.name.as_str() {
                "html" => self.in_body(doc, Token::StartTag(t)),
                "base" | "basefont" | "bgsound" | "link" => {
                    self.insert_void(doc, &t);
                    None
                }
                "meta" => {
                    self.insert_void(doc, &t);
                    if let Some(cs) = t.attr("charset") {
                        self.charset_request = Some(cs.to_owned());
                    } else if t.attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("content-type"))
                        && let Some(cs) = t.attr("content").and_then(charset_from_content)
                    {
                        self.charset_request = Some(cs.to_owned());
                    }
                    None
                }
                "title" => {
                    self.generic_text(doc, &t, State::Rcdata);
                    None
                }
                "noscript" if self.scripting => {
                    self.generic_text(doc, &t, State::Rawtext);
                    None
                }
                "noframes" | "style" => {
                    self.generic_text(doc, &t, State::Rawtext);
                    None
                }
                "noscript" => {
                    self.insert_html(doc, &t);
                    self.mode = Mode::InHeadNoscript;
                    None
                }
                "script" => {
                    self.insert_html(doc, &t);
                    self.tokenizer_state = Some(State::ScriptData);
                    self.original_mode = self.mode;
                    self.mode = Mode::Text;
                    None
                }
                "template" => {
                    self.push_marker();
                    self.frameset_ok = false;
                    self.mode = Mode::InTemplate;
                    self.template_modes.push(Mode::InTemplate);
                    if !self.declarative_shadow(doc, &t) {
                        self.insert_html(doc, &t);
                    }
                    None
                }
                "head" => None,
                _ => self.in_head_anything(Token::StartTag(t)),
            },
            Token::EndTag(t) => match t.name.as_str() {
                "head" => {
                    self.pop();
                    self.mode = Mode::AfterHead;
                    None
                }
                "body" | "html" | "br" => self.in_head_anything(Token::EndTag(t)),
                "template" => {
                    self.end_template();
                    None
                }
                _ => None,
            },
            t => self.in_head_anything(t),
        }
    }

    fn in_head_anything(&mut self, t: Token) -> Option<Token> {
        self.pop();
        self.mode = Mode::AfterHead;
        Some(t)
    }

    /// Shadow DOM declarativo: `<template shadowrootmode>` adjunta una raiz de sombra al
    /// nodo actual en vez de insertarse. Devuelve si lo hizo.
    fn declarative_shadow(&mut self, doc: &mut Document, t: &Tag) -> bool {
        let mode = match t.attr("shadowrootmode").map(|m| m.to_ascii_lowercase()) {
            Some(m) if m == "open" => ShadowMode::Open,
            Some(m) if m == "closed" => ShadowMode::Closed,
            _ => return false,
        };
        // Nunca sobre el elemento raiz (en un fragmento, lo que esta al primer nivel).
        if !self.shadows || self.stack.len() < 2 {
            return false;
        }
        let Some(host) = self.current().map(|e| e.id) else { return false };
        let ok = doc.element(host).is_some_and(|e| rsm_dom::can_host_shadow(e.namespace, &e.name.as_str())) && doc.shadow_root(host).is_none();
        if !ok {
            return false;
        }
        self.flush_text(doc);
        let mut info = ShadowRoot::new(host, mode);
        info.declarative = true;
        info.delegates_focus = t.attr("shadowrootdelegatesfocus").is_some();
        info.clonable = t.attr("shadowrootclonable").is_some();
        info.serializable = t.attr("shadowrootserializable").is_some();
        info.manual = t.attr("shadowrootslotassignment").is_some_and(|v| v.eq_ignore_ascii_case("manual"));
        let Some(root) = doc.attach_shadow(host, info) else { return false };
        let (id, entry) = self.create_element(doc, t, Namespace::Html);
        if let Some(old) = Self::template_contents(doc, id) {
            doc.free_subtree(old);
        }
        if let Some(e) = doc.element_mut(id) {
            e.template_contents = Some(root);
        }
        self.shadow_templates.push(id);
        self.push(entry);
        true
    }

    fn end_template(&mut self) {
        if !self.has(N::Template) {
            return;
        }
        // La plantilla de un Shadow DOM declarativo no queda en el arbol: se libera sin su contenido.
        if let Some(top) = crate::work::counted(&self.stack).rev().find(|e| e.is(N::Template)).map(|e| e.id)
            && self.shadow_templates.last() == Some(&top)
        {
            self.shadow_templates.pop();
            self.finished_shadow_templates.push(top);
        }
        self.generate_implied_thoroughly();
        self.pop_until_html(N::Template);
        self.clear_af_to_marker();
        self.template_modes.pop();
        self.reset_insertion_mode();
    }

    fn generic_text(&mut self, doc: &mut Document, t: &Tag, state: State) {
        self.insert_html(doc, t);
        self.tokenizer_state = Some(state);
        self.original_mode = self.mode;
        self.mode = Mode::Text;
    }

    fn in_head_noscript(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Doctype(_) => None,
            Token::StartTag(t) if t.name == "html" => self.in_body(doc, Token::StartTag(t)),
            Token::EndTag(t) if t.name == "noscript" => {
                self.pop();
                self.mode = Mode::InHead;
                None
            }
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                if !ws.is_empty() {
                    self.in_head(doc, Token::Chars(ws));
                }
                if rest.is_empty() {
                    return None;
                }
                self.pop();
                self.mode = Mode::InHead;
                Some(Token::Chars(rest))
            }
            t @ (Token::Comment(_) | Token::ProcessingInstruction { .. }) => self.in_head(doc, t),
            Token::StartTag(t) if matches!(t.name.as_str(), "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style") => {
                self.in_head(doc, Token::StartTag(t))
            }
            Token::StartTag(t) if matches!(t.name.as_str(), "head" | "noscript") => None,
            Token::EndTag(t) if t.name != "br" => None,
            t => {
                self.pop();
                self.mode = Mode::InHead;
                Some(t)
            }
        }
    }

    fn after_head(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_text(doc, &ws);
                if rest.is_empty() {
                    return None;
                }
                self.insert_body(doc, &synthetic("body"));
                self.frameset_ok = true;
                Some(Token::Chars(rest))
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) => match t.name.as_str() {
                "html" => self.in_body(doc, Token::StartTag(t)),
                "body" => {
                    self.insert_body(doc, &t);
                    self.frameset_ok = false;
                    None
                }
                "frameset" => {
                    self.insert_html(doc, &t);
                    self.mode = Mode::InFrameset;
                    None
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                    let head = self.head?;
                    let entry = Entry { id: head, ns: Namespace::Html, local: N::Head, name: Atom::new("head"), html_annotation: false };
                    self.push(entry);
                    let r = self.in_head(doc, Token::StartTag(t));
                    self.remove_node(head);
                    r
                }
                "head" => None,
                _ => {
                    self.insert_body(doc, &synthetic("body"));
                    self.frameset_ok = true;
                    Some(Token::StartTag(t))
                }
            },
            Token::EndTag(t) => match t.name.as_str() {
                "template" => self.in_head(doc, Token::EndTag(t)),
                "body" | "html" | "br" => {
                    self.insert_body(doc, &synthetic("body"));
                    self.frameset_ok = true;
                    Some(Token::EndTag(t))
                }
                _ => None,
            },
            t => {
                self.insert_body(doc, &synthetic("body"));
                self.frameset_ok = true;
                Some(t)
            }
        }
    }

    fn insert_body(&mut self, doc: &mut Document, tag: &Tag) {
        self.insert_html(doc, tag);
        self.mode = Mode::InBody;
    }

    fn in_body(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Null => None,
            Token::Chars(s) => {
                self.reconstruct(doc);
                let text = s.contains(|c| !is_ws(c));
                self.insert_text(doc, s);
                if text {
                    self.frameset_ok = false;
                }
                None
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) => self.in_body_start(doc, t),
            Token::EndTag(t) => self.in_body_end(doc, t),
            Token::Eof => {
                if !self.template_modes.is_empty() {
                    return self.in_template(doc, Token::Eof);
                }
                self.stop();
                None
            }
        }
    }

    fn in_body_start(&mut self, doc: &mut Document, mut t: Tag) -> Option<Token> {
        let n = N::of(&t.name);
        match n {
            N::Html => {
                if !self.has(N::Template)
                    && let Some(e) = self.stack.first()
                {
                    let id = e.id;
                    Self::add_missing_attrs(doc, id, &t);
                }
            }
            N::Base | N::Basefont | N::Bgsound | N::Link | N::Meta | N::Noframes | N::Script | N::Style | N::Template | N::Title => {
                return self.in_head(doc, Token::StartTag(t));
            }
            N::Body => {
                if self.stack.len() > 1 && self.stack[1].is(N::Body) && !self.has(N::Template) {
                    self.frameset_ok = false;
                    let id = self.stack[1].id;
                    Self::add_missing_attrs(doc, id, &t);
                }
            }
            N::Frameset => {
                if self.stack.len() > 1 && self.stack[1].is(N::Body) && self.frameset_ok {
                    let body = self.stack[1].id;
                    doc.detach(body);
                    while self.stack.len() > 1 {
                        crate::work::add(1);
                        self.pop();
                    }
                    self.insert_html(doc, &t);
                    self.mode = Mode::InFrameset;
                }
            }
            N::Address
            | N::Article
            | N::Aside
            | N::Blockquote
            | N::Center
            | N::Details
            | N::Dialog
            | N::Dir
            | N::Div
            | N::Dl
            | N::Fieldset
            | N::Figcaption
            | N::Figure
            | N::Footer
            | N::Header
            | N::Hgroup
            | N::Main
            | N::Menu
            | N::Nav
            | N::Ol
            | N::P
            | N::Search
            | N::Section
            | N::Summary
            | N::Ul => {
                self.close_p_if_in_button_scope();
                self.insert_owned(doc, t);
            }
            N::H1 | N::H2 | N::H3 | N::H4 | N::H5 | N::H6 => {
                self.close_p_if_in_button_scope();
                if self.current().is_some_and(|e| e.ns == Namespace::Html && e.local.is_heading()) {
                    self.pop();
                }
                self.insert_owned(doc, t);
            }
            N::Pre | N::Listing => {
                self.close_p_if_in_button_scope();
                self.insert_owned(doc, t);
                self.ignore_lf = true;
                self.frameset_ok = false;
            }
            N::Form => {
                let in_template = self.has(N::Template);
                if self.form.is_some() && !in_template {
                    return None;
                }
                self.close_p_if_in_button_scope();
                let id = self.insert_owned(doc, t);
                if !in_template {
                    self.form = Some(id);
                }
            }
            N::Li | N::Dd | N::Dt => {
                self.frameset_ok = false;
                let targets: &[N] = if n == N::Li { &[N::Li] } else { &[N::Dd, N::Dt] };
                let mut i = self.stack.len();
                while i > 0 {
                    crate::work::add(1);
                    i -= 1;
                    let e = &self.stack[i];
                    if e.is_any(targets) {
                        let local = e.local;
                        self.generate_implied(Some(local));
                        self.pop_until_html(local);
                        break;
                    }
                    if e.is_special() && !e.is_any(&[N::Address, N::Div, N::P]) {
                        break;
                    }
                }
                self.close_p_if_in_button_scope();
                self.insert_owned(doc, t);
            }
            N::Plaintext => {
                self.close_p_if_in_button_scope();
                self.insert_html(doc, &t);
                self.tokenizer_state = Some(State::Plaintext);
            }
            N::Button => {
                if self.in_scope(N::Button, Scope::Default) {
                    self.generate_implied(None);
                    self.pop_until_html(N::Button);
                }
                self.reconstruct(doc);
                self.insert_html(doc, &t);
                self.frameset_ok = false;
            }
            N::A => {
                let marker = crate::work::counted(&self.af).rposition(|f| matches!(f, Fmt::Marker)).map_or(0, |i| i + 1);
                let existing = crate::work::counted(&self.af[marker..]).rev().find_map(|f| match f {
                    Fmt::El { id, tag } if tag.name == "a" => Some(*id),
                    _ => None,
                });
                if let Some(a) = existing {
                    if !self.adoption_agency(doc, "a") {
                        self.any_other_end(doc, &synthetic("a"));
                    }
                    if let Some(i) = self.af_index(a) {
                        self.af.remove(i);
                    }
                    self.remove_node(a);
                }
                self.reconstruct(doc);
                let id = self.insert_html(doc, &t);
                self.push_af(id, &t);
            }
            N::B | N::Big | N::Code | N::Em | N::Font | N::I | N::S | N::Small | N::Strike | N::Strong | N::Tt | N::U => {
                self.reconstruct(doc);
                let id = self.insert_html(doc, &t);
                self.push_af(id, &t);
            }
            N::Nobr => {
                self.reconstruct(doc);
                if self.in_scope(N::Nobr, Scope::Default) {
                    if !self.adoption_agency(doc, "nobr") {
                        self.any_other_end(doc, &synthetic("nobr"));
                    }
                    self.reconstruct(doc);
                }
                let id = self.insert_html(doc, &t);
                self.push_af(id, &t);
            }
            N::Applet | N::Marquee | N::Object => {
                self.reconstruct(doc);
                self.insert_html(doc, &t);
                self.push_marker();
                self.frameset_ok = false;
            }
            N::Table => {
                if doc.quirks_mode != QuirksMode::Quirks {
                    self.close_p_if_in_button_scope();
                }
                self.insert_html(doc, &t);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            N::Area | N::Br | N::Embed | N::Img | N::Keygen | N::Wbr => {
                self.reconstruct(doc);
                self.insert_void(doc, &t);
                self.frameset_ok = false;
            }
            N::Input => {
                if self.context.as_ref().is_some_and(|c| c.is(N::Select)) {
                    return None;
                }
                if self.in_scope(N::Select, Scope::Default) {
                    self.pop_until_html(N::Select);
                }
                self.reconstruct(doc);
                self.insert_void(doc, &t);
                if !t.attr("type").is_some_and(|v| v.eq_ignore_ascii_case("hidden")) {
                    self.frameset_ok = false;
                }
            }
            N::Param | N::Source | N::Track => {
                self.insert_void(doc, &t);
            }
            N::Hr => {
                self.close_p_if_in_button_scope();
                if self.in_scope(N::Select, Scope::Default) {
                    self.generate_implied(None);
                }
                self.insert_void(doc, &t);
                self.frameset_ok = false;
            }
            N::Image => {
                t.name = "img".to_owned();
                return Some(Token::StartTag(t));
            }
            N::Textarea => {
                self.insert_html(doc, &t);
                self.ignore_lf = true;
                self.tokenizer_state = Some(State::Rcdata);
                self.original_mode = self.mode;
                self.frameset_ok = false;
                self.mode = Mode::Text;
            }
            N::Xmp => {
                self.close_p_if_in_button_scope();
                self.reconstruct(doc);
                self.frameset_ok = false;
                self.generic_text(doc, &t, State::Rawtext);
            }
            N::Iframe => {
                self.frameset_ok = false;
                self.generic_text(doc, &t, State::Rawtext);
            }
            N::Noembed => self.generic_text(doc, &t, State::Rawtext),
            N::Noscript if self.scripting => self.generic_text(doc, &t, State::Rawtext),
            N::Select => {
                if self.context.as_ref().is_some_and(|c| c.is(N::Select)) {
                    return None;
                }
                if self.in_scope(N::Select, Scope::Default) {
                    self.pop_until_html(N::Select);
                } else {
                    self.reconstruct(doc);
                    self.insert_html(doc, &t);
                    self.frameset_ok = false;
                }
            }
            N::Option => {
                if self.in_scope(N::Select, Scope::Default) {
                    self.generate_implied(Some(N::Optgroup));
                } else if self.current_is(N::Option) {
                    self.pop();
                }
                self.reconstruct(doc);
                self.insert_html(doc, &t);
            }
            N::Optgroup => {
                if self.in_scope(N::Select, Scope::Default) {
                    self.generate_implied(None);
                } else if self.current_is(N::Option) {
                    self.pop();
                }
                self.reconstruct(doc);
                self.insert_html(doc, &t);
            }
            N::Rb | N::Rtc => {
                if self.in_scope(N::Ruby, Scope::Default) {
                    self.generate_implied(None);
                }
                self.insert_html(doc, &t);
            }
            N::Rp | N::Rt => {
                if self.in_scope(N::Ruby, Scope::Default) {
                    self.generate_implied(Some(N::Rtc));
                }
                self.insert_owned(doc, t);
            }
            N::Math => {
                self.reconstruct(doc);
                adjust_mathml_attrs(&mut t);
                self.insert_element(doc, &t, Namespace::MathMl);
                if t.self_closing {
                    self.pop();
                }
            }
            N::Svg => {
                self.reconstruct(doc);
                adjust_svg_attrs(&mut t);
                self.insert_element(doc, &t, Namespace::Svg);
                if t.self_closing {
                    self.pop();
                }
            }
            N::Caption | N::Col | N::Colgroup | N::Frame | N::Head | N::Tbody | N::Td | N::Tfoot | N::Th | N::Thead | N::Tr => {}
            _ => {
                self.reconstruct(doc);
                self.insert_owned(doc, t);
            }
        }
        None
    }

    fn in_body_end(&mut self, doc: &mut Document, t: Tag) -> Option<Token> {
        let n = N::of(&t.name);
        match n {
            N::Template => return self.in_head(doc, Token::EndTag(t)),
            N::Body => {
                if self.in_scope(N::Body, Scope::Default) {
                    self.mode = Mode::AfterBody;
                }
            }
            N::Html => {
                if self.in_scope(N::Body, Scope::Default) {
                    self.mode = Mode::AfterBody;
                    return Some(Token::EndTag(t));
                }
            }
            N::Address
            | N::Article
            | N::Aside
            | N::Blockquote
            | N::Button
            | N::Center
            | N::Details
            | N::Dialog
            | N::Dir
            | N::Div
            | N::Dl
            | N::Fieldset
            | N::Figcaption
            | N::Figure
            | N::Footer
            | N::Header
            | N::Hgroup
            | N::Listing
            | N::Main
            | N::Menu
            | N::Nav
            | N::Ol
            | N::Pre
            | N::Search
            | N::Section
            | N::Select
            | N::Summary
            | N::Ul => {
                if self.in_scope(n, Scope::Default) {
                    self.generate_implied(None);
                    self.pop_until_html(n);
                }
            }
            N::Form => {
                if !self.has(N::Template) {
                    let node = self.form.take();
                    let node = node.filter(|&f| self.node_in_scope(f))?;
                    self.generate_implied(None);
                    self.remove_node(node);
                } else if self.in_scope(N::Form, Scope::Default) {
                    self.generate_implied(None);
                    self.pop_until_html(N::Form);
                }
            }
            N::P => {
                if !self.in_scope(N::P, Scope::Button) {
                    self.insert_html(doc, &synthetic("p"));
                }
                self.close_p();
            }
            N::Li => {
                if self.in_scope(N::Li, Scope::ListItem) {
                    self.generate_implied(Some(N::Li));
                    self.pop_until_html(N::Li);
                }
            }
            N::Dd | N::Dt => {
                if self.in_scope(n, Scope::Default) {
                    self.generate_implied(Some(n));
                    self.pop_until_html(n);
                }
            }
            N::H1 | N::H2 | N::H3 | N::H4 | N::H5 | N::H6 => {
                if self.in_scope_by(|e| e.ns == Namespace::Html && e.local.is_heading(), Scope::Default) {
                    self.generate_implied(None);
                    self.pop_until(|e| e.ns == Namespace::Html && e.local.is_heading());
                }
            }
            N::A | N::B | N::Big | N::Code | N::Em | N::Font | N::I | N::Nobr | N::S | N::Small | N::Strike | N::Strong | N::Tt | N::U => {
                if !self.adoption_agency(doc, &t.name) {
                    self.any_other_end(doc, &t);
                }
            }
            N::Applet | N::Marquee | N::Object => {
                if self.in_scope(n, Scope::Default) {
                    self.generate_implied(None);
                    self.pop_until_html(n);
                    self.clear_af_to_marker();
                }
            }
            N::Br => {
                return self.in_body_start(doc, synthetic("br"));
            }
            _ => self.any_other_end(doc, &t),
        }
        None
    }

    fn any_other_end(&mut self, _doc: &mut Document, t: &Tag) {
        let name = Atom::new(&t.name);
        let mut i = self.stack.len();
        while i > 0 {
            crate::work::add(1);
            i -= 1;
            let e = &self.stack[i];
            if e.ns == Namespace::Html && e.name == name {
                let local = e.local;
                self.generate_implied(Some(local));
                while self.stack.len() > i {
                    crate::work::add(1);
                    self.pop();
                }
                return;
            }
            if e.is_special() {
                return;
            }
        }
    }

    fn text(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                self.insert_text(doc, &s);
                None
            }
            Token::Eof => {
                self.pop();
                self.mode = self.original_mode;
                Some(Token::Eof)
            }
            Token::EndTag(t) => {
                let e = self.pop();
                self.mode = self.original_mode;
                if t.name == "script"
                    && let Some(e) = e
                    && e.is(N::Script)
                {
                    self.script = Some(e.id);
                }
                None
            }
            _ => None,
        }
    }

    fn in_table(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            t @ (Token::Chars(_) | Token::Null) if self.current().is_some_and(|e| e.is_any(&[N::Table, N::Tbody, N::Template, N::Tfoot, N::Thead, N::Tr])) => {
                self.table_text.clear();
                self.original_mode = self.mode;
                self.mode = Mode::InTableText;
                Some(t)
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) => match t.name.as_str() {
                "caption" => {
                    self.clear_to_context(&[N::Table]);
                    self.push_marker();
                    self.insert_html(doc, &t);
                    self.mode = Mode::InCaption;
                    None
                }
                "colgroup" => {
                    self.clear_to_context(&[N::Table]);
                    self.insert_html(doc, &t);
                    self.mode = Mode::InColumnGroup;
                    None
                }
                "col" => {
                    self.clear_to_context(&[N::Table]);
                    self.insert_html(doc, &synthetic("colgroup"));
                    self.mode = Mode::InColumnGroup;
                    Some(Token::StartTag(t))
                }
                "tbody" | "tfoot" | "thead" => {
                    self.clear_to_context(&[N::Table]);
                    self.insert_html(doc, &t);
                    self.mode = Mode::InTableBody;
                    None
                }
                "td" | "th" | "tr" => {
                    self.clear_to_context(&[N::Table]);
                    self.insert_html(doc, &synthetic("tbody"));
                    self.mode = Mode::InTableBody;
                    Some(Token::StartTag(t))
                }
                "table" => {
                    if !self.in_scope(N::Table, Scope::Table) {
                        return None;
                    }
                    self.pop_until_html(N::Table);
                    self.reset_insertion_mode();
                    Some(Token::StartTag(t))
                }
                "style" | "script" | "template" => self.in_head(doc, Token::StartTag(t)),
                "input" if t.attr("type").is_some_and(|v| v.eq_ignore_ascii_case("hidden")) => {
                    self.insert_void(doc, &t);
                    None
                }
                "form" => {
                    let in_template = self.has(N::Template);
                    if self.form.is_some() && !in_template {
                        return None;
                    }
                    let id = self.insert_void(doc, &t);
                    if !in_template {
                        self.form = Some(id);
                    }
                    None
                }
                _ => self.in_table_anything(doc, Token::StartTag(t)),
            },
            Token::EndTag(t) => match t.name.as_str() {
                "table" => {
                    if self.in_scope(N::Table, Scope::Table) {
                        self.pop_until_html(N::Table);
                        self.reset_insertion_mode();
                    }
                    None
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => None,
                "template" => self.in_head(doc, Token::EndTag(t)),
                _ => self.in_table_anything(doc, Token::EndTag(t)),
            },
            Token::Eof => self.in_body(doc, Token::Eof),
            t => self.in_table_anything(doc, t),
        }
    }

    fn in_table_anything(&mut self, doc: &mut Document, t: Token) -> Option<Token> {
        let old = self.foster;
        self.foster = true;
        let r = self.in_body(doc, t);
        self.foster = old;
        r
    }

    fn in_table_text(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Null => None,
            Token::Chars(s) => {
                self.table_text.push_str(&s);
                None
            }
            t => {
                let text = std::mem::take(&mut self.table_text);
                if text.contains(|c| !is_ws(c)) {
                    self.in_table_anything(doc, Token::Chars(text));
                } else {
                    self.insert_text(doc, &text);
                }
                self.flush_text(doc);
                self.mode = self.original_mode;
                Some(t)
            }
        }
    }

    fn close_caption(&mut self) -> bool {
        if !self.in_scope(N::Caption, Scope::Table) {
            return false;
        }
        self.generate_implied(None);
        self.pop_until_html(N::Caption);
        self.clear_af_to_marker();
        self.mode = Mode::InTable;
        true
    }

    fn in_caption(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::EndTag(t) if t.name == "caption" => {
                self.close_caption();
                None
            }
            Token::StartTag(t) if matches!(t.name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => {
                if self.close_caption() { Some(Token::StartTag(t)) } else { None }
            }
            Token::EndTag(t) if t.name == "table" => {
                if self.close_caption() {
                    Some(Token::EndTag(t))
                } else {
                    None
                }
            }
            Token::EndTag(t) if matches!(t.name.as_str(), "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => None,
            t => self.in_body(doc, t),
        }
    }

    fn in_column_group(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_text(doc, &ws);
                if rest.is_empty() {
                    return None;
                }
                self.column_group_anything(Token::Chars(rest))
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) if t.name == "html" => self.in_body(doc, Token::StartTag(t)),
            Token::StartTag(t) if t.name == "col" => {
                self.insert_void(doc, &t);
                None
            }
            Token::EndTag(t) if t.name == "colgroup" => {
                if self.current_is(N::Colgroup) {
                    self.pop();
                    self.mode = Mode::InTable;
                }
                None
            }
            Token::EndTag(t) if t.name == "col" => None,
            Token::StartTag(t) if t.name == "template" => self.in_head(doc, Token::StartTag(t)),
            Token::EndTag(t) if t.name == "template" => self.in_head(doc, Token::EndTag(t)),
            Token::Eof => self.in_body(doc, Token::Eof),
            t => self.column_group_anything(t),
        }
    }

    fn column_group_anything(&mut self, t: Token) -> Option<Token> {
        if !self.current_is(N::Colgroup) {
            return None;
        }
        self.pop();
        self.mode = Mode::InTable;
        Some(t)
    }

    fn in_table_body(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        const SECTIONS: [N; 3] = [N::Tbody, N::Thead, N::Tfoot];
        match token {
            Token::StartTag(t) if t.name == "tr" => {
                self.clear_to_context(&SECTIONS);
                self.insert_html(doc, &t);
                self.mode = Mode::InRow;
                None
            }
            Token::StartTag(t) if t.name == "th" || t.name == "td" => {
                self.clear_to_context(&SECTIONS);
                self.insert_html(doc, &synthetic("tr"));
                self.mode = Mode::InRow;
                Some(Token::StartTag(t))
            }
            Token::EndTag(t) if matches!(t.name.as_str(), "tbody" | "tfoot" | "thead") => {
                if self.in_scope(N::of(&t.name), Scope::Table) {
                    self.clear_to_context(&SECTIONS);
                    self.pop();
                    self.mode = Mode::InTable;
                }
                None
            }
            Token::StartTag(Tag { ref name, .. }) if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead") => {
                self.leave_table_body(token)
            }
            Token::EndTag(Tag { ref name, .. }) if name == "table" => self.leave_table_body(token),
            Token::EndTag(t) if matches!(t.name.as_str(), "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr") => None,
            t => self.in_table(doc, t),
        }
    }

    fn leave_table_body(&mut self, t: Token) -> Option<Token> {
        let any = SECTION_SCOPE.iter().any(|&n| self.in_scope(n, Scope::Table));
        if !any {
            return None;
        }
        self.clear_to_context(&SECTION_SCOPE);
        self.pop();
        self.mode = Mode::InTable;
        Some(t)
    }

    fn close_row(&mut self) -> bool {
        if !self.in_scope(N::Tr, Scope::Table) {
            return false;
        }
        self.clear_to_context(&[N::Tr]);
        self.pop();
        self.mode = Mode::InTableBody;
        true
    }

    fn in_row(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::StartTag(t) if t.name == "th" || t.name == "td" => {
                self.clear_to_context(&[N::Tr]);
                self.insert_html(doc, &t);
                self.mode = Mode::InCell;
                self.push_marker();
                None
            }
            Token::EndTag(t) if t.name == "tr" => {
                self.close_row();
                None
            }
            Token::StartTag(Tag { ref name, .. }) if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr") => {
                if self.close_row() { Some(token) } else { None }
            }
            Token::EndTag(Tag { ref name, .. }) if name == "table" => {
                if self.close_row() {
                    Some(token)
                } else {
                    None
                }
            }
            Token::EndTag(Tag { ref name, .. }) if matches!(name.as_str(), "tbody" | "tfoot" | "thead") => {
                if !self.in_scope(N::of(name), Scope::Table) {
                    return None;
                }
                if self.close_row() { Some(token) } else { None }
            }
            Token::EndTag(t) if matches!(t.name.as_str(), "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th") => None,
            t => self.in_table(doc, t),
        }
    }

    fn close_cell(&mut self) {
        self.generate_implied(None);
        self.pop_until(|e| e.is_any(&[N::Td, N::Th]));
        self.clear_af_to_marker();
        self.mode = Mode::InRow;
    }

    fn in_cell(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::EndTag(t) if t.name == "td" || t.name == "th" => {
                let n = N::of(&t.name);
                if self.in_scope(n, Scope::Table) {
                    self.generate_implied(None);
                    self.pop_until_html(n);
                    self.clear_af_to_marker();
                    self.mode = Mode::InRow;
                }
                None
            }
            Token::StartTag(Tag { ref name, .. })
                if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") =>
            {
                if self.in_scope(N::Td, Scope::Table) || self.in_scope(N::Th, Scope::Table) {
                    self.close_cell();
                    Some(token)
                } else {
                    None
                }
            }
            Token::EndTag(t) if matches!(t.name.as_str(), "body" | "caption" | "col" | "colgroup" | "html") => None,
            Token::EndTag(Tag { ref name, .. }) if matches!(name.as_str(), "table" | "tbody" | "tfoot" | "thead" | "tr") => {
                if self.in_scope(N::of(name), Scope::Table) {
                    self.close_cell();
                    Some(token)
                } else {
                    None
                }
            }
            t => self.in_body(doc, t),
        }
    }

    fn switch_template_mode(&mut self, m: Mode, t: Token) -> Option<Token> {
        self.template_modes.pop();
        self.template_modes.push(m);
        self.mode = m;
        Some(t)
    }

    fn in_template(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            t @ (Token::Chars(_) | Token::Null | Token::Comment(_) | Token::ProcessingInstruction { .. } | Token::Doctype(_)) => self.in_body(doc, t),
            Token::StartTag(t) => match t.name.as_str() {
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                    self.in_head(doc, Token::StartTag(t))
                }
                "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => self.switch_template_mode(Mode::InTable, Token::StartTag(t)),
                "col" => self.switch_template_mode(Mode::InColumnGroup, Token::StartTag(t)),
                "tr" => self.switch_template_mode(Mode::InTableBody, Token::StartTag(t)),
                "td" | "th" => self.switch_template_mode(Mode::InRow, Token::StartTag(t)),
                _ => self.switch_template_mode(Mode::InBody, Token::StartTag(t)),
            },
            Token::EndTag(t) if t.name == "template" => self.in_head(doc, Token::EndTag(t)),
            Token::EndTag(_) => None,
            Token::Eof => {
                if !self.has(N::Template) {
                    self.stop();
                    return None;
                }
                self.pop_until_html(N::Template);
                self.clear_af_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode();
                Some(Token::Eof)
            }
        }
    }

    fn after_body(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                if !ws.is_empty() {
                    self.in_body(doc, Token::Chars(ws));
                }
                if rest.is_empty() {
                    return None;
                }
                self.mode = Mode::InBody;
                Some(Token::Chars(rest))
            }
            Token::Comment(c) => {
                let at = self.at_html(doc);
                self.insert_comment(doc, c, at);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                let at = self.at_html(doc);
                self.insert_pi(doc, target, data, at);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) if t.name == "html" => self.in_body(doc, Token::StartTag(t)),
            Token::EndTag(t) if t.name == "html" => {
                if self.context.is_none() {
                    self.mode = Mode::AfterAfterBody;
                }
                None
            }
            Token::Eof => {
                self.stop();
                None
            }
            t => {
                self.mode = Mode::InBody;
                Some(t)
            }
        }
    }

    fn in_frameset(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                self.insert_text(doc, &ws);
                None
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::StartTag(t) => match t.name.as_str() {
                "html" => self.in_body(doc, Token::StartTag(t)),
                "frameset" => {
                    self.insert_html(doc, &t);
                    None
                }
                "frame" => {
                    self.insert_void(doc, &t);
                    None
                }
                "noframes" => self.in_head(doc, Token::StartTag(t)),
                _ => None,
            },
            Token::EndTag(t) if t.name == "frameset" => {
                if self.stack.len() > 1 {
                    self.pop();
                    if self.context.is_none() && !self.current_is(N::Frameset) {
                        self.mode = Mode::AfterFrameset;
                    }
                }
                None
            }
            Token::Eof => {
                self.stop();
                None
            }
            _ => None,
        }
    }

    fn after_frameset(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                self.insert_text(doc, &ws);
                None
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::StartTag(t) if t.name == "html" => self.in_body(doc, Token::StartTag(t)),
            Token::EndTag(t) if t.name == "html" => {
                self.mode = Mode::AfterAfterFrameset;
                None
            }
            Token::StartTag(t) if t.name == "noframes" => self.in_head(doc, Token::StartTag(t)),
            Token::Eof => {
                self.stop();
                None
            }
            _ => None,
        }
    }

    fn after_after_body(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Comment(c) => {
                let at = self.at_document(doc);
                self.insert_comment(doc, c, at);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                let at = self.at_document(doc);
                self.insert_pi(doc, target, data, at);
                None
            }
            Token::Doctype(_) => self.in_body(doc, token),
            Token::StartTag(ref t) if t.name == "html" => self.in_body(doc, token),
            Token::Chars(s) => {
                let (ws, rest) = split_ws(s);
                if !ws.is_empty() {
                    self.in_body(doc, Token::Chars(ws));
                }
                if rest.is_empty() {
                    return None;
                }
                self.mode = Mode::InBody;
                Some(Token::Chars(rest))
            }
            Token::Eof => {
                self.stop();
                None
            }
            t => {
                self.mode = Mode::InBody;
                Some(t)
            }
        }
    }

    fn after_after_frameset(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Comment(c) => {
                let at = self.at_document(doc);
                self.insert_comment(doc, c, at);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                let at = self.at_document(doc);
                self.insert_pi(doc, target, data, at);
                None
            }
            Token::Doctype(_) => self.in_body(doc, token),
            Token::StartTag(ref t) if t.name == "html" => self.in_body(doc, token),
            Token::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                if !ws.is_empty() {
                    self.in_body(doc, Token::Chars(ws));
                }
                None
            }
            Token::Eof => {
                self.stop();
                None
            }
            Token::StartTag(t) if t.name == "noframes" => self.in_head(doc, Token::StartTag(t)),
            _ => None,
        }
    }

    // ------------------------------------------------------ contenido foraneo

    fn foreign(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        match token {
            Token::Null => {
                self.insert_text(doc, "\u{FFFD}");
                None
            }
            Token::Chars(s) => {
                self.insert_text(doc, &s);
                if s.contains(|c| !is_ws(c)) {
                    self.frameset_ok = false;
                }
                None
            }
            Token::Comment(c) => {
                self.insert_comment(doc, c, None);
                None
            }
            Token::ProcessingInstruction { target, data } => {
                self.insert_pi(doc, target, data, None);
                None
            }
            Token::Doctype(_) => None,
            Token::StartTag(t) if breaks_out(&t) => self.foreign_breakout(doc, Token::StartTag(t)),
            Token::EndTag(t) if t.name == "br" || t.name == "p" => self.foreign_breakout(doc, Token::EndTag(t)),
            Token::StartTag(mut t) => {
                let ns = self.adjusted_current().map_or(Namespace::Html, |e| e.ns);
                match ns {
                    Namespace::MathMl => adjust_mathml_attrs(&mut t),
                    Namespace::Svg => {
                        if let Some(n) = adjust_svg_tag(&t.name) {
                            t.name = n.to_owned();
                        }
                        adjust_svg_attrs(&mut t);
                    }
                    Namespace::Html | Namespace::Other => {}
                }
                let id = self.insert_element(doc, &t, ns);
                if t.self_closing {
                    self.pop();
                    if t.name == "script" && ns == Namespace::Svg {
                        self.script = Some(id);
                    }
                }
                None
            }
            Token::EndTag(t) if t.name == "script" && self.current().is_some_and(|e| e.ns == Namespace::Svg && e.local == N::Script) => {
                if let Some(e) = self.pop() {
                    self.script = Some(e.id);
                }
                None
            }
            Token::EndTag(t) => {
                let mut i = self.stack.len().checked_sub(1)?;
                loop {
                    if i == 0 {
                        return None;
                    }
                    if self.stack[i].name.as_str().eq_ignore_ascii_case(&t.name) {
                        while self.stack.len() > i {
                            crate::work::add(1);
                            self.pop();
                        }
                        return None;
                    }
                    i -= 1;
                    if self.stack[i].ns == Namespace::Html {
                        let mode = self.mode;
                        return self.by_mode(doc, mode, Token::EndTag(t));
                    }
                }
            }
            Token::Eof => None,
        }
    }

    fn foreign_breakout(&mut self, doc: &mut Document, token: Token) -> Option<Token> {
        while let Some(e) = self.current() {
            crate::work::add(1);
            if e.ns == Namespace::Html || e.is_mathml_text_ip() || e.is_html_ip() {
                break;
            }
            if self.stack.len() <= 1 {
                break;
            }
            self.pop();
        }
        let mode = self.mode;
        self.by_mode(doc, mode, token)
    }
}

/// Copia profunda iterativa de un subarbol (sin enlazar la copia).
fn clone_subtree(doc: &mut Document, top: NodeId) -> NodeId {
    let copy_one = |doc: &mut Document, n: NodeId| -> NodeId {
        let data = match doc.get(n).map(|x| x.data.clone()) {
            Some(NodeData::Element(mut e)) => {
                if e.template_contents.is_some() {
                    e.template_contents = Some(doc.create(NodeData::DocumentFragment));
                }
                NodeData::Element(e)
            }
            Some(d) => d,
            None => NodeData::Text(String::new()),
        };
        doc.create(data)
    };
    let root = copy_one(doc, top);
    let mut stack = vec![(top, root)];
    while let Some((src, dst)) = stack.pop() {
        crate::work::add(1);
        let kids: Vec<NodeId> = doc.children(src).collect();
        for k in kids {
            crate::work::add(1);
            let c = copy_one(doc, k);
            let _ = doc.append(dst, c);
            stack.push((k, c));
        }
    }
    root
}

const SECTION_SCOPE: [N; 3] = [N::Tbody, N::Thead, N::Tfoot];

fn entry_for(id: NodeId, e: &Element) -> Entry {
    let local = N::of(&e.name.as_str());
    let html_annotation = e.namespace == Namespace::MathMl
        && local == N::AnnotationXml
        && e.attr("encoding").is_some_and(|v| v.eq_ignore_ascii_case("text/html") || v.eq_ignore_ascii_case("application/xhtml+xml"));
    Entry { id, ns: e.namespace, local, name: e.name, html_annotation }
}

fn same_attrs(a: &[Attr], b: &[Attr]) -> bool {
    a.len() == b.len() && crate::work::counted(a).all(|x| crate::work::counted(b).any(|y| y.name == x.name && y.value == x.value))
}

fn breaks_out(t: &Tag) -> bool {
    match t.name.as_str() {
        "b" | "big" | "blockquote" | "body" | "br" | "center" | "code" | "dd" | "div" | "dl" | "dt" | "em" | "embed" | "h1" | "h2" | "h3" | "h4" | "h5"
        | "h6" | "head" | "hr" | "i" | "img" | "li" | "listing" | "menu" | "meta" | "nobr" | "ol" | "p" | "pre" | "ruby" | "s" | "small" | "span"
        | "strong" | "strike" | "sub" | "sup" | "table" | "tt" | "u" | "ul" | "var" => true,
        "font" => t.attrs.iter().any(|a| matches!(a.name.as_str(), "color" | "face" | "size")),
        _ => false,
    }
}

fn adjust_mathml_attrs(t: &mut Tag) {
    for a in &mut t.attrs {
        crate::work::add(1);
        if a.name == "definitionurl" {
            a.name = "definitionURL".to_owned();
        }
    }
}

fn adjust_svg_attrs(t: &mut Tag) {
    for a in &mut t.attrs {
        crate::work::add(1);
        if let Some(n) = adjust_svg_attr(&a.name) {
            a.name = n.to_owned();
        }
    }
}

/// Algoritmo "extracting a character encoding from a meta element".
pub(crate) fn charset_from_content(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let mut pos = 0;
    loop {
        let rel = find_ci(&b[pos..], b"charset")?;
        pos += rel + 7;
        while pos < b.len() && is_ws(b[pos] as char) {
            crate::work::add(1);
            pos += 1;
        }
        if b.get(pos) != Some(&b'=') {
            continue;
        }
        pos += 1;
        while pos < b.len() && is_ws(b[pos] as char) {
            crate::work::add(1);
            pos += 1;
        }
        return match b.get(pos)? {
            q @ (b'"' | b'\'') => {
                let end = b[pos + 1..].iter().position(|c| c == q)?;
                Some(&s[pos + 1..pos + 1 + end])
            }
            _ => {
                let end = b[pos..].iter().position(|&c| is_ws(c as char) || c == b';').unwrap_or(b.len() - pos);
                Some(&s[pos..pos + end])
            }
        };
    }
}

fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle))
}

fn doctype_quirks(d: &Doctype) -> QuirksMode {
    const EXACT_PUBLIC: [&str; 3] = ["-//w3o//dtd w3 html strict 3.0//en//", "-/w3c/dtd html 4.0 transitional/en", "html"];
    const PREFIXES: &[&str] = &[
        "+//silmaril//dtd html pro v0r11 19970101//",
        "-//as//dtd html 3.0 aswedit + extensions//",
        "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
        "-//ietf//dtd html 2.0 level 1//",
        "-//ietf//dtd html 2.0 level 2//",
        "-//ietf//dtd html 2.0 strict level 1//",
        "-//ietf//dtd html 2.0 strict level 2//",
        "-//ietf//dtd html 2.0 strict//",
        "-//ietf//dtd html 2.0//",
        "-//ietf//dtd html 2.1e//",
        "-//ietf//dtd html 3.0//",
        "-//ietf//dtd html 3.2 final//",
        "-//ietf//dtd html 3.2//",
        "-//ietf//dtd html 3//",
        "-//ietf//dtd html level 0//",
        "-//ietf//dtd html level 1//",
        "-//ietf//dtd html level 2//",
        "-//ietf//dtd html level 3//",
        "-//ietf//dtd html strict level 0//",
        "-//ietf//dtd html strict level 1//",
        "-//ietf//dtd html strict level 2//",
        "-//ietf//dtd html strict level 3//",
        "-//ietf//dtd html strict//",
        "-//ietf//dtd html//",
        "-//metrius//dtd metrius presentational//",
        "-//microsoft//dtd internet explorer 2.0 html strict//",
        "-//microsoft//dtd internet explorer 2.0 html//",
        "-//microsoft//dtd internet explorer 2.0 tables//",
        "-//microsoft//dtd internet explorer 3.0 html strict//",
        "-//microsoft//dtd internet explorer 3.0 html//",
        "-//microsoft//dtd internet explorer 3.0 tables//",
        "-//netscape comm. corp.//dtd html//",
        "-//netscape comm. corp.//dtd strict html//",
        "-//o'reilly and associates//dtd html 2.0//",
        "-//o'reilly and associates//dtd html extended 1.0//",
        "-//o'reilly and associates//dtd html extended relaxed 1.0//",
        "-//sq//dtd html 2.0 hotmetal + extensions//",
        "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
        "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
        "-//spyglass//dtd html 2.0 extended//",
        "-//sun microsystems corp.//dtd hotjava html//",
        "-//sun microsystems corp.//dtd hotjava strict html//",
        "-//w3c//dtd html 3 1995-03-24//",
        "-//w3c//dtd html 3.2 draft//",
        "-//w3c//dtd html 3.2 final//",
        "-//w3c//dtd html 3.2//",
        "-//w3c//dtd html 3.2s draft//",
        "-//w3c//dtd html 4.0 frameset//",
        "-//w3c//dtd html 4.0 transitional//",
        "-//w3c//dtd html experimental 19960712//",
        "-//w3c//dtd html experimental 970421//",
        "-//w3c//dtd w3 html//",
        "-//w3o//dtd w3 html 3.0//",
        "-//webtechs//dtd mozilla html 2.0//",
        "-//webtechs//dtd mozilla html//",
    ];
    if d.force_quirks || d.name.as_deref() != Some("html") {
        return QuirksMode::Quirks;
    }
    let public = d.public_id.as_deref().map(str::to_ascii_lowercase);
    let system = d.system_id.as_deref().map(str::to_ascii_lowercase);
    let p = public.as_deref().unwrap_or("");
    let starts = |prefix: &str| public.is_some() && p.starts_with(prefix);
    if public.is_some() && EXACT_PUBLIC.contains(&p) {
        return QuirksMode::Quirks;
    }
    if system.as_deref() == Some("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd") {
        return QuirksMode::Quirks;
    }
    if PREFIXES.iter().any(|x| starts(x)) {
        return QuirksMode::Quirks;
    }
    let html401 = starts("-//w3c//dtd html 4.01 frameset//") || starts("-//w3c//dtd html 4.01 transitional//");
    if system.is_none() && html401 {
        return QuirksMode::Quirks;
    }
    if starts("-//w3c//dtd xhtml 1.0 frameset//") || starts("-//w3c//dtd xhtml 1.0 transitional//") {
        return QuirksMode::LimitedQuirks;
    }
    if system.is_some() && html401 {
        return QuirksMode::LimitedQuirks;
    }
    QuirksMode::NoQuirks
}

/// Si dos nodos comparten raiz.
fn same_tree(doc: &Document, a: NodeId, b: NodeId) -> bool {
    let root = |n| doc.ancestors(n).last().unwrap_or(n);
    root(a) == root(b)
}
