//! Contenido en linea ya preparado: texto tras colapsar espacios y aplicar `text-transform`,
//! niveles bidi, saltos permitidos y tramos de glifos. No depende del ancho disponible, asi
//! que se conserva mientras no cambien el texto ni los estilos.

use crate::engine::Engine;
use crate::letter::letter_len;
use crate::limits::MAX_RUN_BYTES;
use crate::tree::{NONE, Part, SeqKind, flag::FLOAT};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_text::unicode::bidi::BidiInfo;
use rsm_text::unicode::linebreak::line_breaks;
use rsm_text::unicode::segment::grapheme_boundaries;
use rsm_text::unicode::{bc, bidi_class, is_east_asian};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ItemType {
    Text,
    Tab,
    Newline,
    Open,
    Close,
    Atomic,
    Float,
    Oof,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Item {
    pub ty: ItemType,
    pub bx: u32,
    /// Posicion del `Open` que lo contiene, o `NONE`. La de un `Close` es la de su `Open`.
    pub parent: u32,
    pub start: u32,
    pub end: u32,
    /// Tramos formados.
    pub runs: (u32, u32),
    pub level: u8,
    /// En `Open` y `Close`, si la caja empieza o termina de verdad aqui.
    pub edge: bool,
}

/// Glifo formado. Los pocos que llevan desplazamiento lo guardan aparte.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Glyph {
    pub id: u16,
    /// Inicio de su grupo de caracteres, desde el principio del tramo.
    pub cluster: u16,
    pub advance: f32,
}

/// Tramo con una sola fuente y direccion; sus glifos van en orden visual.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    pub font: u32,
    pub level: u8,
    pub start: u32,
    pub end: u32,
    pub glyphs: (u32, u32),
}

impl Run {
    pub fn rtl(&self) -> bool {
        self.level % 2 == 1
    }
}

/// A partir de `at` (en el texto preparado), los bytes vienen de `dom` en la caja `bx`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MapSeg {
    pub at: u32,
    pub bx: u32,
    pub dom: u32,
}

#[derive(Default)]
pub(crate) struct InlineContent {
    pub text: String,
    pub items: Vec<Item>,
    pub runs: Vec<Run>,
    pub glyphs: Vec<Glyph>,
    /// Desplazamientos (glifo, dx, dy), ordenados por glifo.
    pub offsets: Vec<(u32, f32, f32)>,
    /// Un bit por byte del texto: se puede partir la linea antes de el.
    breaks: Vec<u64>,
    pub map: Vec<MapSeg>,
    pub bidi: bool,
}

impl InlineContent {
    pub fn can_break(&self, at: u32) -> bool {
        self.breaks.get(at as usize / 64).is_some_and(|w| w >> (at % 64) & 1 == 1)
    }
    fn set_break(&mut self, at: usize, on: bool) {
        if let Some(w) = self.breaks.get_mut(at / 64) {
            let bit = 1u64 << (at % 64);
            if on { *w |= bit } else { *w &= !bit }
        }
    }
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.text.capacity()
            + self.items.capacity() * size_of::<Item>()
            + self.runs.capacity() * size_of::<Run>()
            + self.glyphs.capacity() * size_of::<Glyph>()
            + self.offsets.capacity() * size_of::<(u32, f32, f32)>()
            + self.breaks.capacity() * 8
            + self.map.capacity() * size_of::<MapSeg>()
    }
    pub fn is_space(&self, r: &Run, g: &Glyph) -> bool {
        self.text.as_bytes().get((r.start + u32::from(g.cluster)) as usize) == Some(&b' ')
    }
}

pub(crate) fn wraps(st: &ComputedStyle) -> bool {
    st.text.text_wrap_mode == TextWrapMode::Wrap
}

struct Builder {
    c: InlineContent,
    open: Vec<u32>,
    /// El ultimo caracter es un espacio colapsable, o no hay nada delante.
    after_space: bool,
    /// Ultimo caracter forma parte de una palabra, para `capitalize`.
    in_word: bool,
    /// Lo que se escribe en lugar de cada caracter del texto en curso (`-webkit-text-security`).
    mask: Option<char>,
    /// Byte del nodo de texto en el que empieza lo que se escribe (tras su primera letra).
    skipped: usize,
}

