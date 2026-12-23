//! Contadores, comillas y numeracion de listas.

use crate::limits::MAX_GENERATED;
use crate::tree::{Kind, NONE, Part, Tree, flag};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::{Document, NodeId};
use std::collections::HashMap;
use std::rc::Rc;

enum What {
    Item(ContentItem),
    Marker(ListStyleType),
}

/// Textos cuyo valor depende de lo que hay antes en el documento.
#[derive(Default)]
pub(crate) struct Generated {
    by_node: HashMap<NodeId, Vec<(u32, What)>>,
    owner: HashMap<u32, NodeId>,
}

impl Generated {
    pub fn add(&mut self, node: NodeId, b: u32, item: ContentItem) {
        self.by_node.entry(node).or_default().push((b, What::Item(item)));
        self.owner.insert(b, node);
    }

    pub fn add_marker(&mut self, node: NodeId, b: u32, style: ListStyleType) {
        self.by_node.entry(node).or_default().push((b, What::Marker(style)));
        self.owner.insert(b, node);
    }

    pub fn forget(&mut self, b: u32) {
        if let Some(n) = self.owner.remove(&b)
            && let Some(v) = self.by_node.get_mut(&n)
        {
            v.retain(|e| e.0 != b);
            if v.is_empty() {
                self.by_node.remove(&n);
            }
        }
    }

    /// Recorre el documento y actualiza los textos. Devuelve las cajas que cambiaron.
    pub fn resolve(tree: &mut Tree, doc: &Document) -> Vec<u32> {
        let Some(top) = doc.document_element() else {
            return Vec::new();
        };
        if tree.generated.by_node.is_empty() {
            return Vec::new();
        }
        let mut s = Scopes { quotes: auto_quotes(tree.lang.as_deref()), ..Scopes::default() };
        let mut texts: Vec<(u32, String)> = Vec::new();
        // (nodo, siguiente hijo, estilo)
        type Level = (NodeId, Option<NodeId>, Rc<ComputedStyle>);
        let mut stack: Vec<Level> = Vec::new();
        let mut next = Some(top);
        loop {
            if let Some(n) = next {
                let style = tree.element_style(n).cloned();
                if let Some(style) = style.filter(|s| s.layout.display != Display::None) {
                    s.element(doc, n, &style, stack.len() as u32);
                    let d = stack.len() as u32;
                    if crate::engine::containment(&style).any(Contain::STYLE) {
                        s.sealed.push((d, s.depth));
                    }
                    s.pseudo(tree, n, Part::Marker, d + 1, &mut texts);
                    s.pseudo(tree, n, Part::Before, d + 1, &mut texts);
                    // Lo que hay dentro de un elemento sin cajas hijas no cuenta.
                    let leaf = tree.box_of(n).is_some_and(|b| matches!(tree.b(b).kind, Kind::Replaced | Kind::Br | Kind::Wbr));
                    let kid = doc.get(n).and_then(|x| x.first_child()).filter(|_| !leaf);
                    stack.push((n, kid, style));
                }
            }
            let Some(level) = stack.last_mut() else { break };
            match level.1 {
                Some(c) => {
                    level.1 = doc.get(c).and_then(|x| x.next_sibling());
                    next = Some(c);
                }
                None => {
                    let n = level.0;
                    stack.pop();
                    let d = stack.len() as u32;
                    s.pseudo(tree, n, Part::After, d + 1, &mut texts);
                    if let Some(&(edge, quotes)) = s.sealed.last()
                        && edge == d
                    {
                        s.sealed.pop();
                        s.depth = quotes;
                    }
                    s.leave(d);
                    next = None;
                }
            }
        }
        let mut changed = Vec::new();
        for (b, t) in texts {
            if tree.b(b).text.as_deref() != Some(&*t) {
                tree.bm(b).text = Some(t.into());
                changed.push(b);
            }
        }
        changed
    }
}

#[derive(Default)]
struct Scopes {
    /// Por nombre, pila de (valor, profundidad del elemento que lo creo).
    counters: HashMap<Rc<str>, Vec<(i32, u32)>>,
    depth: usize,
    quotes: Vec<(Rc<str>, Rc<str>)>,
    /// Elementos abiertos con contencion de estilo: su profundidad y la de comillas al entrar.
    sealed: Vec<(u32, usize)>,
}

impl Scopes {
    fn reset(&mut self, name: &Rc<str>, value: i32, level: u32) {
        let v = self.counters.entry(name.clone()).or_default();
        match v.last_mut() {
            Some(top) if top.1 == level => top.0 = value,
            _ => v.push((value, level)),
        }
    }

    fn current(&mut self, name: &Rc<str>, level: u32) -> &mut i32 {
        let v = self.counters.entry(name.clone()).or_default();
        if v.is_empty() {
            v.push((0, level));
        }
        let i = v.len() - 1;
        &mut v[i].0
    }

