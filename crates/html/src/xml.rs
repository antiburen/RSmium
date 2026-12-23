//! Analizador XML: documentos `.svg` sueltos, `DOMParser` e `innerHTML` en documentos XML.
//!
//! Estricto como el de los navegadores: al primer error se para, y lo leido hasta ahi se queda.
//! De la DTD solo se leen las entidades internas; nada de fuera se carga. Avanza de un nodo en
//! un nodo, para que cada script se ejecute viendo solo lo que tiene delante.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rsm_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId};

use crate::encoding::{Decoder, Encoding, sniff_bom};
use crate::parser::{INSERTION_BATCH, ParseEvent};
use crate::tree_builder::{Insertion, Notification, TreeBuilder};

/// Profundidad maxima de elementos abiertos.
pub const MAX_XML_DEPTH: usize = 512;
/// Declaraciones de espacios de nombres en vigor a la vez: cada nombre se busca entre ellas.
const MAX_NAMESPACES: usize = 1024;
/// Texto que pueden producir las entidades de la DTD en todo el documento, y lo que pueden
/// anidarse: sin tope, unas pocas lineas se expanden a gigas.
const MAX_ENTITY_BYTES: usize = 4 << 20;
const MAX_ENTITY_DEPTH: u32 = 8;

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

/// Lo que de un elemento no cabe en el arbol: el espacio de nombres que no es de HTML, SVG ni
/// MathML (`""`, ninguno) y el prefijo.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct XmlExtra {
    pub node: NodeId,
    pub namespace: Option<Rc<str>>,
    pub prefix: Option<Rc<str>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct XmlError {
    pub line: usize,
    pub column: usize,
    pub message: &'static str,
}

/// Lo ultimo que hizo [`XmlParser::step`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum XmlStep {
    /// Elemento recien insertado, aun sin hijos.
    Open(NodeId),
    /// Elemento completo.
    Close(NodeId),
    /// Texto, comentario, instruccion o DOCTYPE insertados.
    Node(NodeId),
}

type Fail<T> = Result<T, &'static str>;

struct Open {
    node: NodeId,
    name: String,
    /// Declaraciones que habia antes de este elemento.
    namespaces: usize,
}

pub struct XmlParser {
    src: String,
    pos: usize,
    /// Donde cuelga lo de primer nivel.
    parent: NodeId,
    /// Un documento tiene un solo elemento raiz y no admite texto fuera; un fragmento, si.
    document: bool,
    stack: Vec<Open>,
    namespaces: Vec<(String, Rc<str>)>,
    seen_root: bool,
    /// Elemento vacio (`<a/>`) que falta dar por cerrado.
    closing: Option<NodeId>,
    entities: HashMap<String, String>,
    budget: usize,
    extras: Vec<XmlExtra>,
}

impl XmlParser {
    /// Analiza un documento entero en la raiz `parent`, sin hijos.
    pub fn document(src: &str, parent: NodeId) -> Self {
        Self::new(src, parent, true, &[])
    }

    /// Un fragmento, con los espacios de nombres que hereda: (prefijo, URI).
    pub fn fragment(src: &str, parent: NodeId, inherited: &[(&str, &str)]) -> Self {
        Self::new(src, parent, false, inherited)
    }

    fn new(src: &str, parent: NodeId, document: bool, inherited: &[(&str, &str)]) -> Self {
        // Los finales de linea se normalizan antes de analizar.
        let src = if src.contains('\r') { src.replace("\r\n", "\n").replace('\r', "\n") } else { src.to_string() };
        Self {
            src,
            pos: 0,
            parent,
            document,
            stack: Vec::new(),
            namespaces: inherited.iter().map(|(p, u)| (p.to_string(), Rc::from(*u))).collect(),
            seen_root: false,
            closing: None,
            entities: HashMap::new(),
            budget: MAX_ENTITY_BYTES,
            extras: Vec::new(),
        }
    }

