//! Mide el calculo de estilos sobre un documento sintetico de unos 50.000 elementos con una
//! hoja de 5.000 reglas.
//!
//! ```text
//! cargo run --release -p rsm-css --example style_bench
//! ```

use rsm_css::{
    Device, ElementState, NoState, Origin, ParseOptions, StateFlags, StyleEngine, StyleSheet,
};
use rsm_dom::{Document, NodeId};
use std::collections::HashSet;
use std::fmt::Write;
use std::rc::Rc;
use std::time::Instant;

const CLASSES: usize = 2000;
const RULES: usize = 5000;

/// Generador determinista: el documento y la hoja son siempre los mismos.
struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % bound
    }

    /// Indice de clase con sesgo: unas pocas clases se usan mucho mas que el resto.
    fn class(&mut self) -> usize {
        let a = self.next(CLASSES);
        let b = self.next(CLASSES);
        a.min(b).min(self.next(CLASSES) + CLASSES / 4)
    }
}

const DECLARATIONS: [&str; 24] = [
    "color: #334455",
    "margin: 0 0 1em",
    "padding: 4px 8px",
    "font-weight: 600",
    "font-size: 0.875em",
    "line-height: 1.4",
    "background: #f6f6f6",
    "border: 1px solid #ddd",
    "border-radius: 4px",
    "display: flex; gap: 8px",
    "text-decoration: none",
    "opacity: 0.9",
    "width: calc(100% - 2em)",
    "max-width: 60ch",
    "color: var(--accent)",
    "padding: var(--space)",
    "text-transform: uppercase; letter-spacing: 0.05em",
    "box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2)",
    "transition: color 0.2s ease",
    "margin-inline: auto",
    "display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr))",
    "position: relative; z-index: 1",
    "white-space: nowrap; overflow: hidden; text-overflow: ellipsis",
    "font-family: system-ui, sans-serif",
];

fn build_sheet(rng: &mut Rng) -> String {
    let tags = ["div", "p", "span", "a", "li", "section", "article", "h2", "ul", "b"];
    let mut css =
        String::from(":root { --accent: #0a58ca; --space: 12px; font-family: sans-serif }\n");
    for i in 0..RULES - 1 {
        let (a, b) = (rng.class(), rng.class());
        let tag = tags[rng.next(tags.len())];
        let decl = DECLARATIONS[rng.next(DECLARATIONS.len())];
        let selector = match i % 50 {
            0..=19 => format!(".c{a}"),
            20..=29 => format!(".c{a} .c{b}"),
            30..=34 => format!("{tag}.c{a} > .c{b}"),
            35..=39 => format!("#n{}", rng.next(50_000)),
            40..=42 => format!("section article {tag}.c{a} a:hover"),
            43 | 44 => format!("li:nth-child(2n+1).c{a}"),
            45 | 46 => format!("[data-k=\"{}\"]", rng.next(500)),
            47 => format!(".c{a}:not(.c{b})"),
            48 => format!(":is(.c{a}, .c{b}) > span"),
            _ => format!("{tag} + {tag}.c{a}, .c{b}::before"),
        };
        if i % 100 == 99 {
            let _ = writeln!(css, "@media (min-width: 600px) {{ {selector} {{ {decl} }} }}");
        } else {
            let _ = writeln!(css, "{selector} {{ {decl} }}");
        }
    }
    css
}

struct Builder<'a> {
    doc: Document,
    rng: &'a mut Rng,
    count: usize,
}

impl Builder<'_> {
    fn element(&mut self, parent: NodeId, tag: &str) -> NodeId {
        let n = self.doc.create_element(tag);
        let classes = 1 + self.rng.next(3);
        let mut class = String::new();
        for _ in 0..classes {
            let _ = write!(class, "c{} ", self.rng.class());
        }
        self.doc.set_attr(n, "class", class.trim_end());
        if self.count.is_multiple_of(10) {
            self.doc.set_attr(n, "id", &format!("n{}", self.count));
        }
        if self.count.is_multiple_of(7) {
            self.doc.set_attr(n, "data-k", &self.rng.next(500).to_string());
        }
        if tag == "a" {
            self.doc.set_attr(n, "href", "#");
        }
        self.doc.append(parent, n).expect("insercion valida");
        self.count += 1;
        n
    }

    fn text(&mut self, parent: NodeId) {
        let t = self.doc.create_text("lorem ipsum");
        self.doc.append(parent, t).expect("insercion valida");
    }
}

