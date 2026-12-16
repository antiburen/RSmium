//! Utilidades compartidas por las pruebas: lector minimo de marcado, contenido reemplazado
//! simulado y volcado de rectangulos. No es un parser de HTML.
#![allow(dead_code)]

use rsm_css::*;
use rsm_dom::*;
use rsm_layout::*;
use rsm_text::{FontDb, TextShaper};
use std::fmt::Write;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Monta un documento a partir de marcado sencillo: etiquetas con atributos entre comillas
/// o sin ellas, texto y cierre explicito (salvo en los elementos vacios de HTML o con `/>`).
pub fn dom(markup: &str) -> Document {
    let mut doc = Document::new();
    let mut stack = vec![doc.root()];
    let mut rest = markup;
    while !rest.is_empty() {
        let top = *stack.last().unwrap();
        let open = rest.find('<').unwrap_or(rest.len());
        if open > 0 {
            let text = rest[..open]
                .replace("&shy;", "\u{AD}")
                .replace("&nbsp;", "\u{A0}");
            let t = doc.create_text(text);
            doc.append(top, t).unwrap();
            rest = &rest[open..];
            continue;
        }
        let close = rest.find('>').expect("etiqueta sin cerrar");
        let tag = &rest[1..close];
        rest = &rest[close + 1..];
        if tag.starts_with('/') {
            stack.pop();
            continue;
        }
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let (name, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let node = doc.create(NodeData::Element(Element::new(Namespace::Html, name)));
        let mut a = attrs.trim();
        while !a.is_empty() {
            let end = a
                .find(|c: char| c == '=' || c.is_whitespace())
                .unwrap_or(a.len());
            let key = &a[..end];
            a = a[end..].trim_start();
            let mut value = "";
            if let Some(v) = a.strip_prefix('=') {
                if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let stop = v[1..].find(q).expect("comilla sin cerrar") + 1;
                    value = &v[1..stop];
                    a = v[stop + 1..].trim_start();
                } else {
                    let stop = v.find(char::is_whitespace).unwrap_or(v.len());
                    value = &v[..stop];
                    a = v[stop..].trim_start();
                }
            }
            doc.set_attr(node, key, value);
        }
        doc.append(top, node).unwrap();
        let void = ["br", "col", "hr", "img", "input", "wbr"].contains(&name);
        if !self_closing && !void {
            stack.push(node);
        }
    }
    doc
}

/// Imagenes cuyo tamano se lee de su propia URL `data:` SVG.
pub struct Fake;

impl ReplacedContent for Fake {
    fn natural_size(&self, doc: &Document, n: NodeId, _: &ComputedStyle) -> Option<NaturalSize> {
        let e = doc.element(n)?;
        if e.is_html("canvas") {
            return Some(NaturalSize::fixed(300.0, 150.0));
        }
        if e.is_html("iframe") {
            return Some(NaturalSize::control(300.0, 150.0, None));
        }
        let src = e.attr("src")?;
        let num = |key: &str| {
            let at = src.find(key)? + key.len();
            src[at..].split('\'').next()?.parse::<f32>().ok()
        };
        Some(NaturalSize {
            width: num(" width='"),
            height: num(" height='"),
            ..NaturalSize::default()
        })
    }
}

pub fn fonts() -> Arc<FontDb> {
    static DB: OnceLock<Arc<FontDb>> = OnceLock::new();
    DB.get_or_init(|| Arc::new(FontDb::system(256 << 20)))
        .clone()
}

/// Las pruebas con texto comparan con Chrome en Windows: necesitan sus fuentes.
pub fn has_fonts() -> bool {
    !fonts().family_faces("Arial").is_empty()
}

pub struct Page {
    pub doc: Document,
    pub styles: StyleEngine,
    pub layout: Layout,
}

pub const WIDTH: f32 = 600.0;
pub const HEIGHT: f32 = 500.0;

