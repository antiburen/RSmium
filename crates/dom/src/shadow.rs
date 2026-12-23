//! Arboles de sombra (Shadow DOM), asignacion de slots y arbol aplanado.
//!
//! Una raiz de sombra es un nodo `DocumentFragment` sin padre, registrado en
//! tablas laterales junto con su anfitrion. El anfitrion no la tiene como hija:
//! los recorridos corrientes (`children`, `descendants`) no entran en ella, y
//! el arbol aplanado ([`Document::flat_children`]) es el que usan estilo y layout.
//!
//! La asignacion de slots se mantiene al insertar y quitar nodos; el integrador
//! avisa de los cambios de los atributos `slot` y `name` con
//! [`Document::slot_attribute_changed`]. Sin ninguna raiz de sombra, todo esto
//! se reduce a comprobar que una tabla esta vacia.

use crate::{Children, Document, Namespace, NodeData, NodeId};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShadowMode {
    Open,
    Closed,
}

/// Datos de una raiz de sombra.
#[derive(Clone, Debug)]
pub struct ShadowRoot {
    pub host: NodeId,
    pub mode: ShadowMode,
    pub delegates_focus: bool,
    /// `slotAssignment: "manual"`.
    pub manual: bool,
    pub clonable: bool,
    pub serializable: bool,
    /// La creo el parser (`<template shadowrootmode>`).
    pub declarative: bool,
    /// Slots del arbol en orden de documento.
    slots: Vec<NodeId>,
}

impl ShadowRoot {
    pub fn new(host: NodeId, mode: ShadowMode) -> ShadowRoot {
        ShadowRoot { host, mode, delegates_focus: false, manual: false, clonable: false, serializable: false, declarative: false, slots: Vec::new() }
    }
    /// Slots del arbol en orden de documento.
    pub fn slots(&self) -> &[NodeId] {
        &self.slots
    }
}

/// Hijos en el arbol aplanado.
pub enum FlatChildren<'a> {
    Dom(Children<'a>),
    Slot(std::slice::Iter<'a, NodeId>),
}

impl Iterator for FlatChildren<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        match self {
            FlatChildren::Dom(c) => c.next(),
            FlatChildren::Slot(s) => s.next().copied(),
        }
    }
}

/// Elementos que el estandar deja ser anfitriones de sombra.
pub fn can_host_shadow(namespace: Namespace, name: &str) -> bool {
    namespace == Namespace::Html
        && (matches!(
            name,
            "article"
                | "aside"
                | "blockquote"
                | "body"
                | "div"
                | "footer"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "main"
                | "nav"
                | "p"
                | "section"
                | "span"
        ) || crate::is_valid_custom_element_name(name))
}

impl Document {
    fn is_slot(&self, n: NodeId) -> bool {
        self.element(n).is_some_and(|e| e.is_html("slot"))
    }

    /// Hay algun arbol de sombra (aunque ya no este conectado).
    pub fn has_shadow_trees(&self) -> bool {
        !self.shadows.is_empty()
    }

    /// Crea y adjunta una raiz de sombra vacia. Falla si el anfitrion ya tiene una.
    pub fn attach_shadow(&mut self, host: NodeId, info: ShadowRoot) -> Option<NodeId> {
        if self.element(host).is_none() || self.shadow_of.contains_key(&host) {
            return None;
        }
        let root = self.create(NodeData::DocumentFragment);
        self.shadows.insert(root, ShadowRoot { host, slots: Vec::new(), ..info });
        self.shadow_of.insert(host, root);
        self.version += 1;
        self.shadow_sheets_version = self.version;
        self.flat_changed(host);
        Some(root)
    }

