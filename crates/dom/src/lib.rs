//! Arbol DOM en arena.
//!
//! Los nodos viven en un `Vec` y se nombran con [`NodeId`] generacional: un id de un nodo
//! liberado no resuelve a otro nodo, aunque su hueco se haya reutilizado. Todos los recorridos
//! son iterativos, porque la profundidad del arbol la decide la pagina.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod atom;
mod classes;
mod custom;
mod hash;
mod ids;
mod shadow;
mod stamps;
mod tree;

pub use atom::{Atom, MAX_ATOM_BYTES, MAX_ATOMS};
pub use classes::class_bit;
pub use custom::{CustomState, is_valid_custom_element_name};
pub use hash::{FastHasher, FastMap};
pub use ids::{MAX_INDEXED_IDS, document_names, window_names};
pub use shadow::{FlatChildren, ShadowMode, ShadowRoot, can_host_shadow};
pub use stamps::{ChildCursor, DEP_CLASS, DEP_HREF, DEP_NAME, DEP_OWNER};
pub use tree::{Ancestors, Children, DescendantElements, Descendants};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId {
    index: u32,
    generation: u32,
}

impl NodeId {
    /// Hueco del nodo en la arena, para tablas laterales densas. Se reutiliza al liberar el nodo:
    /// la tabla debe guardar tambien el `NodeId` y compararlo.
    pub fn index(self) -> usize {
        self.index as usize
    }
}

pub const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";
pub const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
pub const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Namespace {
    Html,
    Svg,
    MathMl,
    /// Cualquier otro, o ninguno (documentos XML, `createElementNS`): sin lo propio de HTML ni de
    /// SVG, sea cual sea su nombre. El URI lo guarda quien lo necesita.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum QuirksMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attribute {
    /// URI del espacio de nombres; `None` en los atributos corrientes.
    pub namespace: Option<Atom>,
    /// Prefijo de espacio de nombres (`xlink`, `xml`, `xmlns`), si lo hay.
    pub prefix: Option<Atom>,
    /// Nombre local.
    pub name: Atom,
    pub value: Box<str>,
}

impl Attribute {
    /// Atributo corriente, sin prefijo ni espacio de nombres.
    pub fn new(name: impl Into<Atom>, value: &str) -> Self {
        Self { namespace: None, prefix: None, name: name.into(), value: value.into() }
    }
}

#[derive(Clone, Debug)]
pub struct Element {
    pub namespace: Namespace,
    pub name: Atom,
    pub attributes: Vec<Attribute>,
    /// Fragmento con el contenido de un `<template>`.
    pub template_contents: Option<NodeId>,
    class_mask: classes::ClassMask,
}

impl Element {
    pub fn new(namespace: Namespace, name: impl Into<Atom>) -> Self {
        Self { namespace, name: name.into(), attributes: Vec::new(), template_contents: None, class_mask: Default::default() }
    }

    pub fn is_html(&self, name: &str) -> bool {
        self.namespace == Namespace::Html && self.name == *name
    }

    /// Un `<style>`, de HTML o de SVG: los dos traen una hoja para todo el documento.
    pub fn is_style(&self) -> bool {
        matches!(self.namespace, Namespace::Html | Namespace::Svg) && self.name == *"style"
    }

    /// Un `<script>` que puede ejecutarse: de HTML o de SVG.
    pub fn is_script(&self) -> bool {
        matches!(self.namespace, Namespace::Html | Namespace::Svg) && self.name == *"script"
    }

    /// Valor de un atributo sin espacio de nombres, el que miran `id`, `class` y los selectores: el
    /// que otro espacio de nombres llame igual, aun sin prefijo, es otro atributo.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|a| a.namespace.is_none() && a.name == *name).map(|a| &*a.value)
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id").filter(|id| !id.is_empty())
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }
}

#[derive(Clone, Debug)]
pub enum NodeData {
    Document,
    DocumentFragment,
    Doctype { name: Box<str>, public_id: Box<str>, system_id: Box<str> },
    Element(Element),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: Box<str>, data: Box<str> },
}

#[derive(Debug)]
pub struct Node {
    pub data: NodeData,
    parent: Option<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    n_children: u32,
    n_elements: u32,
    /// Version del ultimo cambio en la lista de hijos y en cualquier parte del subarbol.
    child_stamp: u64,
    subtree_stamp: u64,
}

