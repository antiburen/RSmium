//! El getter de `innerText` y `outerText`: el texto tal como se ve, segun el algoritmo de HTML
//! ("rendered text collection") sobre los estilos computados.

use crate::cx::Cx;
use crate::elements::approximate_text;
use rsm_css::ComputedStyle;
use rsm_css::values::{ContentVisibility, Display, Float, Position, TextTransform, Visibility, WhiteSpaceCollapse};
use rsm_dom::{Document, Namespace, NodeData, NodeId};
use std::rc::Rc;

enum Work {
    /// Un nodo y el indice de su padre en la lista de contextos.
    Node(NodeId, usize),
    /// Lo que un elemento pone tras su contenido.
    Close { breaks: u8, separator: Option<char>, atomic: bool },
}

/// Lo que un hijo necesita saber del elemento que lo contiene.
struct Parent {
    style: Rc<ComputedStyle>,
    /// Sus hijos son elementos de flex o de rejilla: se vuelven bloques.
    items: bool,
}

/// El texto que se va juntando, con lo que aun no se sabe si saldra.
#[derive(Default)]
struct Text {
    out: String,
    /// Saltos que exigen los bloques; solo salen entre dos textos.
    breaks: u8,
    /// Hay espacio colapsable pendiente.
    space: bool,
    /// Ya hay algo en la linea, asi que un espacio pendiente se veria.
    open: bool,
    /// El ultimo caracter era parte de una palabra (para `capitalize`).
    word: bool,
}

impl Text {
    fn push(&mut self, c: char) {
        if self.breaks > 0 {
            if !self.out.is_empty() {
                (0..self.breaks).for_each(|_| self.out.push('\n'));
            }
            self.breaks = 0;
        }
        if std::mem::take(&mut self.space) && self.open {
            self.out.push(' ');
        }
        self.out.push(c);
        self.open = true;
    }

    fn block(&mut self, breaks: u8) {
        self.breaks = self.breaks.max(breaks);
        (self.space, self.open, self.word) = (false, false, false);
    }

    /// Salto de linea o tabulador que forma parte del texto.
    fn separator(&mut self, c: char) {
        self.space = false;
        self.push(c);
        (self.open, self.word) = (false, false);
    }

    /// Una caja que ocupa sitio en la linea sin texto propio: los espacios de sus lados quedan.
    fn atomic(&mut self) {
        if std::mem::take(&mut self.space) && self.open && self.breaks == 0 {
            self.out.push(' ');
        }
        (self.open, self.word) = (true, false);
    }

    fn text(&mut self, s: &str, st: &ComputedStyle) {
        use WhiteSpaceCollapse as W;
        let mode = st.text.white_space_collapse;
        for c in s.chars() {
            let blank = matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
            match mode {
                W::Preserve | W::BreakSpaces | W::PreserveBreaks if c == '\n' => self.separator('\n'),
                W::Preserve | W::BreakSpaces if blank => {
                    if c != '\r' {
                        self.push(c);
                    }
                    self.word = false;
                }
                W::PreserveSpaces if blank => {
                    self.push(' ');
                    self.word = false;
                }
                _ if blank => (self.space, self.word) = (true, false),
                _ => {
                    let starts = !self.word && c.is_alphanumeric();
                    self.word = c.is_alphanumeric() || (self.word && matches!(c, '\'' | '’'));
                    match st.text.text_transform {
                        TextTransform::Uppercase => c.to_uppercase().for_each(|u| self.push(u)),
                        TextTransform::Lowercase => c.to_lowercase().for_each(|u| self.push(u)),
                        TextTransform::Capitalize if starts => c.to_uppercase().for_each(|u| self.push(u)),
                        _ => self.push(c),
                    }
                }
            }
        }
    }
}

fn style_of(cx: &Cx, n: NodeId) -> Option<Rc<ComputedStyle>> {
    cx.with_host(|h, d| h.computed_style(d, n, None))
}

/// `innerText` de `n`. Sin motor de estilos (un anfitrion que no los da) queda la aproximacion
/// por etiquetas.
pub(crate) fn inner_text(cx: &Cx, n: NodeId) -> String {
    let root = cx.doc().document_element();
    if root.is_none_or(|r| style_of(cx, r).is_none()) {
        return approximate_text(&cx.doc(), n);
    }
    let rendered = style_of(cx, n).filter(|s| !matches!(s.layout.display, Display::None | Display::Contents));
    let Some(style) = rendered else {
        // Lo que no se pinta da su `textContent`.
        return cx.doc().text_content(n);
    };
    let mut text = Text::default();
    let mut parents: Vec<Parent> = Vec::new();
    let mut stack = Vec::new();
    open(&cx.doc(), n, style, &mut parents, &mut stack);
    while let Some(work) = stack.pop() {
        match work {
            Work::Close { breaks, separator, atomic } => {
                if let Some(c) = separator {
                    text.separator(c);
                }
                if atomic {
                    (text.space, text.open) = (false, true);
                }
                if breaks > 0 {
                    text.block(breaks);
                }
            }
            Work::Node(c, parent) => visit(cx, c, parent, &mut text, &mut parents, &mut stack),
        }
    }
    text.out
}