    /// Lo que no cabe en el arbol de los elementos creados desde la ultima llamada.
    pub fn take_extras(&mut self) -> Vec<XmlExtra> {
        std::mem::take(&mut self.extras)
    }

    /// Avanza hasta el siguiente nodo. `None` al acabar.
    pub fn step(&mut self, doc: &mut Document) -> Result<Option<XmlStep>, XmlError> {
        match self.next(doc) {
            Ok(s) => Ok(s),
            Err(message) => {
                let read = &self.src[..self.pos];
                let line = read.bytes().filter(|&b| b == b'\n').count() + 1;
                let column = read.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
                Err(XmlError { line, column, message })
            }
        }
    }

    fn current(&self) -> NodeId {
        self.stack.last().map_or(self.parent, |o| o.node)
    }

    fn append(&mut self, doc: &mut Document, data: NodeData) -> Fail<NodeId> {
        let n = doc.create(data);
        doc.append(self.current(), n).map_err(|_| "the node cannot be inserted here")?;
        Ok(n)
    }

    fn next(&mut self, doc: &mut Document) -> Fail<Option<XmlStep>> {
        if let Some(n) = self.closing.take() {
            return Ok(Some(XmlStep::Close(n)));
        }
        loop {
            let at = self.pos;
            let s = &self.src[at..];
            if s.is_empty() {
                if !self.stack.is_empty() || (self.document && !self.seen_root) {
                    return Err("premature end of data");
                }
                return Ok(None);
            }
            let top = self.document && self.stack.is_empty();
            if let Some(rest) = s.strip_prefix("<!--") {
                let end = rest.find("-->").ok_or("comment not terminated")?;
                let data = NodeData::Comment(rest[..end].to_string());
                self.pos = at + 4 + end + 3;
                return self.append(doc, data).map(|n| Some(XmlStep::Node(n)));
            }
            if let Some(rest) = s.strip_prefix("<![CDATA[") {
                if top {
                    return Err("CDATA section outside the root element");
                }
                let end = rest.find("]]>").ok_or("CDATA section not terminated")?;
                let data = NodeData::Text(rest[..end].to_string());
                self.pos = at + 9 + end + 3;
                return self.append(doc, data).map(|n| Some(XmlStep::Node(n)));
            }
            if let Some(rest) = s.strip_prefix("<!DOCTYPE") {
                if !top || self.seen_root {
                    return Err("misplaced DOCTYPE");
                }
                let (used, data) = doctype(rest, &mut self.entities)?;
                self.pos = at + 9 + used;
                return self.append(doc, data).map(|n| Some(XmlStep::Node(n)));
            }
            if let Some(rest) = s.strip_prefix("<?") {
                let end = rest.find("?>").ok_or("processing instruction not terminated")?;
                let body = &rest[..end];
                let target = &body[..name_end(body)];
                let data = NodeData::ProcessingInstruction { target: target.into(), data: body[target.len()..].trim_start().into() };
                let declaration = target.eq_ignore_ascii_case("xml");
                self.pos = at + 2 + end + 2;
                if declaration {
                    continue;
                }
                return self.append(doc, data).map(|n| Some(XmlStep::Node(n)));
            }
            if let Some(rest) = s.strip_prefix("</") {
                let end = rest.find('>').ok_or("end tag not terminated")?;
                let open = self.stack.last().ok_or("unexpected end tag")?;
                if open.name != rest[..end].trim_end() {
                    return Err("opening and ending tag mismatch");
                }
                let open = self.stack.pop().ok_or("unexpected end tag")?;
                self.namespaces.truncate(open.namespaces);
                self.pos = at + 2 + end + 1;
                return Ok(Some(XmlStep::Close(open.node)));
            }
            if s.starts_with('<') {
                return self.start_tag(doc).map(|n| Some(XmlStep::Open(n)));
            }
            let end = s.find('<').unwrap_or(s.len());
            if top {
                if !s[..end].trim().is_empty() {
                    return Err("text outside the root element");
                }
                self.pos = at + end;
                continue;
            }
            let mut text = String::new();
            decode(&self.entities, &mut self.budget, &s[..end], 0, &mut text)?;
            self.pos = at + end;
            return self.append(doc, NodeData::Text(text)).map(|n| Some(XmlStep::Node(n)));
        }
    }

