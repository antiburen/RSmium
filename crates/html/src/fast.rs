//! Camino rapido del analisis de fragmentos (`innerHTML`) para el marcado que no pide ninguna
//! correccion del arbol: etiquetas corrientes en minusculas, bien cerradas, con atributos entre
//! comillas y texto sin `&`.
//!
//! Primero se comprueba la cadena entera sin tocar el documento; ante cualquier otra cosa se
//! devuelve `None` y analiza el parser de siempre desde el principio.
//!
//! Admite: los contextos de [`context_allowed`]; las etiquetas de [`kind`]; atributos con o sin
//! valor, este entre comillas y sin repetir. No admite: entidades, CR, NUL, comentarios,
//! mayusculas, etiquetas sin cerrar, el atributo `is`, ni nada que el constructor del arbol
//! cierre, mueva o reconstruya por su cuenta (tablas, `<form>`, `<select>`, `<pre>`, SVG,
//! MathML, scripts...).

use rsm_dom::{Atom, Attribute, Document, Element, Namespace, NodeData, NodeId};

/// Elementos abiertos y atributos por etiqueta a partir de los que decide el parser de siempre.
const MAX_OPEN: usize = 64;
const MAX_ATTRS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Se coloca donde este sin cerrar nada.
    Phrasing,
    Anchor,
    Button,
    /// Cierra un `<p>` abierto.
    Block,
    Paragraph,
    Heading,
    List,
    DescriptionList,
    Item,
    DescriptionItem,
    Void,
    /// Sin contenido y cierra un `<p>` abierto.
    VoidBlock,
}

fn kind(name: &str) -> Option<Kind> {
    Some(match name {
        "span" | "b" | "i" | "u" | "s" | "em" | "strong" | "small" | "big" | "code" | "tt" | "font" | "strike" | "abbr" | "acronym" | "cite" | "kbd"
        | "samp" | "var" | "sub" | "sup" | "mark" | "time" | "q" | "dfn" | "bdi" | "bdo" | "data" | "output" | "del" | "ins" | "label" | "legend" => {
            Kind::Phrasing
        }
        "a" => Kind::Anchor,
        "button" => Kind::Button,
        "div" | "section" | "article" | "aside" | "header" | "footer" | "nav" | "main" | "figure" | "figcaption" | "blockquote" | "address" | "center"
        | "details" | "summary" | "dialog" | "fieldset" | "hgroup" | "menu" | "search" => Kind::Block,
        "p" => Kind::Paragraph,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Kind::Heading,
        "ul" | "ol" => Kind::List,
        "dl" => Kind::DescriptionList,
        "li" => Kind::Item,
        "dd" | "dt" => Kind::DescriptionItem,
        "br" | "img" | "wbr" | "input" => Kind::Void,
        "hr" => Kind::VoidBlock,
        // Un elemento personalizado es para el arbol una etiqueta cualquiera.
        _ if name.contains('-') && name != "annotation-xml" => Kind::Phrasing,
        _ => return None,
    })
}

/// Contextos en los que el contenido se analiza como en el cuerpo del documento, desde el
/// estado de datos.
fn context_allowed(doc: &Document, context: NodeId) -> bool {
    let Some(e) = doc.element(context) else { return false };
    if e.namespace != Namespace::Html {
        return false;
    }
    let name = e.name.as_str();
    matches!(&*name, "body" | "td" | "th" | "template" | "form" | "option") || kind(&name).is_some_and(|k| !matches!(k, Kind::Void | Kind::VoidBlock))
}

enum Event<'a> {
    /// Etiqueta de apertura; sus atributos son los siguientes `attrs` de la lista.
    Open {
        name: &'a str,
        attrs: usize,
        void: bool,
    },
    Text(&'a str),
    Close,
}

struct Scan<'a> {
    html: &'a str,
    at: usize,
    events: Vec<Event<'a>>,
    attrs: Vec<(&'a str, &'a str)>,
    open: Vec<(&'a str, Kind)>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0C)
}

/// Texto que el tokenizador entregaria tal cual.
fn plain(s: &str) -> bool {
    !s.bytes().any(|b| matches!(b, b'&' | b'\r' | 0))
}

impl<'a> Scan<'a> {
    fn byte(&self) -> Option<u8> {
        self.html.as_bytes().get(self.at).copied()
    }

    fn skip_spaces(&mut self) -> bool {
        let from = self.at;
        while self.byte().is_some_and(is_space) {
            self.at += 1;
        }
        self.at > from
    }

    fn eat(&mut self, b: u8) -> bool {
        let found = self.byte() == Some(b);
        self.at += usize::from(found);
        found
    }

