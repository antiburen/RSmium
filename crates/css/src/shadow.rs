//! Hojas de los arboles de sombra: un `Stylist` por lista de hojas, compartido entre las
//! raices que usan las mismas (los componentes repetidos comparten sus hojas).

use crate::device::Device;
use crate::stylesheet::StyleSheet;
use crate::stylist::{Origin, Stylist};
use crate::util::FastMap;
use rsm_dom::{Document, NodeId};
use std::rc::Rc;

/// Listas de hojas distintas que se guardan ya compiladas.
const MAX_CACHED_STYLISTS: usize = 256;

#[derive(Default)]
pub(crate) struct Scoped {
    /// Raiz de sombra -> sus hojas, en orden (`<style>` y despues `adoptedStyleSheets`).
    pub sheets: FastMap<NodeId, Vec<Rc<StyleSheet>>>,
    /// Hojas adoptadas por el documento (`document.adoptedStyleSheets`).
    pub document: Vec<Rc<StyleSheet>>,
    pub built: FastMap<NodeId, Rc<Stylist>>,
    /// Lo compilado por lista de hojas. Las guarda: asi ninguna otra ocupa su direccion mientras
    /// sirven de clave.
    cache: Vec<(Vec<Rc<StyleSheet>>, Rc<Stylist>)>,
}

fn key(sheets: &[Rc<StyleSheet>]) -> Vec<usize> {
    sheets.iter().map(|s| Rc::as_ptr(s) as usize).collect()
}

impl Scoped {
    /// Cambia las hojas de una raiz. Devuelve si cambiaron.
    pub fn set(&mut self, root: NodeId, sheets: Vec<Rc<StyleSheet>>) -> bool {
        let old = self.sheets.get(&root).map(|s| key(s));
        if old.as_deref() == Some(&key(&sheets)[..]) || (old.is_none() && sheets.is_empty()) {
            return false;
        }
        self.built.remove(&root);
        if sheets.is_empty() {
            self.sheets.remove(&root);
        } else {
            self.sheets.insert(root, sheets);
        }
        true
    }

    /// Olvida lo compilado (cambio el dispositivo o una hoja por dentro).
    pub fn clear_built(&mut self) {
        self.built.clear();
        self.cache.clear();
    }

    /// Compila lo que falte y descarta las raices que ya no existen.
    pub fn ensure(&mut self, doc: &Document, device: &Device) {
        if self.sheets.is_empty() {
            self.built.clear();
            return;
        }
        self.sheets.retain(|r, _| doc.get(*r).is_some());
        self.built.retain(|r, _| doc.get(*r).is_some());
        let missing: Vec<NodeId> = self.sheets.keys().filter(|r| !self.built.contains_key(r)).copied().collect();
        for r in missing {
            let sheets = &self.sheets[&r];
            let k = key(sheets);
            let st = match self.cache.iter().find(|c| key(&c.0) == k) {
                Some(c) => c.1.clone(),
                None => {
                    let list: Vec<(Rc<StyleSheet>, Origin)> = sheets.iter().map(|s| (s.clone(), Origin::Author)).collect();
                    let st = Rc::new(Stylist::build(&list, device));
                    if self.cache.len() >= MAX_CACHED_STYLISTS {
                        self.cache.remove(0);
                    }
                    self.cache.push((sheets.clone(), st.clone()));
                    st
                }
            };
            self.built.insert(r, st);
        }
    }
}

/// Numero de limites de sombra entre el arbol de `root` y el documento (0 para el documento).
pub(crate) fn tree_depth(doc: &Document, root: NodeId) -> u8 {
    let mut d = 0u8;
    let mut cur = root;
    while let Some(h) = doc.shadow_host(cur) {
        d = d.saturating_add(1);
        if d == u8::MAX {
            break;
        }
        cur = doc.root_of(h);
    }
    d
}
