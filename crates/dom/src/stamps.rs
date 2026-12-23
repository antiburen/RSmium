//! Marcas de cambio por nodo, para que las colecciones vivas sepan si siguen valiendo, y el
//! recorrido de los hijos con cursor, para que leerlos por indice cueste un paso.

use crate::{Document, Element, NodeId};
use std::cell::Cell;

/// Atributos de los que dependen algunas colecciones (mascara de [`Document::attrs_changed_since`]).
pub const DEP_CLASS: u8 = 1;
pub const DEP_HREF: u8 = 2;
pub const DEP_NAME: u8 = 4;
/// `id`, `for`, `form` y `type`: a que control o formulario pertenece algo.
pub const DEP_OWNER: u8 = 8;

/// Ultimo hijo leido por indice en la lista de hijos de un nodo.
#[derive(Clone, Copy, Default, Debug)]
pub struct ChildCursor {
    stamp: u64,
    at: Option<(u32, NodeId)>,
}

/// Estado de las marcas del documento.
#[derive(Default)]
pub(crate) struct Stamps {
    /// Ultimo cambio de un atributo de cada grupo `DEP_*`.
    attrs: [u64; 4],
    /// La version mas alta con la que se ha guardado una coleccion de descendientes: un nodo
    /// marcado despues ya tiene marcados tambien sus ancestros.
    read: Cell<u64>,
    /// Cambios de estado que no estan en el arbol (la seleccion de las opciones).
    state: Cell<u64>,
    /// Nodos visitados al recorrer colecciones (para medir que no se repiten recorridos).
    walked: Cell<u64>,
    /// Algun control pudo asociarse alguna vez a un formulario que no lo contiene (`form=` o
    /// el parser): si no, los de un formulario estan todos dentro de el.
    pub(crate) outside_owners: bool,
}

impl Stamps {
    pub(crate) fn attr_changed(&mut self, name: Option<&str>, version: u64) {
        let mask = match name {
            None => DEP_CLASS | DEP_HREF | DEP_NAME | DEP_OWNER,
            Some("class") => DEP_CLASS,
            Some("href") => DEP_HREF,
            Some("name") => DEP_NAME,
            Some("form") => {
                self.outside_owners = true;
                DEP_OWNER
            }
            Some("id" | "for" | "type") => DEP_OWNER,
            Some(_) => 0,
        };
        for (i, stamp) in self.attrs.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *stamp = version;
            }
        }
    }
}

impl Document {
    /// Anota que la lista de hijos de `parent` gano (`added`) o perdio el hijo `child`.
    pub(crate) fn children_changed(&mut self, parent: NodeId, child: NodeId, added: bool) {
        let version = self.version;
        let element = self.element(child).is_some();
        if let Some(p) = self.node_mut(parent) {
            p.child_stamp = version;
            let d = if added { 1 } else { u32::MAX };
            p.n_children = p.n_children.wrapping_add(d);
            if element {
                p.n_elements = p.n_elements.wrapping_add(d);
            }
        }
        self.mark_subtree(parent);
        if !self.shadows.is_empty() && (self.brings_sheet(parent) || self.brings_sheet(child) || self.descendants(child).any(|n| self.brings_sheet(n))) {
            self.shadow_sheets_version = version;
        }
        // Quitado, el nodo puede pasar a ser la raiz de su propio arbol.
        if !added && let Some(c) = self.node_mut(child) {
            c.subtree_stamp = version;
        }
    }

    fn mark_subtree(&mut self, from: NodeId) {
        let (read, version) = (self.stamps.read.get(), self.version);
        let mut cur = Some(from);
        while let Some(n) = cur.and_then(|id| self.node_mut(id)) {
            let marked = n.subtree_stamp > read;
            n.subtree_stamp = version;
            cur = if marked { None } else { n.parent };
        }
    }

    /// Puede haber controles cuyo formulario no sea un ancestro suyo.
    pub fn has_outside_form_owners(&self) -> bool {
        self.stamps.outside_owners
    }