impl Builder {
    fn item(&mut self, ty: ItemType, bx: u32, start: u32) -> &mut Item {
        let parent = self.open.last().copied().unwrap_or(NONE);
        let end = self.c.text.len() as u32;
        let i = self.c.items.len();
        self.c.items.push(Item { ty, bx, parent, start, end, runs: (0, 0), level: 0, edge: true });
        &mut self.c.items[i]
    }

    fn push_char(&mut self, c: char, bx: u32, dom: usize) {
        let at = self.c.text.len() as u32;
        let dom = (self.skipped + dom) as u32;
        // Oculto, tambien los espacios: solo quedan los saltos conservados.
        let c = match self.mask {
            Some(m) if c != '\n' => m,
            _ => c,
        };
        let contiguous = self.c.map.last().is_some_and(|m| m.bx == bx && dom.wrapping_sub(m.dom) == at.wrapping_sub(m.at));
        if !contiguous {
            self.c.map.push(MapSeg { at, bx, dom });
        }
        self.c.text.push(c);
    }

    fn text(&mut self, bx: u32, s: &str, st: &ComputedStyle) {
        use WhiteSpaceCollapse as W;
        let mode = st.text.white_space_collapse;
        let keep_spaces = matches!(mode, W::Preserve | W::BreakSpaces | W::PreserveSpaces);
        let keep_lines = matches!(mode, W::Preserve | W::PreserveBreaks | W::BreakSpaces);
        let transform = st.text.text_transform;
        self.mask = st.rare.webkit_text_security.mask();
        let mut start = self.c.text.len() as u32;
        for (i, c) in s.char_indices() {
            if c == '\n' && keep_lines {
                // Los espacios colapsables antes de un salto desaparecen al cerrar la linea.
                if self.c.text.len() as u32 > start {
                    self.item(ItemType::Text, bx, start);
                }
                start = self.c.text.len() as u32;
                self.push_char('\n', bx, i);
                self.item(ItemType::Newline, bx, start);
                start = self.c.text.len() as u32;
                self.after_space = true;
                self.in_word = false;
                continue;
            }
            if c == '\t' && keep_spaces {
                if self.c.text.len() as u32 > start {
                    self.item(ItemType::Text, bx, start);
                }
                start = self.c.text.len() as u32;
                self.push_char('\t', bx, i);
                self.item(ItemType::Tab, bx, start);
                start = self.c.text.len() as u32;
                self.after_space = false;
                self.in_word = false;
                continue;
            }
            if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                self.in_word = false;
                if keep_spaces {
                    if c != '\r' {
                        self.push_char(' ', bx, i);
                    }
                    self.after_space = false;
                } else if !self.after_space {
                    // Un salto de linea entre caracteres de ancho completo no deja espacio.
                    let wide = |c: Option<char>| c.is_some_and(|c| is_east_asian(c as u32) && !('\u{AC00}'..='\u{D7A3}').contains(&c));
                    let rest = &s[i..];
                    let blank = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
                    let next = rest.trim_start_matches(blank);
                    if rest[..rest.len() - next.len()].contains('\n') && wide(next.chars().next()) && wide(self.c.text.chars().next_back()) {
                        self.after_space = true;
                        continue;
                    }
                    self.push_char(' ', bx, i);
                    self.after_space = true;
                }
                continue;
            }
            self.after_space = false;
            let starts = !self.in_word && c.is_alphanumeric();
            self.in_word = c.is_alphanumeric() || (self.in_word && matches!(c, '\'' | '’'));
            match transform {
                TextTransform::Uppercase => {
                    c.to_uppercase().for_each(|u| self.push_char(u, bx, i));
                }
                TextTransform::Lowercase => {
                    c.to_lowercase().for_each(|u| self.push_char(u, bx, i));
                }
                TextTransform::Capitalize if starts => {
                    c.to_uppercase().for_each(|u| self.push_char(u, bx, i));
                }
                TextTransform::FullWidth if ('!'..='~').contains(&c) => {
                    let w = char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap_or(c);
                    self.push_char(w, bx, i);
                }
                _ => self.push_char(c, bx, i),
            }
        }
        if self.c.text.len() as u32 > start {
            self.item(ItemType::Text, bx, start);
        }
        self.mask = None;
    }
}

