//! El argumento de `::cue()`: con que trozos del arbol de un subtitulo (WebVTT) casa.

use crate::selector::{AttrOp, AttrSelector, PseudoClass, Simple};

/// Un nodo del arbol de una entrada. La raiz (la entrada entera) no tiene etiqueta.
#[derive(Clone, Copy, Debug, Default)]
pub struct CueTarget<'a> {
    /// `c`, `i`, `b`, `u`, `ruby`, `rt`, `v`, `lang`; vacio, la raiz.
    pub tag: &'a str,
    pub classes: &'a [String],
    /// La voz de `<v>` o el idioma de `<lang>`.
    pub annotation: &'a str,
    /// El identificador de la entrada (solo lo tiene la raiz).
    pub id: &'a str,
    /// Hay una marca de tiempo ya pasada entera detras de el (`:past`); la raiz, nunca.
    pub past: bool,
    /// Hay una marca de tiempo por llegar entera delante de el (`:future`); la raiz, nunca.
    pub future: bool,
}

fn attribute(a: &AttrSelector, node: &CueTarget) -> bool {
    let value = match (node.tag, &*a.name_lower.as_str()) {
        ("v", "voice") | ("lang", "lang") => node.annotation,
        _ => return false,
    };
    let fold = |s: &str| if a.ignore_case == Some(true) { s.to_ascii_lowercase() } else { s.to_string() };
    let (value, want) = (fold(value), fold(&a.value));
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => value == want,
        AttrOp::Includes => value.split_ascii_whitespace().any(|w| w == want),
        AttrOp::DashMatch => value == want || value.strip_prefix(&want).is_some_and(|r| r.starts_with('-')),
        AttrOp::Prefix => !want.is_empty() && value.starts_with(&want),
        AttrOp::Suffix => !want.is_empty() && value.ends_with(&want),
        AttrOp::Substring => !want.is_empty() && value.contains(&want),
    }
}

/// `node` cumple alguno de los compuestos de `list`.
pub(crate) fn matches(list: &[Box<[Simple]>], node: &CueTarget) -> bool {
    list.iter().any(|compound| {
        compound.iter().all(|part| match part {
            // Los trozos no son elementos: el `@namespace` por defecto de la hoja (lo lleva la
            // del agente de usuario) no los descarta.
            Simple::Universal | Simple::DefaultNamespace(_) => true,
            Simple::Type { name_lower, .. } => *name_lower.as_str() == *node.tag,
            Simple::Class(c) => node.classes.iter().any(|x| **x == **c),
            Simple::Id(id) => !node.id.is_empty() && **id == *node.id,
            Simple::Attr(a) => attribute(a, node),
            Simple::Pseudo(PseudoClass::Past) => node.past,
            Simple::Pseudo(PseudoClass::Future) => node.future,
            _ => false,
        })
    })
}

/// Alguno de los compuestos de `list` depende del momento del video.
pub(crate) fn depends_on_time(list: &[Box<[Simple]>]) -> bool {
    list.iter().any(|c| c.iter().any(|p| matches!(p, Simple::Pseudo(PseudoClass::Past | PseudoClass::Future))))
}
