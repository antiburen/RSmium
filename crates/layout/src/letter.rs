//! `::first-letter`: la primera letra de un bloque, con su puntuacion, pasa a una caja con el
//! estilo de la regla. La caja de texto sigue siendo una; al preparar sus lineas se reparte. Una
//! letra capital flotante es una caja de bloque con su propio texto.

use crate::classify::classify_display;
use crate::tree::{Kind, LBox, NONE, Part, Tree, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_text::unicode::segment::grapheme_boundaries;
use rsm_text::unicode::{gc, general_category};
use std::rc::Rc;

/// La primera letra que se le ha dado a una caja de texto.
pub(crate) struct Letter {
    /// El bloque cuya regla se aplica.
    pub block: u32,
    /// Caja del pseudoelemento: en linea o flotante.
    pub bx: u32,
    /// Su caja de texto, la que tiene las letras.
    pub piece: u32,
}

/// Bytes de `text` que forman su primera letra: los blancos de delante, la puntuacion que la rodea
/// y un grafema, como Chrome (los guiones no cuentan como puntuacion).
pub(crate) fn letter_len(text: &str) -> usize {
    let punct = |c: char| matches!(general_category(c as u32), gc::PS | gc::PE | gc::PI | gc::PF | gc::PO);
    let white = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let mut rest = text.trim_start_matches(white);
    let after = rest.trim_start_matches(punct);
    if after.len() < rest.len() {
        // Entre la puntuacion y la letra pueden ir espacios («  Hola »).
        rest = after.trim_start_matches(|c: char| punct(c) || general_category(c as u32) == gc::ZS);
    }
    // Los limites de grafema, solo del principio: el texto puede ser enorme.
    let head = &rest[..(0..=64.min(rest.len())).rev().find(|&i| rest.is_char_boundary(i)).unwrap_or(0)];
    if let Some(&end) = grapheme_boundaries(head).get(1) {
        rest = &rest[end..];
    }
    text.len() - rest.trim_start_matches(punct).len()
}

impl Tree {
    /// El texto al que va la primera letra de `block`: lo primero que se ve en el, bajando por sus
    /// cajas en linea y sus bloques. Nada si antes hay algo que no es texto.
    fn letter_target(&self, block: u32) -> Option<u32> {
        let mut stack: Vec<u32> = self.b(block).raw.iter().rev().copied().collect();
        while let Some(c) = stack.pop() {
            let x = self.b(c);
            if x.is(OOF | FLOAT) || matches!(x.part, Part::Marker | Part::Backdrop) {
                continue;
            }
            match x.kind {
                Kind::Text if x.is(BLANK | EMPTY) => {}
                Kind::Text => return (!self.letters.contains_key(&c)).then_some(c),
                Kind::Inline => stack.extend(x.raw.iter().rev()),
                // Un hijo con su propia regla se queda con su letra.
                Kind::Block if !x.is(INLINE_LEVEL) && !self.letter_of.contains_key(&c) => stack.extend(x.raw.iter().rev()),
                _ => return None,
            }
        }
        None
    }

    /// Pone al dia la primera letra de `block`, antes de ordenar su contenido.
    pub(crate) fn place_letter(&mut self, block: u32) {
        if self.letter_styles.is_empty() && self.letter_of.is_empty() {
            return;
        }
        let x = self.b(block);
        let style = (x.part == Part::Element && x.kind == Kind::Block).then(|| x.node.and_then(|n| self.letter_styles.get(&n)).cloned()).flatten();
        if let Some(old) = self.letter_of.remove(&block)
            && self.letters.get(&old).is_some_and(|l| l.block == block)
            && let Some(l) = self.letters.remove(&old)
        {
            self.free_subtree(l.bx);
            self.rearrange_text(old);
        }
        let Some(style) = style else { return };
        let Some(text) = self.letter_target(block) else { return };
        let (bx, piece) = self.letter_box(block, text, &style);
        self.letters.insert(text, Letter { block, bx, piece });
        self.letter_of.insert(block, text);
        self.rearrange_text(text);
    }

    fn letter_box(&mut self, block: u32, text: u32, style: &ComputedStyle) -> (u32, u32) {
        let up = self.b(text).parent;
        // Ni se coloca aparte ni es otra cosa que una caja en linea o un bloque flotante.
        let mut style = style.clone();
        let l = Rc::make_mut(&mut style.layout);
        l.position = Position::Static;
        l.display = if l.float == Float::None { Display::Inline } else { Display::Block };
        // La letra es parte de la caja en linea que la contiene: lo que la regla no cambia es lo de
        // esa caja (el color de un enlace, la negrita).
        if up != NONE && self.b(up).kind == Kind::Inline {
            let (own, from) = (self.b(block).style.clone(), self.b(up).style.clone());
            if style.text.color == own.text.color {
                Rc::make_mut(&mut style.text).color = from.text.color.clone();
            }
            let font = Rc::make_mut(&mut style.font);
            if font.font_family == own.font.font_family {
                font.font_family = from.font.font_family.clone();
            }
            if font.font_size == own.font.font_size {
                font.font_size = from.font.font_size;
            }
            if font.font_weight == own.font.font_weight {
                font.font_weight = from.font.font_weight;
            }
            if font.font_style == own.font.font_style {
                font.font_style = from.font.font_style;
            }
        }
        let style = Rc::new(style);
        let (kind, flags) = classify_display(&style, false);
        let (node, of) = (self.b(block).node, self.b(text).node);
        let mut x = self.new_box(node, Part::FirstLetter, kind, style.clone());
        (x.flags, x.parent) = (flags, up);
        let bx = self.alloc(x);
        let copy = self.b(text).text.clone();
        let mut q: LBox = self.new_box(of, Part::FirstLetter, Kind::Text, style);
        (q.flags, q.text) = (INLINE_LEVEL, copy);
        let q = self.alloc(q);
        self.leave(bx, vec![q]);
        (bx, q)
    }

    /// El texto cambia de reparto: hay que volver a preparar las lineas en las que esta.
    fn rearrange_text(&mut self, text: u32) {
        if self.b(text).is(FREE) {
            return;
        }
        let stamp = self.stamp;
        self.bm(text).touched = stamp;
        let host = self.b(text).host;
        if host != NONE && !self.b(host).is(FREE) {
            self.bm(host).inline = None;
            self.invalidate_up(host);
        }
    }
}
