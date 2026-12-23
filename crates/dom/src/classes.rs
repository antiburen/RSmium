//! Las clases de un elemento resumidas en 64 bits, para descartar sin mirar sus atributos a los que
//! no tienen la que se busca.
//!
//! Se calcula en la primera consulta y se olvida en todo acceso de escritura al elemento, que pasa
//! por [`Document::data_mut`](crate::Document::data_mut) porque los nodos no se prestan de otra
//! forma; tambien al copiarlo y al meterlo en un documento, que es como llega uno ya cambiado. Por
//! eso se pregunta al documento: quien tiene un elemento para escribirlo no puede tenerlo a la vez.

use crate::{Document, Element};
use std::cell::Cell;

/// Marca de mascara calculada: ninguna clase usa este bit.
const KNOWN: u64 = 1 << 63;

/// Cero es que no se ha calculado.
#[derive(Debug, Default)]
pub(crate) struct ClassMask(Cell<u64>);

impl Clone for ClassMask {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl ClassMask {
    pub(crate) fn forget(&self) {
        self.0.set(0);
    }
}

/// El bit de una clase. No distingue mayusculas ASCII: en modo quirks las clases tampoco.
pub fn class_bit(name: &str) -> u64 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193));
    1 << (hash % 63)
}

impl Document {
    /// `false` si `e` seguro que no tiene alguna de las clases de `wanted`, la union de sus
    /// [`class_bit`]; `true` no asegura que las tenga.
    pub fn may_have_classes(&self, e: &Element, wanted: u64) -> bool {
        let mut mask = e.class_mask.0.get();
        if mask == 0 {
            mask = e.classes().fold(KNOWN, |m, c| m | class_bit(c));
            e.class_mask.0.set(mask);
        }
        mask & wanted == wanted
    }
}