    /// `<nombre atributos>` en `pos`.
    fn start_tag(&mut self, doc: &mut Document) -> Fail<NodeId> {
        if self.stack.len() >= MAX_XML_DEPTH {
            return Err("excessive depth");
        }
        if self.document && self.stack.is_empty() && self.seen_root {
            return Err("extra content at the end of the document");
        }
        let at = self.pos;
        let rest = &self.src[at + 1..];
        let qname = &rest[..name_end(rest)];
        if !is_name(qname) {
            return Err("invalid element name");
        }
        let mut r = &rest[qname.len()..];
        let mut attrs: Vec<(&str, String)> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let self_close = loop {
            let spaced = r.starts_with(char::is_whitespace);
            r = r.trim_start();
            if let Some(x) = r.strip_prefix("/>") {
                r = x;
                break true;
            }
            if let Some(x) = r.strip_prefix('>') {
                r = x;
                break false;
            }
            let name = &r[..name_end(r)];
            if !spaced || !is_name(name) {
                return Err("malformed start tag");
            }
            let x = r[name.len()..].trim_start().strip_prefix('=').ok_or("attribute without a value")?.trim_start();
            let quote = x.chars().next().filter(|q| matches!(q, '"' | '\'')).ok_or("attribute value not quoted")?;
            let close = x[1..].find(quote).ok_or("attribute value not terminated")?;
            let raw = &x[1..1 + close];
            if raw.contains('<') {
                return Err("'<' in an attribute value");
            }
            if !seen.insert(name) {
                return Err("attribute redefined");
            }
            // Los blancos escritos tal cual valen un espacio; los de `&#10;` se conservan.
            let spaces;
            let raw = if raw.contains(['\t', '\n']) {
                spaces = raw.replace(['\t', '\n'], " ");
                &spaces
            } else {
                raw
            };
            let mut value = String::new();
            decode(&self.entities, &mut self.budget, raw, 0, &mut value)?;
            attrs.push((name, value));
            r = &x[close + 2..];
        };
        let end = self.src.len() - r.len();

        let namespaces = self.namespaces.len();
        for (k, v) in &attrs {
            let prefix = if *k == "xmlns" { Some("") } else { k.strip_prefix("xmlns:") };
            if let Some(p) = prefix {
                if self.namespaces.len() >= MAX_NAMESPACES {
                    return Err("too many namespace declarations");
                }
                self.namespaces.push((p.to_string(), Rc::from(v.as_str())));
            }
        }
        let (prefix, local) = match qname.split_once(':') {
            Some((p, l)) => (Some(p), l),
            None => (None, qname),
        };
        let uri = match prefix {
            Some(p) => Some(self.lookup(p).ok_or("undefined namespace prefix")?),
            None => self.lookup(""),
        };
        let (space, other) = match uri.as_deref() {
            Some(HTML_NS) => (Namespace::Html, None),
            Some(SVG_NS) => (Namespace::Svg, None),
            Some(MATHML_NS) => (Namespace::MathMl, None),
            _ => (Namespace::Other, Some(uri.clone().unwrap_or_else(|| Rc::from("")))),
        };
        let mut element = Element::new(space, local);
        for (k, v) in &attrs {
            let (ap, al) = match k.split_once(':') {
                Some((p, l)) => (Some(p), l),
                None => (None, *k),
            };
            let ans: Option<Rc<str>> = match ap {
                Some("xmlns") => Some(Rc::from(rsm_dom::XMLNS_NAMESPACE)),
                None if al == "xmlns" => Some(Rc::from(rsm_dom::XMLNS_NAMESPACE)),
                Some(p) => Some(self.lookup(p).ok_or("undefined namespace prefix")?),
                None => None,
            };
            element.attributes.push(Attribute {
                namespace: ans.as_deref().map(rsm_dom::Atom::new),
                prefix: ap.map(rsm_dom::Atom::new),
                name: rsm_dom::Atom::new(al),
                value: v.as_str().into(),
            });
        }
        let name = qname.to_string();
        let prefix: Option<Rc<str>> = prefix.map(Rc::from);
        let node = self.append(doc, NodeData::Element(element))?;
        if other.is_some() || prefix.is_some() {
            self.extras.push(XmlExtra { node, namespace: other, prefix });
        }
        self.pos = end;
        self.seen_root = true;
        if self_close {
            self.namespaces.truncate(namespaces);
            self.closing = Some(node);
        } else {
            self.stack.push(Open { node, name, namespaces });
        }
        Ok(node)
    }

