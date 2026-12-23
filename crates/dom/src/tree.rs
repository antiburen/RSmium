//! Estructura del arbol: insercion, separacion, liberacion y recorridos.

use crate::{Document, DomError, Element, NodeData, NodeId};

impl Document {
    pub fn append(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        self.insert_before(parent, child, None)
    }

    /// Inserta `child` antes de `reference`, o al final si es `None`. Si ya estaba en el arbol,
    /// lo mueve. Un `DocumentFragment` no se inserta: se insertan sus hijos y queda vacio.
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> Result<(), DomError> {
        let parent_node = self.get(parent).ok_or(DomError::StaleNode)?;
        let child_node = self.get(child).ok_or(DomError::StaleNode)?;
        if !matches!(parent_node.data, NodeData::Document | NodeData::DocumentFragment | NodeData::Element(_))
            || matches!(child_node.data, NodeData::Document)
            || parent == child
            || (child_node.first_child.is_some() && self.ancestors(parent).any(|a| a == child))
        {
            return Err(DomError::HierarchyRequest);
        }
        if let Some(r) = reference
            && self.get(r).ok_or(DomError::StaleNode)?.parent != Some(parent)
        {
            return Err(DomError::NotFound);
        }
        if matches!(child_node.data, NodeData::DocumentFragment) {
            while let Some(c) = self.get(child).and_then(|n| n.first_child) {
                self.detach(c);
                self.link(parent, c, reference);
            }
            return Ok(());
        }
        // Insertar un nodo antes de si mismo equivale a insertarlo antes de su siguiente hermano.
        let reference = if reference == Some(child) { child_node.next } else { reference };
        self.detach(child);
        self.link(parent, child, reference);
        Ok(())
    }

