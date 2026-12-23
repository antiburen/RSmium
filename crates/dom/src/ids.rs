//! Indice de elementos por `id` y, los que la ventana nombra por el (marcos, `<embed>`, `<form>`,
//! `<img>` y `<object>`), por `name`, para `getElementById` y el acceso por nombre sin recorrer el
//! documento entero en cada consulta.
//!
//! Recoge todos esos elementos, esten o no en el documento (separados, en arboles de sombra, en
//! contenido de `<template>`): la consulta filtra por el arbol que pregunta. Se crea la primera vez
//! que alguien lo usa. Despues no se recorre el documento: los cambios que pueden mover un `id` o
//! un `name` pasan por [`Document::data_mut`] (todas las escrituras de atributos lo hacen) y por
//! [`Document::create`], que apuntan el elemento con lo que tenia; la siguiente consulta los
//! concilia. Los nodos liberados salen al liberarlos.
//!
//! Una pagina puede repetir un `id` o un `name` miles de veces: ni las altas ni las bajas recorren
//! los repetidos, y una consulta entre muchos no los compara entre si (ver `first_in`).

use crate::{Document, Element, FastHasher, FastMap, Namespace, NodeId};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;
use std::rc::Rc;

/// Elementos apuntados como maximo antes de rehacer el indice entero.
const MAX_TOUCHED: usize = 4096;
/// Entradas como maximo; con mas, las consultas recorren el documento como antes.
pub const MAX_INDEXED_IDS: usize = 1 << 20;
/// Con mas elementos repetidos que estos, ya no se comparan entre si.
const FEW: usize = 8;

/// Por que clave se busca un elemento. Los marcos van aparte: la ventana los prefiere, y suelen ser
/// muy pocos entre los que comparten un `name`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Id,
    /// `name` de un marco.
    Frame,
    /// `name` de `<embed>`, `<form>`, `<img>` u `<object>`.
    Name,
}

const KEYS: [Key; 3] = [Key::Id, Key::Frame, Key::Name];

impl Key {
    fn of(self, e: &Element) -> Option<&str> {
        let named = |tags: &[&str]| {
            let is = e.namespace == Namespace::Html && tags.contains(&&*e.name.as_str());
            if is { e.attr("name").filter(|v| !v.is_empty()) } else { None }
        };
        match self {
            Key::Id => e.id(),
            Key::Frame => named(&["iframe", "frame"]),
            Key::Name => named(&["embed", "form", "img", "object"]),
        }
    }
}

/// Los elementos que pueden dar un nombre a `document` (HTML, "dom-document-nameditem").
fn may_name_document(e: &Element) -> bool {
    e.namespace == Namespace::Html && matches!(&*e.name.as_str(), "embed" | "form" | "iframe" | "img" | "object")
}

/// `document[name]` da `e`: por su `name`, y por su `id` un `<object>` y un `<img>` que ademas
/// tenga `name`.
pub fn document_names(e: &Element, name: &str) -> bool {
    if name.is_empty() || !may_name_document(e) {
        return false;
    }
    let by_id = match &*e.name.as_str() {
        "object" => true,
        "img" => e.attr("name").is_some_and(|v| !v.is_empty()),
        _ => false,
    };
    e.attr("name") == Some(name) || by_id && e.id() == Some(name)
}

/// `window[name]` da `e` (los marcos con ese `name` van antes): cualquiera por su `id`, y por su
/// `name` un `<embed>`, `<form>`, `<img>` u `<object>`.
pub fn window_names(e: &Element, name: &str) -> bool {
    !name.is_empty() && (e.id() == Some(name) || Key::Name.of(e) == Some(name))
}

/// Elementos que han podido estrenar un nombre de `document` y aviso de que los hay.
pub(crate) struct NameWatch {
    signal: Rc<Cell<bool>>,
    seen: RefCell<Vec<NodeId>>,
    /// Los que un elemento ha podido dejar (cambia o se libera).
    dropped: RefCell<Vec<String>>,
}

#[derive(Default)]
struct Entry {
    nodes: HashSet<NodeId, BuildHasherDefault<FastHasher>>,
    /// Con muchos repetidos, lo que dio cada raiz en la version `version` del documento.
    found: FastMap<NodeId, Option<NodeId>>,
    version: u64,
}

