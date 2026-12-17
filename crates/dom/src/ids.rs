//! Indice de elementos por `id`, para `getElementById` y el acceso por nombre sin recorrer el
//! documento entero en cada consulta.
//!
//! Recoge todos los elementos con `id`, esten o no en el documento (separados, en arboles de
//! sombra, en contenido de `<template>`): la consulta filtra por el arbol que pregunta. Se crea la
//! primera vez que alguien lo usa. Despues no se recorre el documento: los cambios que pueden
//! mover un `id` pasan por [`Document::data_mut`] (todas las escrituras de atributos lo hacen) y
//! por [`Document::create`], que apuntan el elemento con el `id` que tenia; la siguiente consulta
//! los concilia. Los nodos liberados se descartan al encontrarlos.

use crate::{Document, NodeId};
use std::collections::HashMap;

/// Elementos apuntados como maximo antes de rehacer el indice entero.
const MAX_TOUCHED: usize = 4096;
/// Entradas como maximo; con mas, las consultas recorren el documento como antes.
pub const MAX_INDEXED_IDS: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct IdIndex {
    built: bool,
    /// Demasiados elementos con `id`: no hay indice.
    overflow: bool,
    map: HashMap<Box<str>, Vec<NodeId>>,
    len: usize,
    /// Elementos cuyo `id` pudo cambiar, con el que tenian al apuntarlos.
    touched: Vec<(NodeId, Option<Box<str>>)>,
    /// Hay que rehacerlo entero.
    stale: bool,
}

impl IdIndex {
    fn add(&mut self, id: &str, n: NodeId) {
        let v = self.map.entry(id.into()).or_default();
        if !v.contains(&n) {
            v.push(n);
            self.len += 1;
        }
    }
    fn remove(&mut self, id: &str, n: NodeId) {
        if let Some(v) = self.map.get_mut(id) {
            let before = v.len();
            v.retain(|&x| x != n);
            self.len -= before - v.len();
            if v.is_empty() {
                self.map.remove(id);
            }
        }
    }
}

impl Document {
    /// Apunta que el `id` de `n` puede cambiar; `old` es el que tiene ahora.
    pub(crate) fn id_touch(&self, n: NodeId, old: Option<&str>) {
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            return;
        }
        if ix.touched.len() >= MAX_TOUCHED {
            ix.touched.clear();
            ix.stale = true;
            return;
        }
        ix.touched.push((n, old.map(Into::into)));
    }

    /// Deja el indice al dia. `false` si no lo hay (demasiados `id`).
    fn id_sync(&self) -> bool {
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            ix.map.clear();
            ix.touched.clear();
            ix.len = 0;
            ix.overflow = false;
            for n in self.all_elements() {
                if let Some(id) = self.element(n).and_then(|e| e.id()) {
                    if ix.len >= MAX_INDEXED_IDS {
                        ix.overflow = true;
                        ix.map.clear();
                        ix.len = 0;
                        break;
                    }
                    ix.add(id, n);
                }
            }
            ix.built = true;
            ix.stale = false;
        }
        if ix.overflow {
            return false;
        }
        for (n, old) in std::mem::take(&mut ix.touched) {
            let now = self.element(n).and_then(|e| e.id());
            if old.as_deref() == now {
                continue;
            }
            if let Some(o) = old {
                ix.remove(&o, n);
            }
            if let Some(id) = now {
                if ix.len >= MAX_INDEXED_IDS {
                    ix.overflow = true;
                    ix.map.clear();
                    ix.len = 0;
                    return false;
                }
                ix.add(id, n);
            }
        }
        true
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

    /// Primer elemento con ese `id` en orden de arbol dentro del arbol cuya raiz es `scope` (el
    /// documento, un fragmento o una raiz de sombra).
    pub fn element_by_id_in(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        if !self.id_sync() {
            return self.descendants(scope).find(|&n| self.element(n).and_then(|e| e.id()) == Some(id));
        }
        let cands: Vec<NodeId> = {
            let ix = self.ids.borrow();
            ix.map.get(id).cloned().unwrap_or_default()
        };
        let mut best: Option<NodeId> = None;
        let mut dead = Vec::new();
        for n in cands {
            if self.element(n).and_then(|e| e.id()) != Some(id) {
                dead.push(n);
                continue;
            }
            if n == scope || self.tree_top(n) != scope {
                continue;
            }
            best = Some(match best {
                Some(b) if self.precedes(b, n) => b,
                _ => n,
            });
        }
        if !dead.is_empty() {
            let mut ix = self.ids.borrow_mut();
            for n in dead {
                ix.remove(id, n);
            }
        }
        best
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