    /// Algun hijo se anadio o se quito despues de la version `since`.
    pub fn children_changed_since(&self, node: NodeId, since: u64) -> bool {
        self.get(node).is_none_or(|n| n.child_stamp > since)
    }

    /// Cambio la forma del subarbol de `node` (o salio de su padre) despues de la version
    /// `since`. Solo para colecciones guardadas tras [`Document::mark_read`].
    pub fn subtree_changed_since(&self, node: NodeId, since: u64) -> bool {
        self.get(node).is_none_or(|n| n.subtree_stamp > since)
    }

    /// Se va a guardar una coleccion de descendientes con la version actual.
    pub fn mark_read(&self) {
        self.stamps.read.set(self.version);
    }

    /// Algun atributo de los grupos `deps` (`DEP_*`) cambio despues de la version `since`.
    pub fn attrs_changed_since(&self, deps: u8, since: u64) -> bool {
        self.stamps.attrs.iter().enumerate().any(|(i, &s)| deps & (1 << i) != 0 && s > since)
    }

    /// Como [`Document::element_mut`], cuando solo va a cambiar el atributo `name`.
    pub fn element_attr_mut(&mut self, id: NodeId, name: &str) -> Option<&mut Element> {
        self.element_mut_as(id, Some(name))
    }

    /// Cambio un estado del que dependen colecciones y que no esta en el arbol.
    pub fn note_state_change(&self) {
        self.stamps.state.set(self.stamps.state.get() + 1);
    }

    pub fn state_stamp(&self) -> u64 {
        self.stamps.state.get()
    }

    /// Suma `nodes` a los visitados al recorrer colecciones.
    pub fn note_walk(&self, nodes: u64) {
        self.stamps.walked.set(self.stamps.walked.get() + nodes);
    }

    /// Nodos visitados hasta ahora al recorrer colecciones.
    pub fn walked(&self) -> u64 {
        self.stamps.walked.get()
    }

    /// Cuantos hijos (o solo los que son elementos) tiene `parent`, sin recorrerlos.
    pub fn child_count(&self, parent: NodeId, elements_only: bool) -> u32 {
        self.get(parent).map_or(0, |p| if elements_only { p.n_elements } else { p.n_children })
    }

    /// El hijo numero `index` de `parent` (contando solo elementos con `elements_only`), desde
    /// lo que quede mas cerca: el primero, el ultimo o el ultimo que se leyo con `cursor`.
    pub fn child_at(&self, parent: NodeId, elements_only: bool, index: u32, cursor: &Cell<ChildCursor>) -> Option<NodeId> {
        let count = self.child_count(parent, elements_only);
        if index >= count {
            return None;
        }
        let p = self.get(parent)?;
        let wanted = |id: NodeId| !elements_only || self.element(id).is_some();
        let mut walked = 0;
        // El primero o el ultimo que cuente.
        let mut end = |mut id: Option<NodeId>, forward: bool| loop {
            let n = id?;
            walked += 1;
            if wanted(n) {
                break Some(n);
            }
            let node = self.get(n)?;
            id = if forward { node.next_sibling() } else { node.prev_sibling() };
        };
        let last = count - 1;
        let c = cursor.get();
        let near = c.at.filter(|&(i, _)| c.stamp == p.child_stamp && i.abs_diff(index) <= index.min(last - index));
        let (mut i, mut id) = match near {
            Some(at) => at,
            None if index <= last - index => (0, end(p.first_child(), true)?),
            None => (last, end(p.last_child(), false)?),
        };
        while i != index {
            let forward = i < index;
            let node = self.get(id)?;
            let mut next = if forward { node.next_sibling() } else { node.prev_sibling() };
            id = loop {
                let n = next?;
                walked += 1;
                if wanted(n) {
                    break n;
                }
                let node = self.get(n)?;
                next = if forward { node.next_sibling() } else { node.prev_sibling() };
            };
            i = if forward { i + 1 } else { i - 1 };
        }
        cursor.set(ChildCursor { stamp: p.child_stamp, at: Some((index, id)) });
        self.note_walk(walked);
        Some(id)
    }
}