    fn link(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) {
        let prev = match reference {
            Some(r) => self.get(r).and_then(|n| n.prev),
            None => self.get(parent).and_then(|n| n.last_child),
        };
        if let Some(n) = self.node_mut(child) {
            n.parent = Some(parent);
            n.prev = prev;
            n.next = reference;
        }
        match prev.and_then(|p| self.node_mut(p)) {
            Some(p) => p.next = Some(child),
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.first_child = Some(child);
                }
            }
        }
        match reference.and_then(|r| self.node_mut(r)) {
            Some(r) => r.prev = Some(child),
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.last_child = Some(child);
                }
            }
        }
        self.version += 1;
        self.children_changed(parent, child, true);
        self.shadow_after_link(parent, child);
    }

    /// Separa el nodo de su padre conservando su subarbol. No libera memoria.
    pub fn detach(&mut self, id: NodeId) {
        let Some(node) = self.node_mut(id) else { return };
        let Some(parent) = node.parent.take() else { return };
        let (prev, next) = (node.prev.take(), node.next.take());
        match prev.and_then(|p| self.node_mut(p)) {
            Some(p) => p.next = next,
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.first_child = next;
                }
            }
        }
        match next.and_then(|n| self.node_mut(n)) {
            Some(n) => n.prev = prev,
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.last_child = prev;
                }
            }
        }
        self.version += 1;
        self.children_changed(parent, id, false);
        self.shadow_after_unlink(parent, id);
        self.reset_form_owners(id);
    }

    /// Al quitar un subarbol se deshace lo que el parser asocio a traves de su borde (un control
    /// dentro y su formulario fuera, o al reves).
    fn reset_form_owners(&mut self, removed: NodeId) {
        if self.form_owners.is_empty() {
            return;
        }
        let inside = |n| n == removed || self.ancestors(n).any(|a| a == removed);
        let gone: Vec<NodeId> = self.form_owners.iter().filter(|&(&c, &f)| inside(c) != inside(f)).map(|(&c, _)| c).collect();
        for c in gone {
            self.form_owners.remove(&c);
        }
    }

    /// Separa y libera el nodo con todo su subarbol, incluido el contenido de `<template>`.
    /// Quien llama garantiza que nadie (por ejemplo JS) sigue usando esos nodos. El nodo
    /// documento no se puede liberar.
    pub fn free_subtree(&mut self, id: NodeId) {
        if id == self.root {
            return;
        }
        self.detach(id);
        // La pila es siempre la misma: se libera un arbol por cada hijo que se quita.
        let (mut stack, mut first) = (std::mem::take(&mut self.freeing), Some(id));
        while let Some(n) = first.take().or_else(|| stack.pop()) {
            stack.extend(self.children(n));
            stack.extend(self.element(n).and_then(|e| e.template_contents));
            stack.extend(self.shadow_root(n));
            self.shadow_forget(n);
            self.id_forget(n);
            self.form_owners.remove(&n);
            self.custom.remove(&n);
            let slot = &mut self.slots[n.index as usize];
            if slot.generation == n.generation && slot.node.take().is_some() {
                // Un hueco con la generacion agotada se retira en vez de repetir ids.
                if let Some(g) = slot.generation.checked_add(1) {
                    slot.generation = g;
                    self.free.push(n.index);
                }
            }
        }
        // La de un arbol enorme no se queda.
        if stack.capacity() <= 4096 {
            self.freeing = stack;
        }
        self.version += 1;
    }

    /// Sin hijos, contenido de `<template>` ni arbol de sombra: su subarbol es el solo.
    pub fn is_alone(&self, n: NodeId) -> bool {
        self.get(n).is_some_and(|x| x.first_child.is_none()) && self.element(n).is_none_or(|e| e.template_contents.is_none()) && self.shadow_root(n).is_none()
    }

    /// `true` si `pred` lo cumple `top` o algo que cuelgue de el, contando el contenido de
    /// `<template>` y los arboles de sombra. Se detiene en el primero. Sin ninguno de los dos no
    /// reserva memoria.
    pub fn any_in_subtree(&self, top: NodeId, mut pred: impl FnMut(NodeId) -> bool) -> bool {
        let (mut rest, mut first) = (Vec::new(), Some(top));
        while let Some(root) = first.take().or_else(|| rest.pop()) {
            for n in std::iter::once(root).chain(self.descendants(root)) {
                if pred(n) {
                    return true;
                }
                if let Some(e) = self.element(n) {
                    rest.extend(e.template_contents);
                    rest.extend(self.shadow_root(n));
                }
            }
        }
        false
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { doc: self, next: self.get(id).and_then(|n| n.first_child) }
    }

    /// Ancestros, del padre a la raiz, sin incluir el propio nodo.
    pub fn ancestors(&self, id: NodeId) -> Ancestors<'_> {
        Ancestors { doc: self, next: self.get(id).and_then(|n| n.parent) }
    }

    /// Descendientes en orden de documento, sin incluir el propio nodo.
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants { doc: self, top: id, next: self.get(id).and_then(|n| n.first_child) }
    }

    /// Los descendientes de `id` que son elementos, en orden de documento y con sus datos.
    pub fn descendant_elements(&self, id: NodeId) -> DescendantElements<'_> {
        DescendantElements { doc: self, top: id, next: self.get(id).and_then(|n| n.first_child) }
    }

    /// Si `a` es `n` o lo contiene, contando de quien cuelga cada raiz de sombra y cada contenido de
    /// `<template>` (el "host-including inclusive ancestor" de DOM): meter `a` dentro de `n` haria
    /// un ciclo, que ningun recorrido terminaria.
    pub fn holds(&self, a: NodeId, n: NodeId) -> bool {
        let mut cur = n;
        let top = loop {
            if cur == a {
                return true;
            }
            let mut top = cur;
            for x in self.ancestors(cur) {
                if x == a {
                    return true;
                }
                top = x;
            }
            match self.shadow_host(top) {
                Some(h) => cur = h,
                None => break top,
            }
        };
        if !matches!(self.get(top).map(|n| &n.data), Some(NodeData::DocumentFragment)) {
            return false;
        }
        // Puede ser el contenido de una plantilla, que no sabe cual: se busca bajo `a`.
        let mut stack = vec![a];
        while let Some(x) = stack.pop() {
            if let Some(c) = self.element(x).and_then(|e| e.template_contents) {
                if c == top {
                    return true;
                }
                stack.push(c);
            }
            stack.extend(self.children(x));
            stack.extend(self.shadow_root(x));
        }
        false
    }

    /// Conectado al documento, atravesando los limites de sombra.
    pub fn is_connected(&self, id: NodeId) -> bool {
        if self.shadows.is_empty() {
            return id == self.root || self.ancestors(id).any(|a| a == self.root);
        }
        self.shadow_including_root(id) == self.root
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.doc.get(id).and_then(|n| n.next);
        Some(id)
    }
}

pub struct Ancestors<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Ancestors<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.doc.get(id).and_then(|n| n.parent);
        Some(id)
    }
}

/// Los descendientes que son elementos (ver [`Document::descendant_elements`]).
pub struct DescendantElements<'a> {
    doc: &'a Document,
    top: NodeId,
    next: Option<NodeId>,
}

impl<'a> Iterator for DescendantElements<'a> {
    type Item = (NodeId, &'a Element);
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(id) = self.next {
            let mut node = self.doc.get(id)?;
            let element = node.as_element();
            // Solo los elementos tienen hijos; donde ninguno es un elemento no hay mas abajo.
            self.next = if node.n_elements > 0 { node.first_child } else { None };
            let mut current = id;
            while self.next.is_none() && current != self.top {
                self.next = node.next;
                match node.parent {
                    Some(p) if self.next.is_none() => {
                        current = p;
                        node = self.doc.get(p)?;
                    }
                    _ => break,
                }
            }
            if let Some(e) = element {
                return Some((id, e));
            }
        }
        None
    }
}

pub struct Descendants<'a> {
    doc: &'a Document,
    top: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        let mut node = self.doc.get(id)?;
        self.next = node.first_child;
        let mut current = id;
        while self.next.is_none() && current != self.top {
            self.next = node.next;
            match node.parent {
                Some(p) if self.next.is_none() => {
                    current = p;
                    node = self.doc.get(p)?;
                }
                _ => break,
            }
        }
        Some(id)
    }
}