    /// El URI que vale para `prefix`; `None`, ninguno.
    fn lookup(&self, prefix: &str) -> Option<Rc<str>> {
        if prefix == "xml" {
            return Some(Rc::from(rsm_dom::XML_NAMESPACE));
        }
        self.namespaces.iter().rev().find(|x| x.0 == prefix).map(|x| x.1.clone()).filter(|u| !u.is_empty())
    }
}

/// Lo que sigue a `<!DOCTYPE`: cuanto ocupa y su nodo. Apunta las entidades internas.
fn doctype(rest: &str, entities: &mut HashMap<String, String>) -> Fail<(usize, NodeData)> {
    let (mut depth, mut quote, mut comment_end) = (0u32, None, 0);
    let (mut subset, mut end) = (None, None);
    for (i, c) in rest.char_indices() {
        if i < comment_end {
            continue;
        }
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '<') if rest[i..].starts_with("<!--") => comment_end = i + rest[i..].find("-->").ok_or("comment not terminated")? + 3,
            (None, '[') => {
                if depth == 0 {
                    subset = Some((i, i + 1));
                }
                depth += 1;
            }
            (None, ']') => {
                depth = depth.checked_sub(1).ok_or("malformed DOCTYPE")?;
                if depth == 0 {
                    subset = subset.map(|(a, _)| (a, i));
                }
            }
            (None, '>') if depth == 0 => {
                end = Some(i);
                break;
            }
            _ => {}
        }
    }
    let end = end.ok_or("DOCTYPE not terminated")?;
    let head = rest[..subset.map_or(end, |(a, _)| a)].trim_start();
    let name = &head[..name_end(head)];
    let tail = head[name.len()..].trim_start();
    let (mut public_id, mut system_id) = (String::new(), String::new());
    if let Some(t) = tail.strip_prefix("PUBLIC") {
        if let Some((p, t)) = quoted(t.trim_start()) {
            public_id = p;
            system_id = quoted(t.trim_start()).map_or_else(String::new, |x| x.0);
        }
    } else if let Some(t) = tail.strip_prefix("SYSTEM") {
        system_id = quoted(t.trim_start()).map_or_else(String::new, |x| x.0);
    }
    if let Some((a, b)) = subset {
        declarations(&rest[a + 1..b.max(a + 1)], entities);
    }
    Ok((end + 1, NodeData::Doctype { name: name.into(), public_id: public_id.into(), system_id: system_id.into() }))
}

/// Las entidades generales internas del subconjunto de la DTD. Vale la primera de cada nombre.
fn declarations(mut s: &str, entities: &mut HashMap<String, String>) {
    while let Some(at) = s.find('<') {
        s = &s[at..];
        if let Some(rest) = s.strip_prefix("<!--") {
            s = rest.find("-->").map_or("", |e| &rest[e + 3..]);
        } else if let Some(rest) = s.strip_prefix("<!ENTITY") {
            let rest = rest.trim_start();
            let name = &rest[..name_end(rest)];
            if is_name(name)
                && let Some((value, _)) = quoted(rest[name.len()..].trim_start())
            {
                entities.entry(name.to_string()).or_insert(value);
            }
            s = rest;
        } else {
            s = &s[1..];
        }
    }
}