    /// Raiz de sombra del anfitrion.
    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        if self.shadow_of.is_empty() {
            return None;
        }
        self.shadow_of.get(&host).copied()
    }

    /// Datos de la raiz de sombra `root`.
    pub fn shadow_info(&self, root: NodeId) -> Option<&ShadowRoot> {
        if self.shadows.is_empty() {
            return None;
        }
        self.shadows.get(&root)
    }

    pub fn shadow_info_mut(&mut self, root: NodeId) -> Option<&mut ShadowRoot> {
        self.shadows.get_mut(&root)
    }

    pub fn is_shadow_root(&self, n: NodeId) -> bool {
        !self.shadows.is_empty() && self.shadows.contains_key(&n)
    }

    /// Anfitrion de la raiz de sombra `root`.
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        self.shadow_info(root).map(|s| s.host)
    }

    /// Raiz del arbol del nodo (sin atravesar el limite de sombra).
    pub fn root_of(&self, n: NodeId) -> NodeId {
        let mut top = n;
        while let Some(p) = self.get(top).and_then(|x| x.parent()) {
            top = p;
        }
        top
    }

    /// Raiz de sombra que contiene al nodo, si esta en un arbol de sombra.
    pub fn containing_shadow_root(&self, n: NodeId) -> Option<NodeId> {
        if self.shadows.is_empty() {
            return None;
        }
        let r = self.root_of(n);
        self.shadows.contains_key(&r).then_some(r)
    }

    /// Raiz incluyendo sombras: sube por los anfitriones hasta un arbol sin sombra.
    pub fn shadow_including_root(&self, n: NodeId) -> NodeId {
        let mut cur = self.root_of(n);
        // Cada salto sube a otro arbol; el limite evita ciclos imposibles.
        for _ in 0..1_000_000 {
            match self.shadow_host(cur) {
                Some(h) => cur = self.root_of(h),
                None => break,
            }
        }
        cur
    }

    /// Ancestros incluyendo sombras (del padre hacia arriba; de una raiz de sombra al anfitrion).
    pub fn shadow_including_parent(&self, n: NodeId) -> Option<NodeId> {
        match self.get(n)?.parent() {
            Some(p) => Some(p),
            None => self.shadow_host(n),
        }
    }

    /// El nodo y sus descendientes incluyendo los arboles de sombra, en orden de documento
    /// con sombras (cada raiz de sombra justo despues de su anfitrion).
    pub fn shadow_including_inclusive_descendants(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        // Una hoja no reserva memoria: se recorre al insertar y al quitar cada nodo.
        let (mut stack, mut first) = (Vec::new(), Some(n));
        std::iter::from_fn(move || {
            let x = first.take().or_else(|| stack.pop())?;
            let len = stack.len();
            stack.extend(self.children(x));
            stack[len..].reverse();
            if let Some(r) = self.shadow_root(x) {
                stack.push(r);
            }
            Some(x)
        })
    }

    // ---- slots ----

    /// Nodos asignados a un slot (vacio si no es un slot o no tiene).
    pub fn assigned_nodes(&self, slot: NodeId) -> &[NodeId] {
        if self.assigned.is_empty() {
            return &[];
        }
        self.assigned.get(&slot).map_or(&[], |v| v.as_slice())
    }

    /// Slot al que esta asignado un nodo.
    pub fn assigned_slot(&self, n: NodeId) -> Option<NodeId> {
        if self.slot_of.is_empty() {
            return None;
        }
        self.slot_of.get(&n).map(|x| x.0)
    }

    fn reindex_slot(&mut self, s: NodeId) {
        if let Some(v) = self.assigned.get(&s) {
            for (i, &n) in v.iter().enumerate() {
                self.slot_of.insert(n, (s, i as u32));
            }
        }
    }

    fn note_slot_change(&mut self, s: NodeId) {
        if self.slot_changes.last() != Some(&s) && self.slot_changes.len() < 65_536 {
            self.slot_changes.push(s);
        }
    }

    fn flat_changed(&self, n: NodeId) {
        let mut f = self.flat_changes.borrow_mut();
        if f.len() < 4096 {
            f.push(n);
        } else {
            f[0] = self.root;
        }
    }

    /// Nodos cuyo contenido en el arbol aplanado cambio (slots que recibieron o perdieron
    /// nodos, anfitriones nuevos) desde la ultima llamada. Si fueron demasiados, el documento.
    pub fn take_flat_changes(&self) -> Vec<NodeId> {
        if self.flat_changes.borrow().is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut *self.flat_changes.borrow_mut())
    }

    /// Raices de sombra existentes (en cualquier orden).
    pub fn shadow_roots(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.shadows.keys().copied()
    }

    /// Asignaciones manuales de un slot (`slot.assign()`), en el orden dado.
    pub fn set_manual_assignment(&mut self, slot: NodeId, nodes: Vec<NodeId>) {
        // Un nodo solo puede estar asignado a mano a un slot.
        for v in self.manual.values_mut() {
            v.retain(|n| !nodes.contains(n));
        }
        let hosts: Vec<NodeId> =
            self.manual.keys().chain(std::iter::once(&slot)).filter_map(|&s| self.containing_shadow_root(s)).filter_map(|r| self.shadow_host(r)).collect();
        self.manual.insert(slot, nodes);
        for h in hosts {
            self.assign_slottables(h);
        }
    }

    pub fn manual_assignment(&self, slot: NodeId) -> &[NodeId] {
        self.manual.get(&slot).map_or(&[], |v| v.as_slice())
    }

    /// Slots cuyo conjunto de nodos asignados cambio desde la ultima llamada (para `slotchange`).
    pub fn take_slot_changes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.slot_changes)
    }

    fn slot_name(&self, n: NodeId) -> &str {
        self.element(n).and_then(|e| e.attr("name")).unwrap_or("")
    }

    fn slottable_name(&self, n: NodeId) -> Option<&str> {
        match &self.get(n)?.data {
            NodeData::Element(e) => Some(e.attr("slot").unwrap_or("")),
            NodeData::Text(_) => Some(""),
            _ => None,
        }
    }

    /// Recalcula la lista de slots de una raiz de sombra.
    fn refresh_slot_list(&mut self, root: NodeId) {
        let slots: Vec<NodeId> = self.descendants(root).filter(|&n| self.is_slot(n)).collect();
        if let Some(s) = self.shadows.get_mut(&root) {
            s.slots = slots;
        }
    }

    /// "assign slottables for a tree" para el arbol de sombra del anfitrion.
    pub fn assign_slottables(&mut self, host: NodeId) {
        let Some(root) = self.shadow_root(host) else { return };
        let Some(info) = self.shadows.get(&root) else { return };
        let (slots, manual) = (info.slots.clone(), info.manual);
        let mut new: Vec<(NodeId, Vec<NodeId>)> = slots.iter().map(|&s| (s, Vec::new())).collect();
        if manual {
            for (s, list) in new.iter_mut() {
                for &n in self.manual.get(s).map_or(&[][..], |v| v.as_slice()) {
                    if self.get(n).and_then(|x| x.parent()) == Some(host) && self.slottable_name(n).is_some() && !list.contains(&n) {
                        list.push(n);
                    }
                }
            }
        } else if !slots.is_empty() {
            let kids: Vec<NodeId> = self.children(host).collect();
            for c in kids {
                let Some(name) = self.slottable_name(c) else { continue };
                if let Some(i) = slots.iter().position(|&s| self.slot_name(s) == name) {
                    new[i].1.push(c);
                }
            }
        }
        // Quita las asignaciones viejas de los hijos del anfitrion.
        let kids: Vec<NodeId> = self.children(host).collect();
        for c in kids {
            if self.slot_of.get(&c).is_some_and(|s| !slots.contains(&s.0)) {
                self.slot_of.remove(&c);
            }
        }
        for (s, list) in new {
            let old = self.assigned.get(&s).map_or(&[][..], |v| v.as_slice());
            if old != list.as_slice() {
                for &o in old {
                    if self.slot_of.get(&o).is_some_and(|x| x.0 == s) {
                        self.slot_of.remove(&o);
                    }
                }
                self.note_slot_change(s);
                self.flat_changed(s);
                self.version += 1;
            }
            for (i, &n) in list.iter().enumerate() {
                self.slot_of.insert(n, (s, i as u32));
            }
            if list.is_empty() {
                self.assigned.remove(&s);
            } else {
                self.assigned.insert(s, list);
            }
        }
    }

    /// Cambio el atributo `slot` de un nodo o el `name` de un slot.
    pub fn slot_attribute_changed(&mut self, el: NodeId) {
        if self.shadows.is_empty() {
            return;
        }
        if let Some(p) = self.get(el).and_then(|x| x.parent())
            && self.shadow_of.contains_key(&p)
        {
            self.assign_slottables(p);
        }
        if self.is_slot(el)
            && let Some(r) = self.containing_shadow_root(el)
            && let Some(h) = self.shadow_host(r)
        {
            self.assign_slottables(h);
        }
    }

    /// Tras enlazar `child` en `parent` (lo llama el arbol).
    pub(crate) fn shadow_after_link(&mut self, parent: NodeId, child: NodeId) {
        if self.shadows.is_empty() {
            return;
        }
        if let Some(&root) = self.shadow_of.get(&parent) {
            let last = self.get(child).and_then(|x| x.next_sibling()).is_none();
            let named = self.shadows.get(&root).is_some_and(|i| !i.manual);
            if last && named {
                // Lo habitual (el parser anadiendo hijos): solo se coloca el nuevo.
                if let Some(name) = self.slottable_name(child) {
                    let slot = self.shadows.get(&root).and_then(|i| i.slots.iter().copied().find(|&s| self.slot_name(s) == name));
                    if let Some(s) = slot {
                        let list = self.assigned.entry(s).or_default();
                        list.push(child);
                        let i = list.len() as u32 - 1;
                        self.slot_of.insert(child, (s, i));
                        self.note_slot_change(s);
                        self.flat_changed(s);
                    }
                }
            } else {
                self.assign_slottables(parent);
            }
        }
        self.shadow_slots_touched(parent, child);
    }

    /// Tras separar `child` de `parent`.
    pub(crate) fn shadow_after_unlink(&mut self, parent: NodeId, child: NodeId) {
        if self.shadows.is_empty() {
            return;
        }
        if let Some((s, _)) = self.slot_of.remove(&child) {
            if let Some(v) = self.assigned.get_mut(&s) {
                v.retain(|&n| n != child);
                if v.is_empty() {
                    self.assigned.remove(&s);
                }
            }
            self.reindex_slot(s);
            self.note_slot_change(s);
            self.flat_changed(s);
        }
        self.shadow_slots_touched(parent, child);
    }

    /// Si el subarbol movido tiene slots y esta (o estaba) en un arbol de sombra, rehace su lista.
    fn shadow_slots_touched(&mut self, parent: NodeId, child: NodeId) {
        let has_slot = self.is_slot(child) || self.descendants(child).any(|n| self.is_slot(n));
        if !has_slot {
            return;
        }
        let mut roots = Vec::new();
        if let Some(r) = self.containing_shadow_root(parent) {
            roots.push(r);
        }
        // Raices cuya lista contenia algun slot del subarbol (el nodo salio de ellas).
        for (r, info) in &self.shadows {
            if !roots.contains(r) && info.slots.iter().any(|&s| s == child || self.ancestors(s).any(|a| a == child)) {
                roots.push(*r);
            }
        }
        for r in roots {
            self.refresh_slot_list(r);
            if let Some(h) = self.shadow_host(r) {
                self.assign_slottables(h);
            }
        }
        // Slots que quedaron fuera de todo arbol de sombra pierden sus nodos.
        let orphan: Vec<NodeId> = self.assigned.keys().copied().filter(|&s| self.containing_shadow_root(s).is_none()).collect();
        for s in orphan {
            if let Some(v) = self.assigned.remove(&s) {
                for n in v {
                    if self.slot_of.get(&n).is_some_and(|x| x.0 == s) {
                        self.slot_of.remove(&n);
                    }
                }
                self.note_slot_change(s);
                self.flat_changed(s);
            }
        }
    }

    /// Olvida el estado de sombra de un nodo que se libera.
    pub(crate) fn shadow_forget(&mut self, n: NodeId) {
        if self.shadows.is_empty() && self.assigned.is_empty() && self.manual.is_empty() && self.adopted.is_empty() {
            return;
        }
        self.adopted.remove(&n);
        if let Some(r) = self.shadow_of.remove(&n) {
            self.shadows.remove(&r);
        }
        self.shadows.remove(&n);
        self.assigned.remove(&n);
        self.slot_of.remove(&n);
        self.manual.remove(&n);
    }

    // ---- arbol aplanado ----

    /// Hijos en el arbol aplanado: los de la raiz de sombra en un anfitrion, los nodos
    /// asignados en un slot que los tenga, y los hijos corrientes en el resto.
    pub fn flat_children(&self, n: NodeId) -> FlatChildren<'_> {
        if self.shadows.is_empty() {
            return FlatChildren::Dom(self.children(n));
        }
        if let Some(r) = self.shadow_of.get(&n) {
            return FlatChildren::Dom(self.children(*r));
        }
        if let Some(a) = self.assigned.get(&n) {
            return FlatChildren::Slot(a.iter());
        }
        FlatChildren::Dom(self.children(n))
    }

    /// Padre en el arbol aplanado. `None` para los nodos que no se pintan (hijos de un
    /// anfitrion sin slot, contenido de reserva de un slot con nodos asignados).
    pub fn flat_parent(&self, n: NodeId) -> Option<NodeId> {
        let p = self.get(n)?.parent();
        if self.shadows.is_empty() {
            return p;
        }
        if let Some(s) = self.slot_of.get(&n) {
            return Some(s.0);
        }
        let p = p?;
        if self.shadow_of.contains_key(&p) {
            return None;
        }
        if let Some(h) = self.shadow_host(p) {
            return Some(h);
        }
        if self.assigned.contains_key(&p) {
            return None;
        }
        Some(p)
    }

    /// Primer hijo en el arbol aplanado.
    pub fn flat_first_child(&self, n: NodeId) -> Option<NodeId> {
        if self.shadows.is_empty() {
            return self.get(n)?.first_child();
        }
        if let Some(r) = self.shadow_of.get(&n) {
            return self.get(*r)?.first_child();
        }
        if let Some(a) = self.assigned.get(&n) {
            return a.first().copied();
        }
        self.get(n)?.first_child()
    }

    /// Siguiente hermano en el arbol aplanado.
    pub fn flat_next_sibling(&self, n: NodeId) -> Option<NodeId> {
        if !self.slot_of.is_empty()
            && let Some(&(s, i)) = self.slot_of.get(&n)
        {
            return self.assigned.get(&s)?.get(i as usize + 1).copied();
        }
        self.get(n)?.next_sibling()
    }

    /// Descendientes en el arbol aplanado, en orden.
    pub fn flat_descendants(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack: Vec<NodeId> = Vec::new();
        let start = stack.len();
        stack.extend(self.flat_children(n));
        stack[start..].reverse();
        std::iter::from_fn(move || {
            let x = stack.pop()?;
            let len = stack.len();
            stack.extend(self.flat_children(x));
            stack[len..].reverse();
            Some(x)
        })
    }
}

