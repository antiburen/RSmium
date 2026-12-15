//! Arbol DOM en arena.
//!
//! Los nodos viven en un `Vec` y se nombran con [`NodeId`] generacional: un id de un nodo
//! liberado no resuelve a otro nodo, aunque su hueco se haya reutilizado. Todos los recorridos
//! son iterativos, porque la profundidad del arbol la decide la pagina.

mod atom;
mod tree;

pub use atom::Atom;
pub use tree::{Ancestors, Children, Descendants};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId {
    index: u32,
    generation: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Namespace {
    Html,
    Svg,
    MathMl,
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
    /// Prefijo de espacio de nombres (`xlink`, `xml`, `xmlns`), si lo hay.
    pub prefix: Option<Atom>,
    /// Nombre local.
    pub name: Atom,
    pub value: Box<str>,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub namespace: Namespace,
    pub name: Atom,
    pub attributes: Vec<Attribute>,
    /// Fragmento con el contenido de un `<template>`.
    pub template_contents: Option<NodeId>,
}

impl Element {
    pub fn new(namespace: Namespace, name: impl Into<Atom>) -> Self {
        Self { namespace, name: name.into(), attributes: Vec::new(), template_contents: None }
    }

    pub fn is_html(&self, name: &str) -> bool {
        self.namespace == Namespace::Html && self.name == *name
    }

    /// Valor de un atributo sin prefijo.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.prefix.is_none() && a.name == *name)
            .map(|a| &*a.value)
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
    root: NodeId,
    version: u64,
    pub quirks_mode: QuirksMode,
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
            root,
            version: 0,
            quirks_mode: QuirksMode::default(),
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

    /// Crea un nodo separado del arbol.
    pub fn create(&mut self, data: NodeData) -> NodeId {
        let node =
            Node { data, parent: None, prev: None, next: None, first_child: None, last_child: None };
        self.version += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            return NodeId { index, generation: slot.generation };
        }
        let index = u32::try_from(self.slots.len()).expect("mas de 2^32 nodos");
        self.slots.push(Slot { generation: 0, node: Some(node) });
        NodeId { index, generation: 0 }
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
        self.version += 1;
        self.node_mut(id).map(|n| &mut n.data)
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        self.get(id)?.as_element()
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match self.data_mut(id)? {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id)?.attr(name)
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let Some(e) = self.element_mut(id) else { return };
        match e.attributes.iter_mut().find(|a| a.prefix.is_none() && a.name == *name) {
            Some(a) => a.value = value.into(),
            None => {
                e.attributes.push(Attribute { prefix: None, name: name.into(), value: value.into() })
            }
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if let Some(e) = self.element_mut(id) {
            e.attributes.retain(|a| a.prefix.is_some() || a.name != *name);
        }
    }

    /// Elemento raiz (`<html>` en documentos HTML).
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(self.root).find(|&n| self.element(n).is_some())
    }

    /// Primer elemento conectado con ese id, en orden de documento.
    pub fn element_by_id(&self, id: &str) -> Option<NodeId> {
        self.descendants(self.root).find(|&n| self.element(n).and_then(Element::id) == Some(id))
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
