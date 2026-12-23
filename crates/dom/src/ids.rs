//! Indice de elementos por `id` y, los que la ventana nombra por el (`<img>`, `<form>`, marcos...),
//! por `name`, para `getElementById` y el acceso por nombre sin recorrer el documento entero en
//! cada consulta.
//!
//! Recoge todos esos elementos, esten o no en el documento (separados, en arboles de sombra, en
//! contenido de `<template>`): la consulta filtra por el arbol que pregunta. Se crea la primera vez
//! que alguien lo usa. Despues no se recorre el documento: los cambios que pueden mover un `id` o
//! un `name` pasan por [`Document::data_mut`] (todas las escrituras de atributos lo hacen) y por
//! [`Document::create`], que apuntan el elemento con lo que tenia; la siguiente consulta los
//! concilia. Los nodos liberados se descartan al encontrarlos.

use crate::{Document, Element, Namespace, NodeId};
use std::collections::HashMap;

/// Elementos apuntados como maximo antes de rehacer el indice entero.
const MAX_TOUCHED: usize = 4096;
/// Entradas como maximo; con mas, las consultas recorren el documento como antes.
pub const MAX_INDEXED_IDS: usize = 1 << 20;

/// El `name` por el que la ventana nombra un elemento: el de los marcos, `<embed>`, `<form>`,
/// `<img>` y `<object>` de HTML.
fn window_name(e: &Element) -> Option<&str> {
    let named = e.namespace == Namespace::Html && matches!(&*e.name.as_str(), "iframe" | "frame" | "embed" | "form" | "img" | "object");
    if named { e.attr("name").filter(|v| !v.is_empty()) } else { None }
}

#[derive(Clone, Copy)]
enum Key {
    Id,
    Name,
}

impl Key {
    fn of(self, e: &Element) -> Option<&str> {
        match self {
            Key::Id => e.id(),
            Key::Name => window_name(e),
        }
    }
}

#[derive(Default)]
pub(crate) struct IdIndex {
    built: bool,
    /// Demasiados elementos con `id` o `name`: no hay indice.
    overflow: bool,
    /// Por [`Key`].
    maps: [HashMap<Box<str>, Vec<NodeId>>; 2],
    len: usize,
    /// Elementos cuyo `id` o `name` pudo cambiar, con los que tenian al apuntarlos.
    touched: Vec<(NodeId, [Option<Box<str>>; 2])>,
    /// Hay que rehacerlo entero.
    stale: bool,
}

impl IdIndex {
    /// `false` si ya no cabe: se deja el indice.
    fn add(&mut self, key: Key, value: &str, n: NodeId) -> bool {
        if self.len >= MAX_INDEXED_IDS {
            self.overflow = true;
            self.maps = Default::default();
            self.len = 0;
            return false;
        }
        let v = self.maps[key as usize].entry(value.into()).or_default();
        if !v.contains(&n) {
            v.push(n);
            self.len += 1;
        }
        true
    }
    fn remove(&mut self, key: Key, value: &str, n: NodeId) {
        let map = &mut self.maps[key as usize];
        if let Some(v) = map.get_mut(value) {
            let before = v.len();
            v.retain(|&x| x != n);
            self.len -= before - v.len();
            if v.is_empty() {
                map.remove(value);
            }
        }
    }
}

