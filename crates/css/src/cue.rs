//! El argumento de `::cue()`: con que trozos del arbol de un subtitulo (WebVTT) casa.

use crate::selector::{AttrOp, AttrSelector, Simple};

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
            Simple::Universal => true,
            Simple::Type { name_lower, .. } => *name_lower.as_str() == *node.tag,
            Simple::Class(c) => node.classes.iter().any(|x| **x == **c),
            Simple::Id(id) => !node.id.is_empty() && **id == *node.id,
            Simple::Attr(a) => attribute(a, node),
            _ => false,
        })
    })
}

#[cfg(test)]
mod tests {
    use crate::{CueTarget, Device, NoState, ParseOptions, StyleEngine, StyleSheet};

    #[test]
    fn cue_rules_reach_the_whole_cue_and_its_parts() {
        let doc = rsm_html::parse_document("<!DOCTYPE html><video></video>", Default::default());
        let video = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("video"))).unwrap();
        let css = "video::cue { color: red; font-size: 200% } video::cue(b) { color: blue } \
                   ::cue(c.lime, v[voice=\"Ana\"]) { color: lime } ::cue(#uno) { font-style: italic }";
        let mut engine = StyleEngine::new(Device::default());
        engine.add_stylesheet(std::rc::Rc::new(StyleSheet::parse(css, ParseOptions::default())));
        engine.restyle(&doc, &NoState);
        let base = engine.computed_style(&doc, &NoState, video).unwrap();
        let of = |tag: &str, classes: &[String], annotation: &str, id: &str, parent| {
            engine.cue_style(&doc, &NoState, video, &CueTarget { tag, classes, annotation, id }, parent)
        };
        let root = of("", &[], "", "uno", &base);
        let color = |s: &crate::ComputedStyle| s.resolve_color(&s.text.color).to_srgb8();
        assert_eq!(color(&root), (255, 0, 0, 255));
        assert_eq!(root.font.font_size.0, 2.0 * base.font.font_size.0);
        assert_eq!(root.font.font_style, crate::values::FontStyle::Italic);
        assert_eq!(color(&of("b", &[], "", "", &root)), (0, 0, 255, 255));
        assert_eq!(color(&of("c", &["lime".to_string()], "", "", &root)), (0, 255, 0, 255));
        assert_eq!(color(&of("v", &[], "Ana", "", &root)), (0, 255, 0, 255));
        // Lo que no casa hereda del padre.
        assert_eq!(color(&of("v", &[], "Eva", "", &root)), (255, 0, 0, 255));
    }
}