    /// Consume desde un byte que `first` acepte mientras `rest` acepte.
    fn name(&mut self, first: impl Fn(u8) -> bool, rest: impl Fn(u8) -> bool) -> Option<&'a str> {
        let from = self.at;
        if !self.byte().is_some_and(first) {
            return None;
        }
        self.at += 1;
        while self.byte().is_some_and(&rest) {
            self.at += 1;
        }
        Some(&self.html[from..self.at])
    }

    fn tag_name(&mut self) -> Option<&'a str> {
        self.name(|b| b.is_ascii_lowercase(), |b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }

    fn end_tag(&mut self) -> Option<()> {
        let name = self.tag_name()?;
        self.skip_spaces();
        if !self.eat(b'>') || self.open.pop()?.0 != name {
            return None;
        }
        self.events.push(Event::Close);
        Some(())
    }

    /// Si al abrir `k` el constructor del arbol no cierra antes nada.
    fn closes_nothing(&self, k: Kind) -> bool {
        let is_open = |k: Kind| self.open.iter().any(|&(_, o)| o == k);
        // Un elemento de lista solo cierra otro que no tenga una lista por medio.
        let nested = |item: Kind, list: Kind| self.open.iter().rev().find(|&&(_, o)| o == item || o == list).is_some_and(|&(_, o)| o == item);
        match k {
            Kind::Phrasing | Kind::Void => true,
            Kind::Anchor | Kind::Button => !is_open(k),
            Kind::Block | Kind::Paragraph | Kind::List | Kind::DescriptionList | Kind::VoidBlock => !is_open(Kind::Paragraph),
            Kind::Heading => !is_open(Kind::Paragraph) && self.open.last().is_none_or(|&(_, o)| o != Kind::Heading),
            Kind::Item => !is_open(Kind::Paragraph) && !nested(Kind::Item, Kind::List),
            Kind::DescriptionItem => !is_open(Kind::Paragraph) && !nested(Kind::DescriptionItem, Kind::DescriptionList),
        }
    }

    fn start_tag(&mut self) -> Option<()> {
        let name = self.tag_name()?;
        let k = kind(name)?;
        if !self.closes_nothing(k) || self.open.len() >= MAX_OPEN {
            return None;
        }
        let void = matches!(k, Kind::Void | Kind::VoidBlock);
        let first = self.attrs.len();
        loop {
            let spaced = self.skip_spaces();
            if self.eat(b'>') {
                break;
            }
            if self.eat(b'/') {
                // `/>` solo cierra lo que no tiene contenido; en lo demas se ignora.
                if !void || !self.eat(b'>') {
                    return None;
                }
                break;
            }
            if !spaced {
                return None;
            }
            let attr = self.name(
                |b| b.is_ascii_lowercase() || b == b'_' || b == b':',
                |b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b':'),
            )?;
            // `is` pide un elemento integrado personalizado: se deja al parser completo.
            if attr == "is" || self.attrs.len() - first >= MAX_ATTRS || self.attrs[first..].iter().any(|&(a, _)| a == attr) {
                return None;
            }
            let after_name = self.at;
            self.skip_spaces();
            let value = if self.eat(b'=') {
                self.skip_spaces();
                let quote = self.byte().filter(|&q| q == b'"' || q == b'\'')?;
                self.at += 1;
                let len = self.html.as_bytes()[self.at..].iter().position(|&b| b == quote)?;
                let value = &self.html[self.at..self.at + len];
                self.at += len + 1;
                if !plain(value) {
                    return None;
                }
                value
            } else {
                // Los espacios saltados separan del siguiente atributo.
                self.at = after_name;
                ""
            };
            self.attrs.push((attr, value));
        }
        self.events.push(Event::Open { name, attrs: self.attrs.len() - first, void });
        if !void {
            self.open.push((name, k));
        }
        Some(())
    }

    fn run(&mut self) -> Option<()> {
        while let Some(b) = self.byte() {
            if b == b'<' {
                self.at += 1;
                if self.eat(b'/') {
                    self.end_tag()?;
                } else {
                    self.start_tag()?;
                }
            } else {
                let rest = &self.html[self.at..];
                let text = &rest[..rest.find('<').unwrap_or(rest.len())];
                if !plain(text) {
                    return None;
                }
                self.at += text.len();
                self.events.push(Event::Text(text));
            }
        }
        self.open.is_empty().then_some(())
    }
}

/// El fragmento de `html` en `context`, si esta entero dentro de lo admitido. Con `None` el
/// documento queda como estaba.
pub(crate) fn fragment(doc: &mut Document, context: NodeId, html: &str) -> Option<NodeId> {
    if !context_allowed(doc, context) {
        return None;
    }
    let mut scan = Scan { html, at: 0, events: Vec::new(), attrs: Vec::new(), open: Vec::new() };
    scan.run()?;
    crate::work::add(html.len());
    let fragment = doc.create(NodeData::DocumentFragment);
    let mut parents = vec![fragment];
    let mut attrs = scan.attrs.iter();
    for event in &scan.events {
        let parent = *parents.last()?;
        match *event {
            Event::Open { name, attrs: n, void } => {
                let mut el = Element::new(Namespace::Html, name);
                el.attributes.reserve(n);
                for &(name, value) in attrs.by_ref().take(n) {
                    el.attributes.push(Attribute { namespace: None, prefix: None, name: Atom::new(name), value: value.into() });
                }
                let id = doc.create(NodeData::Element(el));
                // Un nodo recien creado cabe en cualquier elemento.
                let _ = doc.append(parent, id);
                if !void {
                    parents.push(id);
                }
            }
            Event::Text(text) => {
                let id = doc.create_text(text);
                let _ = doc.append(parent, id);
            }
            Event::Close => {
                parents.pop();
            }
        }
    }
    Some(fragment)
}

#[cfg(test)]
mod tests;