impl Document {
    /// Apunta que el `id` o el `name` de `n` pueden cambiar; `old` es como esta ahora.
    pub(crate) fn id_touch(&self, n: NodeId, old: Option<&Element>) {
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            return;
        }
        if ix.touched.len() >= MAX_TOUCHED {
            ix.touched.clear();
            ix.stale = true;
            return;
        }
        let had = |key: Key| old.and_then(|e| key.of(e)).map(Into::into);
        ix.touched.push((n, [had(Key::Id), had(Key::Name)]));
    }

    /// Deja el indice al dia. `false` si no lo hay (demasiados).
    fn id_sync(&self) -> bool {
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            *ix = IdIndex { built: true, ..IdIndex::default() };
            'all: for n in self.all_elements() {
                let Some(e) = self.element(n) else { continue };
                for key in [Key::Id, Key::Name] {
                    if let Some(v) = key.of(e)
                        && !ix.add(key, v, n)
                    {
                        break 'all;
                    }
                }
            }
        }
        if ix.overflow {
            return false;
        }
        for (n, old) in std::mem::take(&mut ix.touched) {
            for (key, old) in [Key::Id, Key::Name].into_iter().zip(old) {
                let now = self.element(n).and_then(|e| key.of(e));
                if old.as_deref() == now {
                    continue;
                }
                if let Some(o) = old {
                    ix.remove(key, &o, n);
                }
                if let Some(v) = now
                    && !ix.add(key, v, n)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Primero en orden de arbol, dentro del arbol cuya raiz es `scope`, de los elementos cuya
    /// clave es `value` y cumplen `pred`.
    fn first_in(&self, scope: NodeId, key: Key, value: &str, pred: &dyn Fn(&Element) -> bool) -> Option<NodeId> {
        if value.is_empty() {
            return None;
        }
        let fits = |n: NodeId| self.element(n).is_some_and(|e| key.of(e) == Some(value) && pred(e));
        if !self.id_sync() {
            return self.descendants(scope).find(|&n| fits(n));
        }
        let cands: Vec<NodeId> = {
            let ix = self.ids.borrow();
            ix.maps[key as usize].get(value).cloned().unwrap_or_default()
        };
        let mut best: Option<NodeId> = None;
        let mut dead = Vec::new();
        for n in cands {
            if self.element(n).and_then(|e| key.of(e)) != Some(value) {
                dead.push(n);
                continue;
            }
            if n == scope || self.tree_top(n) != scope || !fits(n) {
                continue;
            }
            best = Some(best.map_or(n, |b| self.earlier(b, n)));
        }
        if !dead.is_empty() {
            let mut ix = self.ids.borrow_mut();
            for n in dead {
                ix.remove(key, value, n);
            }
        }
        best
    }

    /// Primer elemento con ese `id` en orden de arbol dentro del arbol cuya raiz es `scope` (el
    /// documento, un fragmento o una raiz de sombra).
    pub fn element_by_id_in(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        self.first_in(scope, Key::Id, id, &|_| true)
    }

    /// Primer marco, `<embed>`, `<form>`, `<img>` u `<object>` con ese `name` que cumpla `pred`,
    /// en el arbol cuya raiz es `scope`.
    pub fn window_named_in(&self, scope: NodeId, name: &str, pred: impl Fn(&Element) -> bool) -> Option<NodeId> {
        self.first_in(scope, Key::Name, name, &pred)
    }

    /// El que va antes en orden de arbol de dos nodos del mismo arbol.
    pub fn earlier(&self, a: NodeId, b: NodeId) -> NodeId {
        if a == b || self.precedes(a, b) { a } else { b }
    }

    /// Todos los nodos vivos de la arena que son elementos.
    fn all_elements(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots.iter().enumerate().filter_map(|(i, s)| {
            let node = s.node.as_ref()?;
            node.as_element()?;
            Some(NodeId { index: i as u32, generation: s.generation })
        })
    }

    /// Raiz del arbol de `n` sin salir de su arbol de sombra.
    fn tree_top(&self, n: NodeId) -> NodeId {
        self.ancestors(n).last().unwrap_or(n)
    }

    /// `a` va antes que `b` en orden de arbol (los dos en el mismo arbol).
    fn precedes(&self, a: NodeId, b: NodeId) -> bool {
        let path = |n: NodeId| {
            let mut p: Vec<NodeId> = self.ancestors(n).collect();
            p.reverse();
            p.push(n);
            p
        };
        let (pa, pb) = (path(a), path(b));
        let common = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        match (pa.get(common), pb.get(common)) {
            // Uno contiene al otro: el antepasado va antes.
            (None, _) => true,
            (_, None) => false,
            (Some(&x), Some(&y)) => {
                let mut s = self.get(x).and_then(|n| n.next_sibling());
                while let Some(c) = s {
                    if c == y {
                        return true;
                    }
                    s = self.get(c).and_then(|n| n.next_sibling());
                }
                false
            }
        }
    }
}