/// Controles bidi que equivalen a `unicode-bidi` en una caja en linea: apertura y cierre.
fn bidi_controls(st: &ComputedStyle) -> (&'static str, &'static str) {
    let rtl = st.text.direction == Direction::Rtl;
    let pick = |l, r| if rtl { r } else { l };
    match st.misc.unicode_bidi {
        UnicodeBidi::Normal => ("", ""),
        UnicodeBidi::Embed => (pick("\u{202A}", "\u{202B}"), "\u{202C}"),
        UnicodeBidi::Isolate => (pick("\u{2066}", "\u{2067}"), "\u{2069}"),
        UnicodeBidi::BidiOverride => (pick("\u{202D}", "\u{202E}"), "\u{202C}"),
        UnicodeBidi::IsolateOverride => (pick("\u{2068}\u{202D}", "\u{2068}\u{202E}"), "\u{202C}\u{2069}"),
        UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    }
}

/// Saltos entre caracteres ASCII visibles. Chrome se aparta aqui de UAX 14 para no partir
/// rutas y direcciones por cualquier barra.
fn ascii_break(before: Option<u8>, a: u8, b: u8) -> bool {
    match a {
        // Un guion ante un numero puede ser un signo menos.
        b'-' if b.is_ascii_digit() => before.is_some_and(|c| c.is_ascii_alphanumeric()),
        b'-' => !matches!(b, b'!' | b'$' | b')' | b',' | b'.' | b'/' | b':' | b';' | b'?' | b']' | b'}'),
        b'?' => !matches!(b, b'!' | b'"' | b'\'' | b')' | b',' | b'.' | b'/' | b':' | b';' | b'?' | b']' | b'}'),
        b'$' | b'\'' | b'(' | b'/' | b'<' | b'@' | b'[' | b'^' | b'_' | b'`' | b'{' => false,
        _ if a.is_ascii_alphanumeric() => false,
        _ => matches!(b, b'(' | b'<' | b'[' | b'{'),
    }
}

fn needs_bidi(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|c| {
            let c = c as u32;
            c >= 0x590 && matches!(bidi_class(c), bc::R | bc::AL | bc::AN | bc::RLE | bc::RLO | bc::RLI)
        })
}

