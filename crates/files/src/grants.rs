//! Los permisos de lectura concedidos.

use crate::walk::{Chosen, Source};
use std::collections::HashMap;
use std::sync::Arc;

/// Permisos de lectura, cada uno con un numero que nunca se repite y con dueno `O` (para el
/// navegador: el renderer, la pagina y el documento que pidieron elegir).
#[derive(Debug)]
pub struct Grants<O> {
    last: u64,
    files: HashMap<u64, (O, Arc<Source>)>,
}

impl<O> Default for Grants<O> {
    fn default() -> Grants<O> {
        Grants { last: 0, files: HashMap::new() }
    }
}

impl<O: Copy + PartialEq> Grants<O> {
    pub fn add(&mut self, owner: O, chosen: &Chosen) -> u64 {
        self.last += 1;
        self.files.insert(self.last, (owner, chosen.source.clone()));
        self.last
    }

    /// El archivo del permiso `id` si su dueno cumple `allowed`.
    pub fn get(&self, id: u64, allowed: impl Fn(O) -> bool) -> Option<Arc<Source>> {
        self.files.get(&id).filter(|(o, _)| allowed(*o)).map(|(_, s)| s.clone())
    }

    /// Cuantos permisos tiene `owner`.
    pub fn count(&self, owner: O) -> usize {
        self.files.values().filter(|(o, _)| *o == owner).count()
    }

    /// Retira los de los duenos que ya no cumplen `alive`.
    pub fn retain(&mut self, alive: impl Fn(O) -> bool) {
        self.files.retain(|_, (o, _)| alive(*o));
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}