impl Node {
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }
    pub fn prev_sibling(&self) -> Option<NodeId> {
        self.prev
    }
    pub fn next_sibling(&self) -> Option<NodeId> {
        self.next
    }
    pub fn first_child(&self) -> Option<NodeId> {
        self.first_child
    }
    pub fn last_child(&self) -> Option<NodeId> {
        self.last_child
    }
    pub fn as_element(&self) -> Option<&Element> {
        match &self.data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match &self.data {
            NodeData::Text(t) => Some(t),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DomError {
    /// El id corresponde a un nodo ya liberado.
    StaleNode,
    /// La operacion crearia un ciclo o colgaria hijos de un nodo que no los admite.
    HierarchyRequest,
    /// El nodo de referencia no es hijo del padre indicado.
    NotFound,
}

struct Slot {
    generation: u32,
    node: Option<Node>,
}

pub struct Document {
    slots: Vec<Slot>,
    free: Vec<u32>,
    /// La pila de `free_subtree`, vacia entre llamadas.
    freeing: Vec<NodeId>,
    root: NodeId,
    version: u64,
    stamps: stamps::Stamps,
    /// Formulario que el parser asocio a cada control. Aparte porque pocos nodos lo tienen.
    form_owners: FastMap<NodeId, NodeId>,
    /// Estado de elemento personalizado guardado (los demas se deducen del nombre).
    custom: FastMap<NodeId, CustomState>,
    /// Raiz de sombra -> sus datos.
    shadows: FastMap<NodeId, ShadowRoot>,
    /// Anfitrion -> raiz de sombra.
    shadow_of: FastMap<NodeId, NodeId>,
    /// Slot -> nodos asignados, en orden.
    assigned: FastMap<NodeId, Vec<NodeId>>,
    /// Nodo asignado -> su slot y su posicion en el.
    slot_of: FastMap<NodeId, (NodeId, u32)>,
    /// Cambios del arbol aplanado pendientes de leer por el estilo y el layout.
    flat_changes: std::cell::RefCell<Vec<NodeId>>,
    /// Hojas adoptadas (`adoptedStyleSheets`) por raiz de arbol, opacas para este crate.
    adopted: FastMap<NodeId, Vec<std::rc::Rc<dyn std::any::Any>>>,
    adopted_version: u64,
    /// Version del ultimo cambio que puede tocar las hojas de los arboles de sombra.
    shadow_sheets_version: u64,
    /// Asignaciones manuales (`slot.assign()`).
    manual: FastMap<NodeId, Vec<NodeId>>,
    slot_changes: Vec<NodeId>,
    pub quirks_mode: QuirksMode,
    /// `document.designMode` activado: todo lo que no diga otra cosa es editable.
    pub design_mode: bool,
    /// Se ha creado alguna vez un `<base>` HTML: si no, la URL base no depende del arbol.
    base_seen: bool,
    /// Elementos por `id` (ver `ids.rs`).
    ids: std::cell::RefCell<ids::IdIndex>,
    /// Quien quiere saber de los nombres que `document` puede pasar a dar (ver `ids.rs`).
    names: Option<ids::NameWatch>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let root = NodeId { index: 0, generation: 0 };
        let mut doc = Self {
            slots: Vec::new(),
            free: Vec::new(),
            freeing: Vec::new(),
            root,
            version: 0,
            stamps: Default::default(),
            form_owners: Default::default(),
            custom: Default::default(),
            shadows: Default::default(),
            shadow_of: Default::default(),
            assigned: Default::default(),
            slot_of: Default::default(),
            flat_changes: Default::default(),
            adopted: Default::default(),
            adopted_version: 0,
            shadow_sheets_version: 0,
            manual: Default::default(),
            slot_changes: Vec::new(),
            quirks_mode: QuirksMode::default(),
            design_mode: false,
            base_seen: false,
            ids: Default::default(),
            names: None,
        };
        doc.create(NodeData::Document);
        doc
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Cambia con cada mutacion; sirve para invalidar estilo y layout.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Nodos vivos, incluidos los separados del arbol.
    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    /// Siempre falso: el nodo documento existe mientras exista `Document`.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Puede haber un `<base>` HTML en el documento (se creo alguno). Si es `false`, buscarlo
    /// por el arbol no hace falta: la URL base es la del documento.
    pub fn may_have_base(&self) -> bool {
        self.base_seen
    }

    /// Crea un nodo separado del arbol.
    pub fn create(&mut self, data: NodeData) -> NodeId {
        if let NodeData::Element(e) = &data {
            // Puede llegar cambiado despues de haberse consultado.
            e.class_mask.forget();
        }
        if let NodeData::Element(e) = &data
            && e.is_html("base")
        {
            self.base_seen = true;
        }
        let indexed = matches!(&data, NodeData::Element(e) if e.id().is_some() || e.attr("name").is_some());
        if let NodeData::Element(e) = &data
            && e.attr("form").is_some()
        {
            self.stamps.outside_owners = true;
        }
        let node = Node {
            data,
            parent: None,
            prev: None,
            next: None,
            first_child: None,
            last_child: None,
            n_children: 0,
            n_elements: 0,
            child_stamp: 0,
            subtree_stamp: 0,
        };
        self.version += 1;
        let id = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            NodeId { index, generation: slot.generation }
        } else {
            let index = u32::try_from(self.slots.len()).expect("mas de 2^32 nodos");
            self.slots.push(Slot { generation: 0, node: Some(node) });
            NodeId { index, generation: 0 }
        };
        if indexed {
            self.id_touch(id, None);
            self.name_touch(id);
        }
        id
    }

    pub fn create_element(&mut self, name: &str) -> NodeId {
        self.create(NodeData::Element(Element::new(Namespace::Html, name)))
    }

    pub fn create_text(&mut self, text: impl Into<String>) -> NodeId {
        self.create(NodeData::Text(text.into()))
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation { slot.node.as_ref() } else { None }
    }

    /// Acceso mutable a los datos del nodo. Cuenta como mutacion.
    pub fn data_mut(&mut self, id: NodeId) -> Option<&mut NodeData> {
        self.data_mut_as(id, None)
    }

    /// `attr`: el unico atributo que va a cambiar, si se sabe.
    fn data_mut_as(&mut self, id: NodeId, attr: Option<&str>) -> Option<&mut NodeData> {
        self.version += 1;
        // Un `<style>` o el texto de uno.
        if !self.shadows.is_empty() && (self.brings_sheet(id) || self.get(id).and_then(|n| n.parent()).is_some_and(|p| self.brings_sheet(p))) {
            self.shadow_sheets_version = self.version;
        }
        if let Some(e) = self.element(id) {
            // Puede cambiar sus clases, su `id` o su `name` (o dejar de ser un elemento).
            e.class_mask.forget();
            self.id_touch(id, Some(e));
            if attr.is_none_or(|a| a == "id" || a == "name") {
                self.name_leave(id);
                self.name_touch(id);
            }
            let version = self.version;
            self.stamps.attr_changed(attr, version);
        }
        self.node_mut(id).map(|n| &mut n.data)
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        self.get(id)?.as_element()
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        self.element_mut_as(id, None)
    }

    fn element_mut_as(&mut self, id: NodeId, attr: Option<&str>) -> Option<&mut Element> {
        match self.data_mut_as(id, attr)? {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id)?.attr(name)
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let Some(e) = self.element_attr_mut(id, name) else { return };
        match e.attributes.iter_mut().find(|a| a.namespace.is_none() && a.name == *name) {
            Some(a) => a.value = value.into(),
            None => e.attributes.push(Attribute::new(name, value)),
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if let Some(e) = self.element_attr_mut(id, name) {
            e.attributes.retain(|a| a.namespace.is_some() || a.name != *name);
        }
    }

    /// Formulario asociado por el parser a un control, si ambos siguen vivos.
    pub fn parser_form_owner(&self, control: NodeId) -> Option<NodeId> {
        self.form_owners.get(&control).copied().filter(|&f| self.get(f).is_some())
    }

    /// Asocia un control a su formulario, o lo desasocia con `None`.
    pub fn set_parser_form_owner(&mut self, control: NodeId, form: Option<NodeId>) {
        match form {
            Some(f) if self.get(control).is_some() => {
                self.stamps.outside_owners = true;
                self.form_owners.insert(control, f);
            }
            _ => {
                self.form_owners.remove(&control);
            }
        }
    }

    /// Elemento raiz (`<html>` en documentos HTML).
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(self.root).find(|&n| self.element(n).is_some())
    }

    /// Primer elemento conectado con ese id, en orden de documento.
    pub fn element_by_id(&self, id: &str) -> Option<NodeId> {
        self.element_by_id_in(self.root, id)
    }

    /// Concatena el texto de todos los descendientes.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        if let Some(t) = self.get(id).and_then(Node::as_text) {
            out.push_str(t);
        }
        for n in self.descendants(id) {
            if let Some(t) = self.get(n).and_then(Node::as_text) {
                out.push_str(t);
            }
        }
        out
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation == id.generation { slot.node.as_mut() } else { None }
    }
}