/// Una cadena entre comillas al principio de `s`, y lo que queda detras.
fn quoted(s: &str) -> Option<(String, &str)> {
    let q = s.chars().next().filter(|q| matches!(q, '"' | '\''))?;
    let end = s[1..].find(q)?;
    Some((s[1..1 + end].to_string(), &s[end + 2..]))
}

fn name_end(s: &str) -> usize {
    s.find(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '=' | '?' | '<' | '"' | '\'')).unwrap_or(s.len())
}

fn is_name(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | ':') || !c.is_ascii())
}

/// Sustituye las referencias a caracteres y entidades de `s`.
fn decode(entities: &HashMap<String, String>, budget: &mut usize, s: &str, depth: u32, out: &mut String) -> Fail<()> {
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').ok_or("entity reference without ';'")?;
        let name = &after[..end];
        match name {
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "amp" => out.push('&'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => match name.strip_prefix('#') {
                Some(code) => {
                    let code = match code.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => code.parse(),
                    };
                    let c = code.ok().and_then(char::from_u32).filter(|&c| c != '\0').ok_or("invalid character reference")?;
                    out.push(c);
                }
                None => {
                    let value = entities.get(name).ok_or("entity not defined")?;
                    // El marcado dentro de una entidad no se admite.
                    if depth >= MAX_ENTITY_DEPTH || value.contains('<') {
                        return Err("entity cannot be expanded");
                    }
                    *budget = budget.checked_sub(value.len() + 1).ok_or("entity expansion is too large")?;
                    decode(entities, budget, value, depth + 1, out)?;
                }
            },
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(())
}

/// Analiza `src` dentro de `parent` de una vez. Devuelve lo que no cabe en el arbol.
pub fn parse_xml_into(doc: &mut Document, mut parser: XmlParser) -> Result<Vec<XmlExtra>, XmlError> {
    while parser.step(doc)?.is_some() {}
    Ok(parser.take_extras())
}

/// Un documento XML dentro de [`crate::Parser`]: guarda los bytes hasta tenerlos todos y despues
/// avanza el analisis, con los avisos del parser de HTML.
pub(crate) struct XmlDocument {
    transport: Option<Encoding>,
    scripting: bool,
    bytes: Vec<u8>,
    finished: bool,
    encoding: Option<Encoding>,
    parser: Option<XmlParser>,
}

impl XmlDocument {
    pub(crate) fn new(transport: Option<Encoding>, scripting: bool) -> Self {
        Self { transport, scripting, bytes: Vec::new(), finished: false, encoding: None, parser: None }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if !self.finished {
            self.bytes.extend_from_slice(bytes);
        }
    }

    pub(crate) fn finish(&mut self) {
        self.finished = true;
    }

    pub(crate) fn encoding(&self) -> Option<Encoding> {
        self.encoding
    }

    pub(crate) fn take_extras(&mut self) -> Vec<XmlExtra> {
        self.parser.as_mut().map(|p| p.take_extras()).unwrap_or_default()
    }

    /// BOM, cabecera o declaracion `<?xml`; si no, UTF-8.
    fn decode(&mut self) -> String {
        let bytes = std::mem::take(&mut self.bytes);
        let (encoding, skip) =
            sniff_bom(&bytes).or_else(|| self.transport.map(|e| (e, 0))).or_else(|| declared(&bytes).map(|e| (e, 0))).unwrap_or((Encoding::Utf8, 0));
        self.encoding = Some(encoding);
        let mut text = String::new();
        Decoder::new(encoding).decode(&bytes[skip..], true, &mut text);
        text
    }

    pub(crate) fn run(&mut self, doc: &mut Document, tb: &mut TreeBuilder) -> ParseEvent {
        if !self.finished {
            return ParseEvent::NeedInput;
        }
        if self.parser.is_none() {
            let text = self.decode();
            self.parser = Some(XmlParser::document(&text, doc.root()));
        }
        let Some(parser) = &mut self.parser else { return ParseEvent::Done };
        loop {
            match parser.step(doc) {
                Ok(Some(XmlStep::Open(n))) => {
                    note(tb, Notification::ElementInserted(n));
                    record(doc, tb, n);
                }
                Ok(Some(XmlStep::Close(n))) => {
                    note(tb, Notification::ElementClosed(n));
                    if self.scripting && doc.element(n).is_some_and(|e| e.is_script()) {
                        return ParseEvent::Script(n);
                    }
                }
                Ok(Some(XmlStep::Node(n))) => record(doc, tb, n),
                Ok(None) => return ParseEvent::Done,
                Err(e) => {
                    insert_error(doc, tb, &e);
                    return ParseEvent::Done;
                }
            }
            if tb.inserted.len() >= INSERTION_BATCH {
                return ParseEvent::Insertions;
            }
        }
    }
}

/// La codificacion de `<?xml ... encoding="..."?>`, si se puede leer como ASCII.
fn declared(bytes: &[u8]) -> Option<Encoding> {
    let head = bytes.strip_prefix(b"<?xml")?;
    let head = &head[..head.iter().take(256).position(|&b| b == b'>')?];
    let head = std::str::from_utf8(head).ok()?;
    let value = head.split_once("encoding")?.1.trim_start().strip_prefix('=')?.trim_start();
    let encoding = Encoding::for_label(quoted(value)?.0.as_bytes())?;
    // Lo que se acaba de leer byte a byte no puede ser UTF-16.
    Some(if matches!(encoding, Encoding::Utf16Le | Encoding::Utf16Be) { Encoding::Utf8 } else { encoding })
}

fn note(tb: &mut TreeBuilder, n: Notification) {
    if tb.notify {
        tb.notes.push(n);
    }
}

fn record(doc: &Document, tb: &mut TreeBuilder, n: NodeId) {
    if tb.record
        && let Some(node) = doc.get(n)
        && let Some(parent) = node.parent()
    {
        tb.inserted.push(Insertion { parent, node: Some(n), added: Vec::new(), removed: Vec::new(), prev: node.prev_sibling(), next: None });
    }
}

const ERROR_STYLE: &str = "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black";

/// El bloque de error, como en Chrome: el primero de la raiz; si la raiz es un `<svg>` o no la
/// hay, se envuelve todo en `<html><body>` para que se vea.
fn insert_error(doc: &mut Document, tb: &mut TreeBuilder, error: &XmlError) {
    let mut create = |doc: &mut Document, parent: NodeId, before: Option<NodeId>, name: &str, text: &str| {
        let n = doc.create(NodeData::Element(Element::new(Namespace::Html, name)));
        if name == "parsererror"
            && let Some(e) = doc.element_mut(n)
        {
            e.attributes.push(Attribute { namespace: None, prefix: None, name: rsm_dom::Atom::new("style"), value: ERROR_STYLE.into() });
        }
        let _ = doc.insert_before(parent, n, before);
        note(tb, Notification::ElementInserted(n));
        record(doc, tb, n);
        if !text.is_empty() {
            let t = doc.create(NodeData::Text(text.to_string()));
            let _ = doc.append(n, t);
        }
        n
    };
    let root = doc.document_element();
    let svg = root.is_some_and(|r| doc.element(r).is_some_and(|e| e.namespace == Namespace::Svg));
    let target = match root {
        Some(r) if !svg => r,
        _ => {
            if let Some(r) = root {
                doc.detach(r);
            }
            let top = doc.root();
            let html = create(doc, top, None, "html", "");
            let body = create(doc, html, None, "body", "");
            if let Some(r) = root {
                let _ = doc.append(body, r);
            }
            body
        }
    };
    let first = doc.get(target).and_then(|x| x.first_child());
    let block = create(doc, target, first, "parsererror", "");
    create(doc, block, None, "h3", "This page contains the following errors:");
    let text = format!("error on line {} at column {}: {}\n", error.line, error.column, error.message);
    create(doc, block, None, "div", &text);
    create(doc, block, None, "h3", "Below is a rendering of the page up to the first error.");
}
