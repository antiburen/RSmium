//! Mide el layout de 10.000 parrafos y de un documento variado de unos 50.000 nodos.
//!
//! ```text
//! cargo run --release -p rsm-layout --example layout_bench
//! ```

use rsm_css::{ComputedStyle, Device, NoState, Origin, ParseOptions, StyleEngine, StyleSheet};
use rsm_dom::{Document, NodeData, NodeId};
use rsm_layout::{Layout, MemoryUsage, NaturalSize, ReplacedContent, ShaperMetrics, StyleChange};
use rsm_text::{FontDb, TextShaper};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

struct NoContent;

impl ReplacedContent for NoContent {
    fn natural_size(&self, _: &Document, _: NodeId, _: &ComputedStyle) -> Option<NaturalSize> {
        None
    }
}

const WORDS: [&str; 16] = [
    "texto",
    "de",
    "relleno",
    "para",
    "medir",
    "el",
    "reparto",
    "en",
    "lineas",
    "con",
    "palabras",
    "cortas",
    "y",
    "algunas",
    "bastante",
    "mas largas",
];

fn sentence(n: usize, words: usize) -> String {
    (0..words)
        .map(|i| WORDS[(n * 7 + i * i + i * 3) % 16])
        .collect::<Vec<_>>()
        .join(" ")
}

fn add(doc: &mut Document, parent: NodeId, tag: &str, class: &str) -> NodeId {
    let e = doc.create_element(tag);
    if !class.is_empty() {
        doc.set_attr(e, "class", class);
    }
    let _ = doc.append(parent, e);
    e
}

fn text(doc: &mut Document, parent: NodeId, s: String) -> NodeId {
    let t = doc.create_text(s);
    let _ = doc.append(parent, t);
    t
}

fn skeleton() -> (Document, NodeId) {
    let mut doc = Document::new();
    let root = doc.root();
    let html = add(&mut doc, root, "html", "");
    let body = add(&mut doc, html, "body", "");
    (doc, body)
}

fn paragraphs() -> (Document, NodeId) {
    let (mut doc, body) = skeleton();
    for i in 0..10_000 {
        let p = add(&mut doc, body, "p", "");
        text(&mut doc, p, sentence(i, 60));
    }
    (doc, body)
}

fn mixed() -> (Document, NodeId) {
    let (mut doc, body) = skeleton();
    for i in 0..1250 {
        let s = add(&mut doc, body, "section", "card");
        let h = add(&mut doc, s, "h2", "");
        text(&mut doc, h, sentence(i, 4));
        let row = add(&mut doc, s, "div", "row");
        for j in 0..4 {
            let c = add(&mut doc, row, "div", "cell");
            let a = add(&mut doc, c, "a", "");
            text(&mut doc, a, sentence(i + j, 2));
            text(&mut doc, c, sentence(i * j, 8));
        }
        let g = add(&mut doc, s, "div", "grid");
        for j in 0..4 {
            let c = add(&mut doc, g, "div", "");
            text(&mut doc, c, sentence(i + j, 3));
        }
        let ul = add(&mut doc, s, "ul", "");
        for j in 0..3 {
            let li = add(&mut doc, ul, "li", "");
            text(&mut doc, li, sentence(i * 3 + j, 5));
        }
    }
    (doc, body)
}

const CSS: &str = "body{font-family:Arial;margin:8px}.card{border:1px solid #ccc;padding:10px;margin:10px 0}\
    .row{display:flex;gap:10px}.cell{flex:1;min-width:0;padding:4px}\
    .grid{display:grid;grid-template-columns:repeat(4,1fr);gap:8px}a{font-weight:bold;margin-right:4px}";

fn measure(name: &str, (mut doc, body): (Document, NodeId), shaper: &Rc<TextShaper>) {
    let device = Device {
        font_metrics: Some(Rc::new(ShaperMetrics(shaper.clone()))),
        ..Device::default()
    };
    let mut styles = StyleEngine::new(device);
    let sheet = StyleSheet::parse(CSS, ParseOptions::default());
    styles.add_sheet(Rc::new(sheet), Origin::Author);
    styles.restyle(&doc, &NoState);
    let mut layout = Layout::new(shaper.clone(), Rc::new(NoContent));
    println!("== {name}: {} nodos", doc.len());
    let step = |what: &str, layout: &mut Layout, f: &mut dyn FnMut(&mut Layout)| {
        let t = Instant::now();
        f(layout);
        println!("{what:38} {:9.3} ms", t.elapsed().as_secs_f64() * 1e3);
    };
    step("primer layout", &mut layout, &mut |l| {
        l.update(&doc, &styles, StyleChange::Unknown);
    });
    step("cambio de ancho", &mut layout, &mut |l| {
        l.set_viewport(1000.0, 720.0);
        l.update(&doc, &styles, StyleChange::None);
    });
    let mid = doc.children(body).nth(600);
    let t = mid.and_then(|m| {
        doc.descendants(m)
            .find(|n| doc.get(*n).unwrap().as_text().is_some())
    });
    let Some(t) = t else { return };
    if let Some(NodeData::Text(s)) = doc.data_mut(t) {
        s.push_str(" cambiado");
    }
    step("cambio de un texto", &mut layout, &mut |l| {
        l.node_changed(&doc, t);
        l.update(&doc, &styles, StyleChange::None);
    });
    step(
        "buscar estilos cambiados (sin cambios)",
        &mut layout,
        &mut |l| {
            l.update(&doc, &styles, StyleChange::Unknown);
        },
    );
    step("primera consulta de geometria", &mut layout, &mut |l| {
        l.bounding_client_rect(t);
    });
    step("lista de pintado", &mut layout, &mut |l| {
        l.paint();
    });
    step("punteria", &mut layout, &mut |l| {
        l.hit_test(300.0, 300.0);
    });
    let MemoryUsage {
        boxes,
        box_bytes,
        fragments,
        fragment_bytes,
    } = layout.memory_usage();
    let mib = |b: usize| b as f64 / f64::from(1 << 20);
    println!(
        "{boxes} cajas, {:.1} MiB (texto y glifos incluidos); {fragments} fragmentos, {:.1} MiB; \
         {:.0} bytes por nodo",
        mib(box_bytes),
        mib(fragment_bytes),
        (box_bytes + fragment_bytes) as f64 / doc.len() as f64
    );
}

fn main() {
    let shaper = Rc::new(TextShaper::new(Arc::new(FontDb::system(64 << 20)), 8 << 20));
    measure("10.000 parrafos", paragraphs(), &shaper);
    measure("documento variado", mixed(), &shaper);
}