/// Apila los hijos pintados de `n`, en orden.
fn open(d: &Document, n: NodeId, style: Rc<ComputedStyle>, parents: &mut Vec<Parent>, stack: &mut Vec<Work>) {
    if style.layout.content_visibility == ContentVisibility::Hidden {
        return;
    }
    let display = style.layout.display;
    // `display: contents` deja a sus hijos donde estaria el: heredan el papel de su padre.
    let items = match display {
        Display::Contents => parents.last().is_some_and(|p| p.items),
        d => matches!(d, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid),
    };
    let e = d.element(n);
    let is = |name: &str| e.is_some_and(|e| e.is_html(name));
    let child_is = |c: NodeId, name: &str| d.element(c).is_some_and(|e| e.is_html(name));
    let mut children: Vec<NodeId> = d.children(n).collect();
    // Lo que `<select>` y un `<details>` cerrado no pintan, aunque tenga estilo.
    if is("select") {
        children.retain(|c| child_is(*c, "option") || child_is(*c, "optgroup"));
    } else if is("optgroup") {
        children.retain(|c| child_is(*c, "option"));
    } else if is("details") && e.is_some_and(|e| e.attr("open").is_none()) {
        let summary = children.iter().copied().find(|c| child_is(*c, "summary"));
        children = summary.into_iter().collect();
    }
    let index = parents.len();
    parents.push(Parent { style, items });
    stack.extend(children.into_iter().rev().map(|c| Work::Node(c, index)));
}

fn visit(cx: &Cx, n: NodeId, parent: usize, text: &mut Text, parents: &mut Vec<Parent>, stack: &mut Vec<Work>) {
    let element = match cx.doc().get(n).map(|x| &x.data) {
        Some(NodeData::Element(_)) => true,
        Some(NodeData::Text(t)) => {
            let st = &parents[parent].style;
            // Un hijo de un anfitrion de sombra sin `<slot>` no se pinta.
            if st.inherited.visibility == Visibility::Visible && cx.doc().flat_parent(n).is_some() {
                text.text(t, st);
            }
            false
        }
        _ => false,
    };
    let Some(style) = element.then(|| style_of(cx, n)).flatten() else { return };
    let display = style.layout.display;
    if display == Display::None || matches!(display, Display::TableColumn | Display::TableColumnGroup) {
        return;
    }
    let d = cx.doc();
    let Some(e) = d.element(n) else { return };
    let visible = style.inherited.visibility == Visibility::Visible;
    if e.is_html("br") {
        if visible {
            text.separator('\n');
        }
        return;
    }
    if display == Display::Contents {
        open(&d, n, style, parents, stack);
        return;
    }
    let out_of_flow = style.layout.float != Float::None || matches!(style.layout.position, Position::Absolute | Position::Fixed);
    let used = if out_of_flow || parents[parent].items { display.blockified() } else { display };
    let internal = matches!(used, Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup | Display::TableCell);
    let block = !used.is_inline_level() && !internal;
    let html = e.namespace == Namespace::Html;
    let replaced = html
        && (matches!(&*e.name.as_str(), "img" | "input" | "textarea" | "canvas" | "video" | "audio" | "iframe" | "embed" | "meter" | "progress")
            || (e.name == "object" && e.attr("data").is_some()));
    // El `<text>` de SVG es un bloque.
    let block = block || (e.namespace == Namespace::Svg && e.name == "text");
    let breaks = match () {
        () if !visible => 0,
        () if e.is_html("p") => 2,
        () => u8::from(block),
    };
    if breaks > 0 {
        text.block(breaks);
    }
    let atomic = !block && (replaced || used.is_inline_level() && used != Display::Inline && !matches!(used, Display::Ruby | Display::RubyText));
    if atomic && visible {
        text.atomic();
    }
    if used == Display::TableCell {
        (text.space, text.open) = (false, false);
    }
    let separator = match used {
        Display::TableCell if visible && next_boxed(cx, &d, n, Display::TableCell) => Some('\t'),
        Display::TableRow if visible && has_next_row(cx, &d, n) => Some('\n'),
        _ => None,
    };
    stack.push(Work::Close { breaks, separator, atomic: atomic && !replaced && visible });
    if !replaced {
        // Dentro de una caja en linea con formato propio, los espacios del principio sobran.
        if atomic {
            text.open = false;
        }
        open(&d, n, style, parents, stack);
    }
}

/// Queda algun hermano siguiente con esa caja.
fn next_boxed(cx: &Cx, d: &Document, n: NodeId, display: Display) -> bool {
    let mut at = d.get(n).and_then(|x| x.next_sibling());
    while let Some(s) = at {
        if d.element(s).is_some() && style_of(cx, s).is_some_and(|st| st.layout.display == display) {
            return true;
        }
        at = d.get(s).and_then(|x| x.next_sibling());
    }
    false
}

/// Queda otra fila en la tabla: en el mismo grupo o en los siguientes.
fn has_next_row(cx: &Cx, d: &Document, row: NodeId) -> bool {
    if next_boxed(cx, d, row, Display::TableRow) {
        return true;
    }
    let Some(mut group) = d.get(row).and_then(|x| x.parent()) else { return false };
    let grouped = |st: &ComputedStyle| matches!(st.layout.display, Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup);
    if !style_of(cx, group).is_some_and(|st| grouped(&st)) {
        return false;
    }
    while let Some(s) = d.get(group).and_then(|x| x.next_sibling()) {
        group = s;
        if d.element(s).is_none() {
            continue;
        }
        let Some(st) = style_of(cx, s) else { continue };
        if st.layout.display == Display::TableRow {
            return true;
        }
        if grouped(&st) && d.children(s).any(|r| d.element(r).is_some() && style_of(cx, r).is_some_and(|x| x.layout.display == Display::TableRow)) {
            return true;
        }
    }
    false
}