#[derive(Default)]
pub(crate) struct IdIndex {
    built: bool,
    /// Demasiados elementos con `id` o `name`: no hay indice.
    overflow: bool,
    /// Por [`Key`]. Las claves son texto de la pagina: con el hash que resiste claves preparadas.
    maps: [HashMap<Box<str>, Entry>; 3],
    len: usize,
    /// Elementos cuyo `id` o `name` pudo cambiar, con los que tenian al apuntarlos.
    touched: Vec<(NodeId, [Option<Box<str>>; 3])>,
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
        let map = &mut self.maps[key as usize];
        if !map.contains_key(value) {
            map.insert(value.into(), Entry::default());
        }
        if map.get_mut(value).is_some_and(|e| e.nodes.insert(n)) {
            self.len += 1;
        }
        true
    }
    fn remove(&mut self, key: Key, value: &str, n: NodeId) {
        let map = &mut self.maps[key as usize];
        if let Some(e) = map.get_mut(value)
            && e.nodes.remove(&n)
        {
            self.len -= 1;
            if e.nodes.is_empty() {
                map.remove(value);
            }
        }
    }
}

impl Document {
    /// Pone `signal` a `true` cada vez que un elemento puede estrenar un nombre de `document`, y
    /// apunta cuales (ver [`Document::take_named`]); los que ya estan cuentan.
    pub fn watch_names(&mut self, signal: Rc<Cell<bool>>) {
        let seen: Vec<NodeId> = self.all_elements().filter(|&n| self.element(n).is_some_and(may_name_document)).collect();
        if !seen.is_empty() {
            signal.set(true);
        }
        self.names = Some(NameWatch { signal, seen: RefCell::new(seen), dropped: RefCell::default() });
    }

    /// Lo llaman, antes de hacerlos, los cambios de `id` o `name` y la liberacion de nodos: los
    /// nombres que `n` da ahora pueden quedarse sin nadie.
    pub(crate) fn name_leave(&self, n: NodeId) {
        if let Some(w) = &self.names
            && let Some(e) = self.element(n).filter(|e| may_name_document(e))
        {
            let mut dropped = w.dropped.borrow_mut();
            for v in [e.id(), e.attr("name")].into_iter().flatten() {
                if document_names(e, v) && dropped.last().is_none_or(|last| last != v) {
                    dropped.push(v.to_string());
                    w.signal.set(true);
                }
            }
        }
    }

    /// Los nombres apuntados por [`Document::name_leave`] desde la llamada anterior.
    pub fn take_dropped_names(&self) -> Vec<String> {
        self.names.as_ref().map_or_else(Vec::new, |w| w.dropped.take())
    }

    /// Algun elemento, este o no en el arbol, da `name` a `document`.
    pub fn any_names_document(&self, name: &str) -> bool {
        // Sin indice no se sabe: se supone que si.
        if !self.id_sync() {
            return true;
        }
        let ix = self.ids.borrow();
        let named = |n: &NodeId| self.element(*n).is_some_and(|e| document_names(e, name));
        KEYS.into_iter().any(|key| ix.maps[key as usize].get(name).is_some_and(|e| e.nodes.iter().any(named)))
    }

    /// Lo llaman la creacion de elementos y los cambios de `id` o `name`, antes de hacerlos.
    pub(crate) fn name_touch(&self, n: NodeId) {
        if let Some(w) = &self.names
            && self.element(n).is_some_and(may_name_document)
        {
            let mut seen = w.seen.borrow_mut();
            if seen.last() != Some(&n) {
                seen.push(n);
            }
            w.signal.set(true);
        }
    }

    /// Los nombres que dan a `document` los elementos apuntados desde la llamada anterior.
    pub fn take_named(&self) -> Vec<String> {
        let Some(w) = &self.names else { return Vec::new() };
        let mut names = Vec::new();
        for n in w.seen.take() {
            let Some(e) = self.element(n) else { continue };
            for v in [e.attr("name"), e.id()].into_iter().flatten() {
                if document_names(e, v) {
                    names.push(v.to_string());
                }
            }
        }
        names
    }