    fn leave(&mut self, level: u32) {
        for v in self.counters.values_mut() {
            while v.last().is_some_and(|t| t.1 > level) {
                v.pop();
            }
        }
    }

    fn apply(&mut self, st: &ComputedStyle, level: u32) {
        let m = &st.misc;
        for c in m.counter_reset.iter() {
            self.reset(&c.name.0, c.value, level);
        }
        for c in m.counter_increment.iter() {
            let v = self.changeable(&c.name.0, level);
            *v = v.saturating_add(c.value);
        }
        for c in m.counter_set.iter() {
            *self.changeable(&c.name.0, level) = c.value;
        }
    }

    /// El contador que cambia un elemento de profundidad `level`: dentro de un elemento con
    /// contencion de estilo no se toca el de fuera, se crea otro.
    fn changeable(&mut self, name: &Rc<str>, level: u32) -> &mut i32 {
        if let Some(&(edge, _)) = self.sealed.last()
            && level > edge
            && self.counters.get(name).and_then(|v| v.last()).is_some_and(|t| t.1 <= edge)
        {
            self.reset(name, 0, level);
        }
        self.current(name, level)
    }

    fn element(&mut self, doc: &Document, n: NodeId, st: &ComputedStyle, level: u32) {
        let Some(e) = doc.element(n) else { return };
        let int = |a: &str| e.attr(a).and_then(|v| v.trim().parse::<i32>().ok());
        self.apply(st, level);
        let item: Rc<str> = "list-item".into();
        if e.is_html("ol") {
            let reversed = e.attr("reversed").is_some();
            let start = int("start").unwrap_or_else(|| {
                if !reversed {
                    return 1;
                }
                let li = |c: &NodeId| doc.element(*c).is_some_and(|e| e.is_html("li"));
                doc.children(n).filter(li).count().min(i32::MAX as usize) as i32
            });
            let before = if reversed { start.saturating_add(1) } else { start.saturating_sub(1) };
            self.reset(&item, before, level);
        }
        if st.layout.display == Display::ListItem {
            let explicit = st.misc.counter_increment.iter().any(|c| *c.name.0 == *item);
            let parent = doc.get(n).and_then(|x| x.parent()).and_then(|p| doc.element(p));
            let reversed = parent.is_some_and(|p| p.is_html("ol") && p.attr("reversed").is_some());
            let v = self.current(&item, level);
            if !explicit {
                *v = if reversed { v.saturating_sub(1) } else { v.saturating_add(1) };
            }
            if let Some(x) = int("value").filter(|_| e.is_html("li")) {
                *v = x;
            }
        }
    }

    fn pseudo(&mut self, tree: &Tree, n: NodeId, part: Part, level: u32, out: &mut Vec<(u32, String)>) {
        if let Some(b) = tree.box_of(n) {
            let x = tree.b(b);
            let found = if part == Part::After { x.raw.last() } else { x.raw.iter().take(2).find(|&&c| tree.b(c).part == part) };
            if let Some(&c) = found
                && !x.is(flag::SPILLED)
                && tree.b(c).part == part
            {
                self.apply(&tree.b(c).style, level);
            }
        }
        let Some(list) = tree.generated.by_node.get(&n) else {
            return;
        };
        for (b, what) in list {
            let up = tree.b(*b).parent;
            if up == NONE || tree.b(up).part != part {
                continue;
            }
            let style = &tree.b(*b).style;
            let mut text = match what {
                What::Marker(t) => {
                    let v = *self.current(&"list-item".into(), level);
                    marker_text(t, v)
                }
                What::Item(i) => self.item(i, &style.inherited.quotes, level),
            };
            if text.len() > MAX_GENERATED {
                let mut n = MAX_GENERATED;
                while !text.is_char_boundary(n) {
                    n -= 1;
                }
                text.truncate(n);
            }
            out.push((*b, text));
        }
    }

    fn item(&mut self, item: &ContentItem, quotes: &Quotes, level: u32) -> String {
        match item {
            ContentItem::Counter { name, style } => {
                let v = *self.current(&name.0, level);
                counter_text(style, v)
            }
            ContentItem::Counters { name, separator, style } => {
                self.current(&name.0, level);
                let all = self.counters.get(&name.0).map(|v| &v[..]).unwrap_or(&[]);
                let mut s = String::new();
                for (i, c) in all.iter().enumerate() {
                    if s.len() > MAX_GENERATED {
                        break;
                    }
                    if i > 0 {
                        s.push_str(separator);
                    }
                    s.push_str(&counter_text(style, c.0));
                }
                s
            }
            ContentItem::OpenQuote => {
                let s = self.quote(quotes, self.depth, true);
                self.depth += 1;
                s
            }
            ContentItem::CloseQuote => {
                self.depth = self.depth.saturating_sub(1);
                self.quote(quotes, self.depth, false)
            }
            ContentItem::NoOpenQuote => {
                self.depth += 1;
                String::new()
            }
            ContentItem::NoCloseQuote => {
                self.depth = self.depth.saturating_sub(1);
                String::new()
            }
            _ => String::new(),
        }
    }