fn build_document(rng: &mut Rng) -> (Document, usize) {
    let mut b = Builder { doc: Document::new(), rng, count: 0 };
    let root = b.doc.root();
    let html = b.element(root, "html");
    let body = b.element(html, "body");
    while b.count < 50_000 {
        let section = b.element(body, "section");
        for _ in 0..8 {
            let article = b.element(section, "article");
            let header = b.element(article, "div");
            let h2 = b.element(header, "h2");
            b.text(h2);
            let meta = b.element(header, "span");
            b.text(meta);
            for _ in 0..6 {
                let p = b.element(article, "p");
                b.text(p);
                let a = b.element(p, "a");
                b.text(a);
                let strong = b.element(p, "b");
                b.text(strong);
            }
            let ul = b.element(article, "ul");
            for _ in 0..5 {
                let li = b.element(ul, "li");
                let span = b.element(li, "span");
                b.text(span);
            }
        }
    }
    (b.doc, b.count)
}

struct Hover(HashSet<NodeId>);

impl ElementState for Hover {
    fn state(&self, node: NodeId) -> StateFlags {
        if self.0.contains(&node) { StateFlags::HOVER } else { StateFlags::NONE }
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let css = build_sheet(&mut rng);
    let (mut doc, elements) = build_document(&mut rng);
    println!("elementos: {elements}");
    println!("hoja: {RULES} reglas, {} KiB", css.len() / 1024);

    let t = Instant::now();
    let sheet = StyleSheet::parse(&css, ParseOptions::default());
    println!("analizar la hoja: {:.1} ms", ms(t));
    assert_eq!(sheet.rules.len(), RULES);

    let mut engine = StyleEngine::new(Device::default());
    engine.add_sheet(Rc::new(sheet), Origin::Author);

    let t = Instant::now();
    let stats = engine.restyle(&doc, &NoState);
    let full = ms(t);
    println!(
        "primer calculo completo: {full:.1} ms ({:.0} ns por elemento)",
        full * 1e6 / elements as f64
    );
    println!(
        "  selectores comparados: {} ({:.1} por elemento); reglas aplicadas: {}",
        stats.selectors_tested,
        stats.selectors_tested as f64 / elements as f64,
        stats.rules_matched
    );
    println!("  estilos reutilizados de la cache: {} de {} calculos", stats.shared, stats.elements);
    let (count, bytes) = engine.memory_usage();
    println!(
        "  memoria de estilos: {:.1} MiB ({} bytes por elemento)",
        bytes as f64 / (1 << 20) as f64,
        bytes / count.max(1)
    );

    engine.invalidate_all();
    let t = Instant::now();
    engine.restyle(&doc, &NoState);
    println!("recalculo completo: {:.1} ms", ms(t));

    // Cambios puntuales: lo que cuesta mantener los estilos al dia.
    let all: Vec<NodeId> =
        doc.descendants(doc.root()).filter(|n| doc.element(*n).is_some()).collect();
    let leaf = all[all.len() / 2];
    let old = doc.attr(leaf, "class").map(str::to_string);
    doc.set_attr(leaf, "class", "c1 c2 c3");
    engine.attribute_changed(&doc, leaf, "class", old.as_deref());
    let t = Instant::now();
    let stats = engine.restyle(&doc, &NoState);
    println!("cambio de clase en una hoja: {:.3} ms ({} elementos)", ms(t), stats.elements);

    let section = doc.children(all[1]).nth(20).expect("hay secciones");
    let old = doc.attr(section, "class").map(str::to_string);
    doc.set_attr(section, "class", "c0 c1 c5 c9");
    engine.attribute_changed(&doc, section, "class", old.as_deref());
    let t = Instant::now();
    let stats = engine.restyle(&doc, &NoState);
    println!("cambio de clase en una seccion: {:.3} ms ({} elementos)", ms(t), stats.elements);

    let link = *all
        .iter()
        .find(|n| doc.element(**n).is_some_and(|e| e.is_html("a")))
        .expect("hay enlaces");
    let hover = Hover(std::iter::once(link).chain(doc.ancestors(link)).collect());
    for n in &hover.0 {
        engine.state_changed(&doc, *n, StateFlags::HOVER);
    }
    let t = Instant::now();
    let stats = engine.restyle(&doc, &hover);
    println!("pasar el raton sobre un enlace: {:.3} ms ({} elementos)", ms(t), stats.elements);

    let body = all[1];
    let extra = doc.create_element("section");
    doc.set_attr(extra, "class", "c3");
    doc.append(body, extra).expect("insercion valida");
    engine.node_inserted(&doc, extra);
    let t = Instant::now();
    let stats = engine.restyle(&doc, &hover);
    println!("insertar una seccion al final: {:.3} ms ({} elementos)", ms(t), stats.elements);

    engine.set_device(Device { width: 500.0, ..Device::default() });
    let t = Instant::now();
    let stats = engine.restyle(&doc, &hover);
    println!(
        "estrechar el viewport cruzando un @media: {:.1} ms ({} elementos)",
        ms(t),
        stats.elements
    );
}
