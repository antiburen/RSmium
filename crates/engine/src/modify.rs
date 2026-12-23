//! `Selection.modify`: mover el foco de la seleccion como lo haria el teclado, con las paradas
//! visibles de [`rsm_editing::caret`].

use crate::view::View;
use rsm_dom::{Document, NodeId};
use rsm_editing::caret::Stops;
use rsm_editing::point::Point;
use rsm_webapi::Granularity;

/// Paradas que se miran como mucho buscando el final de una frase o de un parrafo.
const MAX_SCAN: usize = 100_000;

/// La primera parada desde `i` hacia donde se diga que cumple `found`; si no la hay, el extremo.
fn scan(stops: &Stops, mut i: usize, forward: bool, found: impl Fn(usize) -> bool) -> usize {
    for _ in 0..MAX_SCAN {
        let next = if forward { (i + 1).min(stops.len() - 1) } else { i.saturating_sub(1) };
        if next == i || found(next) {
            return next;
        }
        i = next;
    }
    i
}

/// El principio del parrafo de la parada `from`.
fn paragraph_start(stops: &Stops, from: usize) -> usize {
    let after_break = |i: usize| i == 0 || stops.ch(i - 1) == Some('\n');
    if after_break(from) { from } else { scan(stops, from, false, after_break) }
}

/// Empieza una frase: tras un salto, o tras `.`, `!` o `?` y los espacios que les siguen.
fn starts_sentence(stops: &Stops, i: usize) -> bool {
    if i == 0 || stops.ch(i - 1) == Some('\n') {
        return true;
    }
    if stops.ch(i).is_some_and(char::is_whitespace) || !stops.ch(i - 1).is_some_and(char::is_whitespace) {
        return false;
    }
    let mut at = i - 1;
    while at > 0 && stops.ch(at - 1).is_some_and(|c| c != '\n' && c.is_whitespace()) {
        at -= 1;
    }
    at > 0 && matches!(stops.ch(at - 1), Some('.' | '!' | '?'))
}

impl View {
    /// El foco nuevo de la seleccion (`anchor`, `focus`) al moverlo una unidad.
    pub(crate) fn modify_selection(
        &mut self,
        doc: &Document,
        anchor: (NodeId, u32),
        focus: (NodeId, u32),
        extend: bool,
        forward: bool,
        unit: Granularity,
    ) -> Option<(NodeId, u32)> {
        let editable = |n: &NodeId| doc.attr(*n, "contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false"));
        let host = std::iter::once(focus.0).chain(doc.ancestors(focus.0)).find(editable);
        let root = host.or_else(|| doc.children(doc.root()).find(|&c| doc.element(c).is_some()))?;
        let stops = Stops::collect(doc, &self.styles, &self.layout, root);
        let layout = &self.layout;
        let index = |p: (NodeId, u32)| stops.index_of(doc, Point::new(p.0, p.1));
        let mut at = index(focus);
        let last = stops.len() - 1;
        let goal = self.script_goal.take().filter(|g| g.0 == focus).map(|g| g.1);
        let x = goal.or_else(|| stops.rect(doc, layout, at).map(|r| r.x)).unwrap_or(0.0);
        let line_break = |i: usize| stops.ch(i) == Some('\n');
        let to = match unit {
            // Con texto elegido, mover un caracter lo cierra por ese lado.
            Granularity::Character if !extend && anchor != focus => {
                let other = index(anchor);
                if forward { at.max(other) } else { at.min(other) }
            }
            Granularity::Character if forward => (at + 1).min(last),
            Granularity::Character => at.saturating_sub(1),
            Granularity::Word => stops.word(at, forward),
            Granularity::Line => stops.vertical(doc, layout, at, x, forward).unwrap_or(if forward { last } else { 0 }),
            Granularity::LineBoundary => stops.line_edge(doc, layout, at, forward),
            // Hacia delante, el final de un bloque tambien cierra la frase.
            Granularity::Sentence | Granularity::SentenceBoundary => scan(&stops, at, forward, |i| starts_sentence(&stops, i) || forward && line_break(i)),
            Granularity::ParagraphBoundary if forward => {
                if line_break(at) {
                    at
                } else {
                    scan(&stops, at, true, line_break)
                }
            }
            Granularity::ParagraphBoundary => paragraph_start(&stops, at),
            // Al parrafo de al lado, a la misma altura horizontal.
            Granularity::Paragraph => {
                at = paragraph_start(&stops, at);
                let next = if forward {
                    let end = if line_break(at) { at } else { scan(&stops, at, true, line_break) };
                    (end < last).then_some(end + 1)
                } else {
                    at.checked_sub(1).map(|i| paragraph_start(&stops, i))
                };
                match next {
                    Some(mut i) => {
                        let distance = |i: usize| stops.rect(doc, layout, i).map_or(f32::MAX, |r| (r.x - x).abs());
                        while i < last && !line_break(i) && distance(i + 1) < distance(i) {
                            i += 1;
                        }
                        i
                    }
                    None => at,
                }
            }
            Granularity::DocumentBoundary => {
                if forward {
                    last
                } else {
                    0
                }
            }
        };
        let p = stops.at(to);
        if matches!(unit, Granularity::Line | Granularity::Paragraph) {
            self.script_goal = Some(((p.node, p.offset), x));
        }
        Some((p.node, p.offset))
    }
}