    fn quote(&self, q: &Quotes, depth: usize, open: bool) -> String {
        let pairs = match q {
            Quotes::None => return String::new(),
            Quotes::Auto => &self.quotes[..],
            Quotes::Pairs(p) => p,
        };
        let Some(p) = pairs.get(depth.min(pairs.len().saturating_sub(1))) else {
            return String::new();
        };
        if open { p.0.to_string() } else { p.1.to_string() }
    }
}

fn auto_quotes(lang: Option<&str>) -> Vec<(Rc<str>, Rc<str>)> {
    let primary = lang.unwrap_or("").split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    let p: [(&str, &str); 2] = match &*primary {
        "es" | "it" | "pt" | "ca" | "el" => [("«", "»"), ("“", "”")],
        "fr" => [("«", "»"), ("«", "»")],
        "de" | "cs" | "sk" | "bg" | "sl" => [("„", "“"), ("‚", "‘")],
        "ru" | "uk" => [("«", "»"), ("„", "“")],
        "pl" | "hu" | "ro" => [("„", "”"), ("«", "»")],
        "ja" | "zh" => [("「", "」"), ("『", "』")],
        "sv" | "fi" => [("”", "”"), ("’", "’")],
        _ => [("“", "”"), ("‘", "’")],
    };
    p.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
}

/// Numeracion alfabetica biyectiva: 1 = a, 26 = z, 27 = aa.
fn alphabetic(mut v: i32, digits: &[char]) -> Option<String> {
    if v < 1 {
        return None;
    }
    let n = digits.len() as i32;
    let mut s = Vec::new();
    while v > 0 {
        v -= 1;
        s.push(digits[(v % n) as usize]);
        v /= n;
    }
    Some(s.into_iter().rev().collect())
}

fn roman(mut v: i32) -> Option<String> {
    if !(1..=3999).contains(&v) {
        return None;
    }
    const T: [(i32, &str); 13] =
        [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut s = String::new();
    for (n, t) in T {
        while v >= n {
            s.push_str(t);
            v -= n;
        }
    }
    Some(s)
}

/// Digitos decimales de otra escritura, a partir de su cero.
fn digits(v: i32, zero: u32) -> String {
    v.to_string().chars().map(|c| c.to_digit(10).and_then(|d| char::from_u32(zero + d)).unwrap_or(c)).collect()
}

pub(crate) fn counter_text(style: &ListStyleType, v: i32) -> String {
    let name = match style {
        ListStyleType::None => return String::new(),
        ListStyleType::Text(t) => return t.to_string(),
        ListStyleType::Named(n) => &*n.0,
    };
    let latin = |base: char| {
        let d: Vec<char> = (0..26u8).map(|i| (base as u8 + i) as char).collect();
        alphabetic(v, &d)
    };
    let s = match name {
        "disc" => Some("•".into()),
        "circle" => Some("◦".into()),
        "square" => Some("▪".into()),
        "disclosure-open" => Some("▾".into()),
        "disclosure-closed" => Some("▸".into()),
        "decimal-leading-zero" => Some(if v < 0 { format!("-{:02}", v.unsigned_abs()) } else { format!("{v:02}") }),
        "lower-alpha" | "lower-latin" => latin('a'),
        "upper-alpha" | "upper-latin" => latin('A'),
        "lower-roman" => roman(v),
        "upper-roman" => roman(v).map(|s| s.to_uppercase()),
        "lower-greek" => {
            let d: Vec<char> = "αβγδεζηθικλμνξοπρστυφχψω".chars().collect();
            alphabetic(v, &d)
        }
        "arabic-indic" => Some(digits(v, 0x660)),
        "persian" => Some(digits(v, 0x6F0)),
        "devanagari" => Some(digits(v, 0x966)),
        "bengali" => Some(digits(v, 0x9E6)),
        "thai" => Some(digits(v, 0xE50)),
        _ => None,
    };
    s.unwrap_or_else(|| v.to_string())
}

fn marker_text(style: &ListStyleType, v: i32) -> String {
    let t = counter_text(style, v);
    match style {
        ListStyleType::None | ListStyleType::Text(_) => t,
        ListStyleType::Named(n) if n.0.starts_with("disclosure-") => t + " ",
        ListStyleType::Named(_) => t + ". ",
    }
}