impl Engine<'_> {
    /// Contenido en linea de `b`, preparado ahora o en una pasada anterior.
    pub fn inline_content(&mut self, b: u32) -> Rc<InlineContent> {
        if let Some(c) = &self.t.b(b).inline {
            return c.clone();
        }
        let c = Rc::new(self.prepare_inline(b));
        self.stats.shaped += 1;
        self.t.bm(b).inline = Some(c.clone());
        c
    }

    fn prepare_inline(&mut self, b: u32) -> InlineContent {
        let base = self.t.b(b).style.clone();
        let mut w = Builder { c: InlineContent::default(), open: Vec::new(), after_space: true, in_word: false, mask: None, skipped: 0 };
        // Las cajas de las primeras letras, que no estan en la secuencia.
        let mut letters = Vec::new();
        for i in 0..self.t.b(b).seq.len() {
            let s = self.t.b(b).seq[i];
            let x = self.t.b(s.bx);
            let at = w.c.text.len() as u32;
            match s.kind {
                SeqKind::Text => {
                    let t = match (&x.text, x.node) {
                        (Some(t), _) => Some(&**t),
                        (None, Some(n)) => self.doc.get(n).and_then(|n| n.as_text()),
                        _ => None,
                    };
                    let Some(mut t) = t else { continue };
                    // El texto de una primera letra flotante, en la caja de esta.
                    if x.part == Part::FirstLetter {
                        t = &t[..letter_len(t)];
                    }
                    let Some(l) = self.t.letters.get(&s.bx) else {
                        w.text(s.bx, t, &x.style);
                        continue;
                    };
                    let (letter, piece, n) = (l.bx, l.piece, letter_len(t));
                    letters.push((letter, piece));
                    if self.t.b(letter).is(FLOAT) {
                        w.item(ItemType::Float, letter, at);
                        w.in_word = t[..n].ends_with(char::is_alphanumeric);
                    } else {
                        let me = w.c.items.len() as u32;
                        w.item(ItemType::Open, letter, at);
                        w.open.push(me);
                        w.text(piece, &t[..n], &self.t.b(piece).style);
                        let end = w.c.text.len() as u32;
                        w.item(ItemType::Close, letter, end);
                        w.open.pop();
                    }
                    w.skipped = n;
                    w.text(s.bx, &t[n..], &x.style);
                    w.skipped = 0;
                }
                SeqKind::Open | SeqKind::Reopen => {
                    w.c.text.push_str(bidi_controls(&x.style).0);
                    let me = w.c.items.len() as u32;
                    let item = w.item(ItemType::Open, s.bx, at);
                    item.edge = s.kind == SeqKind::Open;
                    w.open.push(me);
                }
                SeqKind::Close | SeqKind::Suspend => {
                    w.c.text.push_str(bidi_controls(&x.style).1);
                    let item = w.item(ItemType::Close, s.bx, at);
                    item.edge = s.kind == SeqKind::Close;
                    w.open.pop();
                }
                SeqKind::Break => {
                    w.c.text.push('\n');
                    w.item(ItemType::Newline, s.bx, at);
                    w.after_space = true;
                    w.in_word = false;
                }
                SeqKind::Wbr => {
                    w.c.text.push('\u{200B}');
                    w.item(ItemType::Text, s.bx, at);
                }
                SeqKind::Atomic => {
                    w.c.text.push('\u{FFFC}');
                    w.item(ItemType::Atomic, s.bx, at);
                    w.after_space = false;
                    w.in_word = false;
                }
                SeqKind::Float => {
                    w.item(ItemType::Float, s.bx, at);
                }
                SeqKind::Oof => {
                    w.item(ItemType::Oof, s.bx, at);
                }
            }
        }
        let mut c = w.c;
        for (letter, piece) in letters {
            self.t.bm(letter).host = b;
            if !self.t.b(letter).is(FLOAT) {
                self.t.bm(piece).host = b;
            }
        }
        self.find_breaks(&mut c, &base);
        self.shape_items(&mut c, &base);
        c.text.shrink_to_fit();
        c.items.shrink_to_fit();
        c.runs.shrink_to_fit();
        c.glyphs.shrink_to_fit();
        c.map.shrink_to_fit();
        c
    }

    fn find_breaks(&self, c: &mut InlineContent, base: &ComputedStyle) {
        c.breaks = vec![0; c.text.len() / 64 + 1];
        for b in line_breaks(&c.text) {
            if b.pos < c.text.len() {
                c.set_break(b.pos, true);
            }
        }
        let bytes = std::mem::take(&mut c.text).into_bytes();
        for i in 1..bytes.len() {
            let (a, b) = (bytes[i - 1], bytes[i]);
            if a == b' ' && b != b' ' && b != b'\n' {
                c.set_break(i, true);
            } else if a.is_ascii_graphic() && b.is_ascii_graphic() {
                let before = i.checked_sub(2).map(|p| bytes[p]);
                c.set_break(i, ascii_break(before, a, b));
            }
        }
        c.text = String::from_utf8(bytes).unwrap_or_default();
        for i in 0..c.items.len() {
            let it = c.items[i];
            let (s, e) = (it.start as usize, it.end as usize);
            let style = match it.ty {
                ItemType::Text | ItemType::Tab => self.t.b(it.bx).style.clone(),
                ItemType::Atomic if it.parent == NONE => {
                    if !wraps(base) {
                        c.set_break(e, false);
                    }
                    continue;
                }
                ItemType::Atomic => self.t.b(c.items[it.parent as usize].bx).style.clone(),
                _ => continue,
            };
            if !wraps(&style) {
                for p in s + 1..=e {
                    c.set_break(p, false);
                }
                continue;
            }
            if it.ty != ItemType::Text {
                continue;
            }
            let t = &style.text;
            let custom = t.word_break != WordBreak::Normal
                || t.line_break == LineBreak::Anywhere
                || t.white_space_collapse == WhiteSpaceCollapse::BreakSpaces
                || t.hyphens == Hyphens::None;
            if !custom {
                continue;
            }
            let seg = c.text[s..e].to_string();
            let mut prev: Option<char> = None;
            for w in grapheme_boundaries(&seg).windows(2) {
                let next = seg[w[0]..].chars().next();
                if let (Some(p), Some(n)) = (prev, next) {
                    let at = s + w[0];
                    let word = |c: char| c.is_alphanumeric();
                    if t.line_break == LineBreak::Anywhere
                        || (t.white_space_collapse == WhiteSpaceCollapse::BreakSpaces && p == ' ')
                        || (t.word_break == WordBreak::BreakAll && word(p) && word(n))
                    {
                        c.set_break(at, true);
                    } else if (t.word_break == WordBreak::KeepAll && word(p) && word(n)) || (t.hyphens == Hyphens::None && p == '\u{AD}') {
                        c.set_break(at, false);
                    }
                }
                prev = seg[w[0]..w[1]].chars().next_back();
            }
        }
    }

    fn shape_items(&mut self, c: &mut InlineContent, base: &ComputedStyle) {
        let rtl = base.text.direction == Direction::Rtl;
        let mut levels = Vec::new();
        if rtl || needs_bidi(&c.text) {
            c.bidi = true;
            let plain = base.misc.unicode_bidi == UnicodeBidi::Plaintext;
            let level = if plain { None } else { Some(u8::from(rtl)) };
            levels = BidiInfo::new(&c.text, level).levels;
        }
        let default = u8::from(rtl);
        let level_at = |i: usize| levels.get(i).copied().unwrap_or(default);
        for i in 0..c.items.len() {
            let it = c.items[i];
            let (s, e) = (it.start as usize, it.end as usize);
            let level = match it.ty {
                _ if !c.bidi => 0,
                ItemType::Open => level_at(e),
                ItemType::Close if s > 0 => level_at(s - 1),
                _ => level_at(s),
            };
            c.items[i].level = level;
            if it.ty != ItemType::Text {
                continue;
            }
            let font = self.t.b(it.bx).style.font.clone();
            let info = self.text.style(&font, self.t.lang.as_deref());
            let first = c.runs.len() as u32;
            let mut a = s;
            while a < e {
                // Tramo de un solo nivel y longitud acotada, cortado tras un espacio si cabe.
                let l = if c.bidi { level_at(a) } else { 0 };
                let mut z = if c.bidi { (a..e).find(|&j| level_at(j) != l).unwrap_or(e) } else { e };
                if z - a > MAX_RUN_BYTES {
                    let mut m = a + MAX_RUN_BYTES;
                    while !c.text.is_char_boundary(m) {
                        m -= 1;
                    }
                    z = c.text[a..m].rfind(' ').map_or(m, |p| a + p + 1);
                }
                for r in self.text.shaper.clone().shape_range(&c.text, a..z, &info.style, l) {
                    let font = self.text.font_id(&r);
                    let start = c.glyphs.len() as u32;
                    for g in &r.glyphs {
                        // Un guion opcional no se ve ni ocupa dentro de la linea.
                        if c.text.as_bytes().get(g.cluster as usize..g.cluster as usize + 2) == Some(&[0xC2, 0xAD]) {
                            continue;
                        }
                        if g.x_offset != 0.0 || g.y_offset != 0.0 {
                            c.offsets.push((c.glyphs.len() as u32, g.x_offset, g.y_offset));
                        }
                        c.glyphs.push(Glyph { id: g.id, cluster: (g.cluster as usize).saturating_sub(r.range.start) as u16, advance: g.x_advance });
                    }
                    c.runs.push(Run { font, level: l, start: r.range.start as u32, end: r.range.end as u32, glyphs: (start, c.glyphs.len() as u32) });
                }
                a = z;
            }
            c.items[i].runs = (first, c.runs.len() as u32);
        }
    }
}
