//! Estado de elemento personalizado (custom elements) de cada elemento.
//!
//! Lo escribe quien ejecuta los scripts y lo leen el estilo (`:defined`) y la
//! serializacion. Los elementos sin estado guardado lo deducen de su nombre.

use crate::{Document, Namespace, NodeId};

/// "custom element state" del estandar HTML.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CustomState {
    Undefined,
    Failed,
    Uncustomized,
    Precustomized,
    Custom,
}

const RESERVED: &[&str] =
    &["annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"];

fn pcen_char(c: char) -> bool {
    matches!(c, '-' | '.' | '0'..='9' | '_' | 'a'..='z' | '\u{B7}' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{203F}'..='\u{2040}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}'
        | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// "valid custom element name": empieza por minuscula ASCII, lleva un guion y no esta reservado.
pub fn is_valid_custom_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_lowercase()) || !name.contains('-') || RESERVED.contains(&name) {
        return false;
    }
    chars.all(pcen_char)
}

impl Document {
    /// Estado de elemento personalizado. Sin estado guardado: `Undefined` para los elementos
    /// HTML con nombre de elemento personalizado y `Uncustomized` para el resto.
    pub fn custom_state(&self, id: NodeId) -> CustomState {
        if !self.custom.is_empty()
            && let Some(s) = self.custom.get(&id)
        {
            return *s;
        }
        match self.element(id) {
            Some(e)
                if e.namespace == Namespace::Html && {
                    let n = e.name.as_str();
                    n.contains('-') && is_valid_custom_element_name(&n)
                } =>
            {
                CustomState::Undefined
            }
            _ => CustomState::Uncustomized,
        }
    }

    pub fn set_custom_state(&mut self, id: NodeId, state: CustomState) {
        if self.get(id).is_some() {
            self.version += 1;
            self.custom.insert(id, state);
        }
    }

    /// `:defined`: el elemento no es personalizado o ya se construyo.
    pub fn is_defined(&self, id: NodeId) -> bool {
        matches!(self.custom_state(id), CustomState::Uncustomized | CustomState::Custom)
    }

    /// Numero de huecos de la arena (vivos y libres). Con [`Document::node_at`] permite
    /// recorrer los nodos creados desde un momento dado.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Nodo vivo en el hueco `index`.
    pub fn node_at(&self, index: usize) -> Option<NodeId> {
        let slot = self.slots.get(index)?;
        slot.node.as_ref()?;
        Some(NodeId { index: index as u32, generation: slot.generation })
    }
}