impl Document {
    /// Hojas adoptadas por el documento o por una raiz de sombra. Son opacas para este crate:
    /// las pone quien ejecuta los scripts y las lee el estilo.
    pub fn set_adopted_sheets(&mut self, root: NodeId, sheets: Vec<std::rc::Rc<dyn std::any::Any>>) {
        if sheets.is_empty() {
            self.adopted.remove(&root);
        } else {
            self.adopted.insert(root, sheets);
        }
        self.adopted_version += 1;
        self.version += 1;
        self.shadow_sheets_version = self.version;
    }

    pub fn adopted_sheets(&self, root: NodeId) -> &[std::rc::Rc<dyn std::any::Any>] {
        if self.adopted.is_empty() {
            return &[];
        }
        self.adopted.get(&root).map_or(&[], |v| v.as_slice())
    }

    /// Cambia cuando puede haber cambiado alguna hoja de un arbol de sombra: un `<style>` o un
    /// `<link>` (o su texto, sus atributos o algo que lo contiene) que entra, sale o cambia, una
    /// raiz nueva o las hojas adoptadas. Lo demas del documento no la mueve, para no releer las hojas cada vez.
    pub fn shadow_sheets_version(&self) -> u64 {
        self.shadow_sheets_version
    }

    /// Un `<style>` o un `<link>`: lo que puede traer una hoja.
    pub(crate) fn brings_sheet(&self, n: NodeId) -> bool {
        self.element(n).is_some_and(|e| e.is_style() || e.is_html("link"))
    }

    /// Cambia cada vez que cambian las hojas adoptadas de alguna raiz.
    pub fn adopted_version(&self) -> u64 {
        self.adopted_version
    }
}