    /// De los elementos del arbol del documento que tienen `value` como `id` o `name` y cumplen
    /// `fits`: uno cualquiera y si hay mas.
    pub fn named_in_document(&self, value: &str, fits: impl Fn(&Element) -> bool) -> (Option<NodeId>, bool) {
        let root = self.root();
        let fits = |n: NodeId| self.element(n).is_some_and(&fits) && self.tree_top(n) == root;
        let mut first = None;
        if value.is_empty() {
            return (None, false);
        }
        if !self.id_sync() {
            let mut found = self.descendants(root).filter(|&n| fits(n));
            first = found.next();
            return (first, found.next().is_some());
        }
        let ix = self.ids.borrow();
        let mut looked = 0;
        for key in KEYS {
            for &n in ix.maps[key as usize].get(value).into_iter().flat_map(|e| &e.nodes) {
                looked += 1;
                if first != Some(n) && fits(n) {
                    if first.is_some() {
                        self.note_walk(looked);
                        return (first, true);
                    }
                    first = Some(n);
                }
            }
        }
        self.note_walk(looked);
        (first, false)
    }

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
        ix.touched.push((n, KEYS.map(had)));
    }

    /// Saca del indice un nodo que se va a liberar.
    pub(crate) fn id_forget(&self, n: NodeId) {
        self.name_leave(n);
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            return;
        }
        let Some(e) = self.element(n) else { return };
        for key in KEYS {
            if let Some(v) = key.of(e) {
                ix.remove(key, v, n);
            }
        }
    }

    /// Deja el indice al dia. `false` si no lo hay (demasiados).
    fn id_sync(&self) -> bool {
        let mut ix = self.ids.borrow_mut();
        if !ix.built || ix.stale {
            *ix = IdIndex { built: true, ..IdIndex::default() };
            'all: for n in self.all_elements() {
                let Some(e) = self.element(n) else { continue };
                for key in KEYS {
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
            for (key, old) in KEYS.into_iter().zip(old) {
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
    /// clave `key` es `value`.
    ///
    /// Con pocos repetidos se comparan entre si. Con muchos, comparar cuesta mas que recorrer el
    /// arbol hasta el primero: se recorre tanto como repetidos haya y, si el arbol es mayor, se
    /// miran uno a uno (y si varios estan en el, se sigue recorriendo). Lo que dio se guarda hasta
    /// el siguiente cambio del documento.
    fn first_in(&self, scope: NodeId, key: Key, value: &str) -> Option<NodeId> {
        if value.is_empty() {
            return None;
        }
        let fits = |n: NodeId| self.element(n).is_some_and(|e| key.of(e) == Some(value));
        if !self.id_sync() {
            return self.descendants(scope).find(|&n| fits(n));
        }
        let mut ix = self.ids.borrow_mut();
        let entry = ix.maps[key as usize].get_mut(value)?;
        let many = entry.nodes.len() > FEW;
        if many {
            if entry.version != self.version {
                entry.found.clear();
                entry.version = self.version;
            } else if let Some(&found) = entry.found.get(&scope) {
                return found;
            }
        }
        let mut looked = 0;
        let found = 'found: {
            let mut walk = self.descendants(scope);
            if many {
                for _ in 0..entry.nodes.len() {
                    let Some(n) = walk.next() else { break 'found None };
                    looked += 1;
                    if fits(n) {
                        break 'found Some(n);
                    }
                }
            }
            let (mut here, mut count) = ([scope; FEW], 0);
            for &n in &entry.nodes {
                looked += 1;
                if n == scope || !fits(n) || self.tree_top(n) != scope {
                    continue;
                }
                if count == FEW {
                    break 'found walk.find(|&n| {
                        looked += 1;
                        fits(n)
                    });
                }
                here[count] = n;
                count += 1;
            }
            here[..count].iter().copied().reduce(|a, b| self.earlier(a, b))
        };
        if many {
            entry.found.insert(scope, found);
        }
        self.note_walk(looked);
        found
    }

    /// Primer elemento con ese `id` en orden de arbol dentro del arbol cuya raiz es `scope` (el
    /// documento, un fragmento o una raiz de sombra).
    pub fn element_by_id_in(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        self.first_in(scope, Key::Id, id)
    }

    /// Primer elemento con ese `name` en el arbol cuya raiz es `scope`: un marco con `frames`, y
    /// si no un `<embed>`, `<form>`, `<img>` u `<object>`.
    pub fn window_named_in(&self, scope: NodeId, name: &str, frames: bool) -> Option<NodeId> {
        self.first_in(scope, if frames { Key::Frame } else { Key::Name }, name)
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