pub fn new_layout() -> (Layout, Device) {
    let shaper = Rc::new(TextShaper::new(fonts(), 8 << 20));
    let mut layout = Layout::new(shaper.clone(), Rc::new(Fake));
    layout.set_viewport(WIDTH, HEIGHT);
    let device = Device {
        width: WIDTH,
        height: HEIGHT,
        font_metrics: Some(Rc::new(ShaperMetrics(shaper))),
        ..Device::default()
    };
    (layout, device)
}

pub fn engine_for(doc: &Document, device: Device) -> StyleEngine {
    let mut styles = StyleEngine::new(device);
    for n in doc.descendants(doc.root()) {
        if doc.element(n).is_some_and(|e| e.is_html("style")) {
            let css = doc.text_content(n);
            let sheet = StyleSheet::parse(&css, ParseOptions::default());
            styles.add_sheet(Rc::new(sheet), Origin::Author);
        }
    }
    styles
}

/// Pagina con `body` dado, ya colocada.
pub fn page(body: &str) -> Page {
    page_with(body, |_| {})
}

pub fn page_with(body: &str, tweak: impl FnOnce(&mut Document)) -> Page {
    let mut doc = dom(&format!(
        "<html><head><style>body {{ margin: 0; font-family: Arial }}</style></head><body>{body}</body></html>"
    ));
    tweak(&mut doc);
    let (mut layout, device) = new_layout();
    let mut styles = engine_for(&doc, device);
    styles.restyle(&doc, &NoState);
    layout.update(&doc, &styles, StyleChange::Unknown);
    Page {
        doc,
        styles,
        layout,
    }
}

impl Page {
    pub fn id(&self, id: &str) -> NodeId {
        self.doc
            .element_by_id(id)
            .unwrap_or_else(|| panic!("no hay #{id}"))
    }
    pub fn rect(&self, id: &str) -> Rect {
        self.layout
            .bounding_client_rect(self.id(id))
            .unwrap_or_default()
    }
    pub fn update(&mut self) -> LayoutStats {
        let s = self.styles.restyle(&self.doc, &NoState);
        self.layout.update(&self.doc, &self.styles, s.into())
    }
    /// Rectangulo de cada elemento y texto del `<body>`, uno por linea.
    pub fn dump(&self) -> String {
        dump(&self.doc, &self.layout)
    }
}

pub fn dump(doc: &Document, layout: &Layout) -> String {
    let mut out = String::new();
    let body = doc
        .descendants(doc.root())
        .find(|n| doc.element(*n).is_some_and(|e| e.is_html("body")))
        .unwrap();
    for n in doc.descendants(body) {
        let node = doc.get(n).unwrap();
        let (name, r, lines) = if let Some(e) = node.as_element() {
            if e.is_html("style") || e.is_html("br") || e.is_html("wbr") {
                continue;
            }
            (
                e.name.to_string(),
                layout.bounding_client_rect(n).unwrap_or_default(),
                0,
            )
        } else if let Some(t) = node.as_text() {
            if t.trim().is_empty()
                || doc
                    .element(node.parent().unwrap())
                    .unwrap()
                    .is_html("style")
            {
                continue;
            }
            let rects: Vec<Rect> = layout
                .client_rects(n)
                .into_iter()
                .filter(|r| r.w > 0.0)
                .collect();
            let mut tops: Vec<i32> = rects.iter().map(|r| r.y.round() as i32).collect();
            tops.dedup();
            let all = rects.into_iter().reduce(Rect::union).unwrap_or_default();
            (format!("#{}", tops.len()), all, 1)
        } else {
            continue;
        };
        let _ = lines;
        writeln!(out, "{name} {:.2} {:.2} {:.2} {:.2}", r.x, r.y, r.w, r.h).unwrap();
    }
    out
}

/// Casos de un archivo: `## nombre` seguido de su contenido.
pub fn cases(text: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        if let Some(n) = l.strip_prefix("## ") {
            v.push((n.trim().to_string(), String::new()));
        } else if let Some(c) = v.last_mut() {
            c.1.push_str(l);
            c.1.push('\n');
        }
    }
    v
}
