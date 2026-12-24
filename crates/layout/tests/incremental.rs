//! Mutaciones aleatorias con semilla fija: el layout incremental debe dar lo mismo que uno
//! hecho desde cero.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::{Device, NoState, StyleEngine};
use rsm_dom::{Document, NodeId};
use rsm_layout::{Layout, StyleChange};

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.next(v.len())]
    }
}

const STYLES: &[&str] = &[
    "",
    "display:none",
    "display:contents",
    "display:flex",
    "display:flex;flex-direction:column;height:120px",
    "display:flex;flex-wrap:wrap;gap:4px",
    "display:grid;grid-template-columns:1fr auto 50px",
    "display:inline-block;padding:3px",
    "display:inline",
    "display:table",
    "display:table-cell;vertical-align:middle",
    "display:list-item;margin-left:30px;list-style:decimal",
    "float:left;width:40%",
    "float:right;margin:5px",
    "clear:both",
    "position:relative;top:3px;left:2px",
    "position:absolute;right:0;bottom:0",
    "position:absolute",
    "position:fixed;top:5px",
    "position:sticky;top:0",
    "margin:20px 0",
    "margin:-5px 10px 15px",
    "padding:1em;border:2px solid",
    "width:50%;height:50%",
    "height:80px;overflow:auto",
    "overflow:hidden;width:120px;white-space:nowrap;text-overflow:ellipsis",
    "color:red;background:blue",
    "opacity:.5;z-index:2",
    "font-size:24px;line-height:1.1",
    "text-align:center;letter-spacing:1px",
    "flex:1;min-width:0",
    "transform:translate(5px,5px)",
    "columns:2",
    "width:min-content",
    "text-transform:uppercase;font-weight:bold",
    "direction:rtl",
    "counter-increment:c 2",
];

/// Se suman a [`STYLES`] para la prueba del reparto de lineas; anchos estrechos para que haya
/// varias.
const WRAPPING: &[&str] = &[
    "text-wrap:balance;width:90px",
    "text-wrap:balance",
    "text-wrap:pretty;width:90px",
    "text-wrap:pretty",
    "text-wrap:stable",
    "text-wrap:balance;width:120px;font-size:20px",
];

const SHEET: &str = "<style>.a{color:green}.b{font-size:20px}.c::before{content:counter(c) ' '}\
    .d > *{margin:4px}.e{display:flex}.f::after{content:'fin';float:right}\
    div:empty{height:7px}li:nth-child(2n){padding:2px}</style>";

struct World {
    doc: Document,
    styles: StyleEngine,
    layout: Layout,
    device: Device,
    root: NodeId,
    /// Estilos entre los que se elige.
    pool: Vec<&'static str>,
    /// Clases entre las que se elige.
    classes: &'static [&'static str],
}

fn elements(doc: &Document, root: NodeId) -> Vec<NodeId> {
    let mut v: Vec<NodeId> = doc.descendants(root).filter(|n| doc.element(*n).is_some()).collect();
    v.push(root);
    v
}

impl World {
    fn new() -> Self {
        Self::with_sheet("")
    }

    fn with_sheet(more: &str) -> Self {
        let p = page(&format!("{SHEET}{more}<div id=r></div>"));
        let root = p.id("r");
        let device = p.styles.device().clone();
        Self { doc: p.doc, styles: p.styles, layout: p.layout, device, root, pool: STYLES.to_vec(), classes: &["a", "b", "c", "d", "e", "f", ""] }
    }

    fn insert(&mut self, rng: &mut Rng) {
        let all = elements(&self.doc, self.root);
        let parent = all[rng.next(all.len())];
        let kids: Vec<NodeId> = self.doc.children(parent).collect();
        let before = kids.get(rng.next(kids.len() + 1)).copied();
        let node = if rng.next(3) == 0 {
            let t = rng.pick(&["texto", " uno dos tres ", "   ", "palabralarguisima otra", "שלום"]);
            self.doc.create_text(t)
        } else {
            let tag = rng.pick(&["div", "span", "p", "ul", "li", "b", "br", "ol", "button"]);
            let e = self.doc.create_element(tag);
            self.doc.set_attr(e, "style", rng.pick(&self.pool));
            e
        };
        self.doc.insert_before(parent, node, before).unwrap();
        self.styles.node_inserted(&self.doc, node);
        self.styles.text_changed(&self.doc, parent);
        self.layout.children_changed(&self.doc, parent);
    }

    fn remove(&mut self, rng: &mut Rng, free: bool) {
        let all: Vec<NodeId> = self.doc.descendants(self.root).collect();
        if all.is_empty() {
            return;
        }
        // Se prefieren subarboles pequenos, para que el documento crezca.
        let picks = [0; 4].map(|_| all[rng.next(all.len())]);
        let node = picks.into_iter().min_by_key(|n| self.doc.descendants(*n).count()).unwrap();
        let n = self.doc.get(node).unwrap();
        let (parent, prev, next) = (n.parent().unwrap(), n.prev_sibling(), n.next_sibling());
        if free {
            self.doc.free_subtree(node);
        } else {
            self.doc.detach(node);
        }
        self.styles.node_removed(&self.doc, parent, node, prev, next);
        self.layout.children_changed(&self.doc, parent);
        if !free {
            // Se vuelve a colgar en otro sitio.
            let all = elements(&self.doc, self.root);
            let to = all[rng.next(all.len())];
            self.doc.append(to, node).unwrap();
            self.styles.node_inserted(&self.doc, node);
            self.layout.children_changed(&self.doc, to);
        }
    }

    fn mutate(&mut self, rng: &mut Rng) {
        let all = elements(&self.doc, self.root);
        match rng.next(10) {
            0..=3 => self.insert(rng),
            4 => self.remove(rng, true),
            5 => self.remove(rng, false),
            6 | 7 => {
                let e = all[rng.next(all.len())];
                let old = self.doc.attr(e, "style").map(str::to_string);
                self.doc.set_attr(e, "style", rng.pick(&self.pool));
                self.styles.attribute_changed(&self.doc, e, "style", old.as_deref());
            }
            8 => {
                let e = all[rng.next(all.len())];
                let old = self.doc.attr(e, "class").map(str::to_string);
                self.doc.set_attr(e, "class", rng.pick(self.classes));
                self.styles.attribute_changed(&self.doc, e, "class", old.as_deref());
            }
            _ => {
                let texts: Vec<NodeId> = self.doc.descendants(self.root).filter(|n| self.doc.get(*n).unwrap().as_text().is_some()).collect();
                if texts.is_empty() {
                    return;
                }
                let t = texts[rng.next(texts.len())];
                let new = rng.pick(&["cambiado", "", "otro texto mas largo que antes", " "]);
                if let Some(rsm_dom::NodeData::Text(s)) = self.doc.data_mut(t) {
                    *s = new.to_string();
                }
                let parent = self.doc.get(t).unwrap().parent().unwrap();
                self.styles.text_changed(&self.doc, parent);
                self.layout.node_changed(&self.doc, t);
            }
        }
    }

    fn fresh(&self) -> (String, String) {
        let (mut layout, _) = new_layout();
        let mut styles = engine_for(&self.doc, self.device.clone());
        styles.restyle(&self.doc, &NoState);
        layout.update(&self.doc, &styles, StyleChange::Unknown);
        (dump(&self.doc, &layout), paint_dump(&layout))
    }
}

/// Lista de pintado sin identificadores internos.
fn paint_dump(l: &Layout) -> String {
    let mut s = String::new();
    for i in l.paint() {
        let source = l.paint_source(i);
        let color = l.paint_style(i).map(|s| s.resolve_color(&s.text.color));
        s.push_str(&format!("{:?} {:?} {source:?} {color:?}\n", i.kind, i.rect));
        if let Some(g) = l.glyph_run(i) {
            s.push_str(&format!("  {:?}\n", g.glyphs));
        }
    }
    s
}

fn run(seed: u64, steps: usize, batch: usize) {
    run_with(World::new(), seed, steps, batch);
}

fn run_with(mut w: World, seed: u64, steps: usize, batch: usize) {
    let mut rng = Rng(seed);
    for _ in 0..40 {
        w.insert(&mut rng);
    }
    for step in 0..steps {
        for _ in 0..1 + rng.next(batch) {
            w.mutate(&mut rng);
        }
        let s = w.styles.restyle(&w.doc, &NoState);
        w.layout.update(&w.doc, &w.styles, s.into());
        let (rects, paint) = w.fresh();
        assert_eq!(dump(&w.doc, &w.layout), rects, "semilla {seed}, paso {step}");
        let got = paint_dump(&w.layout);
        if got != paint {
            let d = got.lines().zip(paint.lines()).find(|(a, b)| a != b);
            panic!("pintura distinta: semilla {seed}, paso {step}: {d:?}");
        }
    }
    // El documento final no es trivial.
    assert!(dump(&w.doc, &w.layout).lines().count() > 10);
}

#[test]
fn incremental_equals_full() {
    for seed in 1..=12 {
        run(seed * 0x9E37_79B9, 60, 3);
    }
}

#[test]
fn incremental_equals_full_in_batches() {
    for seed in 1..=4 {
        run(seed * 0x1234_5678_9ABC, 25, 20);
    }
}

/// `text-wrap: balance` y `pretty` que aparecen y desaparecen.
#[test]
fn text_wrap_changes_match_fresh_pages() {
    for seed in 1..=8 {
        let mut w = World::new();
        w.pool.extend_from_slice(WRAPPING);
        run_with(w, seed * 0x2545_F491_4F6C, 50, 3);
    }
}

/// `::first-letter` en linea y flotante, que aparece, desaparece y cambia de texto.
#[test]
fn first_letter_changes_match_fresh_pages() {
    let sheet = "<style>.g::first-letter{font-size:30px}.h::first-letter{float:left;font-size:40px;margin-right:2px}\
        .g::before{content:'(a) '}.i::first-letter{color:red;text-transform:uppercase}</style>";
    for seed in 1..=12 {
        let mut w = World::with_sheet(sheet);
        w.classes = &["g", "h", "i", "g", "h", "c", "f", ""];
        run_with(w, seed * 0x6A09_E667, 60, 3);
    }
}

/// Todo lo que los scripts preguntan de un nodo.
fn queries(l: &Layout, doc: &Document, n: NodeId) -> String {
    let text = doc.get(n).and_then(|d| d.as_text()).map(|t| l.range_rects(n, 0..t.len()));
    format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {text:?}",
        l.client_rects(n),
        l.client_transform(n),
        l.offset_rect(doc, n),
        l.offset_parent(doc, n),
        l.scroll_metrics(n),
        l.client_rect(n),
        l.anchor_of(n),
    )
}

/// Vuelve a colocar lo mismo, para que no quede geometria calculada.
fn forget_geometry(w: &mut World) {
    w.layout.set_viewport(WIDTH + 1.0, HEIGHT);
    w.layout.set_viewport(WIDTH, HEIGHT);
    w.layout.update(&w.doc, &w.styles, StyleChange::None);
}

/// Una consulta tras un cambio solo coloca lo que lleva a la caja preguntada: debe dar lo mismo
/// que con todo el documento colocado, tambien con desplazamientos, `sticky` y transformaciones.
#[test]
fn queries_on_one_path_match_the_whole_geometry() {
    for seed in 1..=12 {
        let mut w = World::new();
        w.layout.set_viewport(WIDTH, HEIGHT);
        let mut rng = Rng(seed * 0x51ED_2701);
        for _ in 0..40 {
            w.insert(&mut rng);
        }
        for step in 0..25 {
            for _ in 0..1 + rng.next(3) {
                w.mutate(&mut rng);
            }
            let s = w.styles.restyle(&w.doc, &NoState);
            w.layout.update(&w.doc, &w.styles, s.into());
            let mut scrolled = w.layout.scroll_boxes();
            scrolled.sort_unstable();
            scrolled.extend(w.doc.document_element());
            for n in scrolled {
                w.layout.set_scroll(n, rng.next(60) as f32, rng.next(300) as f32);
            }
            let nodes: Vec<NodeId> = w.doc.descendants(w.root).collect();
            for _ in 0..12 {
                let n = nodes[rng.next(nodes.len())];
                forget_geometry(&mut w);
                let path = queries(&w.layout, &w.doc, n);
                forget_geometry(&mut w);
                w.layout.paint();
                assert_eq!(path, queries(&w.layout, &w.doc, n), "semilla {seed}, paso {step}, {:?}", w.doc.get(n));
            }
        }
    }
}

/// Un cambio pequeno en un documento grande solo rehace lo que lo rodea.
#[test]
fn small_change_is_cheap() {
    let mut body = String::new();
    for i in 0..500 {
        body.push_str(&format!("<div><p id=p{i}>Parrafo {i}</p><p>Otro</p></div>"));
    }
    let mut p = page(&body);
    let n = p.id("p250");
    let t = p.doc.get(n).unwrap().first_child().unwrap();
    if let Some(rsm_dom::NodeData::Text(s)) = p.doc.data_mut(t) {
        *s = "cambiado".into();
    }
    p.layout.node_changed(&p.doc, t);
    let s = p.update();
    assert_eq!(s.shaped, 1, "{s:?}");
    assert!(s.laid_out <= 8, "{s:?}");
    // Un cambio de color no recoloca nada.
    let old = p.doc.attr(n, "style").map(str::to_string);
    p.doc.set_attr(n, "style", "color: red");
    p.styles.attribute_changed(&p.doc, n, "style", old.as_deref());
    assert_eq!(p.update(), rsm_layout::LayoutStats { compared: 1, ..Default::default() });
    // Sin cambios, nada.
    assert_eq!(p.update(), rsm_layout::LayoutStats::default());
}

/// Un `url()` de `offset-path` que no da ningun camino no parece cambiar en cada pasada.
#[test]
fn offset_path_urls_without_a_shape_do_not_lay_out_again() {
    let body = "<style>#a { offset-path: url(#g) } #b { offset-path: url(#r) } #c { offset-path: url(#e) } #d { offset-path: url(#no) }</style>\
         <div id=a></div><div id=b></div><div id=c></div><div id=d></div>\
         <svg><g id=g></g><rect id=r width=0 height=5 /><path id=e d='' /></svg><p id=p>t</p>";
    // El constructor de estas pruebas lo crea todo como HTML.
    let mut p = page_with(body, |doc| {
        for n in doc.descendants(doc.root()).collect::<Vec<_>>() {
            if let Some(rsm_dom::NodeData::Element(e)) = doc.data_mut(n)
                && ["svg", "g", "rect", "path"].iter().any(|t| e.name == **t)
            {
                e.namespace = rsm_dom::Namespace::Svg;
            }
        }
    });
    let n = p.id("p");
    for color in ["red", "blue", "red"] {
        let old = p.doc.attr(n, "style").map(str::to_string);
        p.doc.set_attr(n, "style", &format!("color: {color}"));
        p.styles.attribute_changed(&p.doc, n, "style", old.as_deref());
        assert_eq!(p.update(), rsm_layout::LayoutStats { compared: 1, ..Default::default() });
    }
}

/// AliExpress: tras cada cambio del DOM, una pasada de estilos y otra por las animaciones antes
/// del layout. Con solo la ultima, el layout comparaba los estilos de todo el documento.
#[test]
fn several_restyles_before_layout_compare_only_what_changed() {
    let mut body = String::new();
    for i in 0..500 {
        body.push_str(&format!("<p id=p{i}>Parrafo {i}</p>"));
    }
    let mut p = page(&body);
    let (a, b) = (p.id("p10"), p.id("p20"));
    p.doc.set_attr(a, "style", "color: red");
    p.styles.attribute_changed(&p.doc, a, "style", None);
    p.styles.restyle(&p.doc, &NoState);
    p.doc.set_attr(b, "style", "margin-left: 7px");
    p.styles.attribute_changed(&p.doc, b, "style", None);
    let s = p.update();
    assert_eq!(s.compared, 2, "{s:?}");
    assert!(s.laid_out <= 8, "{s:?}");
    let mut fresh = page(&body);
    for (n, v) in [(a, "color: red"), (b, "margin-left: 7px")] {
        fresh.doc.set_attr(n, "style", v);
    }
    fresh.styles.invalidate_all();
    fresh.layout.invalidate_all();
    fresh.update();
    assert_eq!(p.dump(), fresh.dump());
    // Si se pierde la cuenta (demasiadas pasadas), se comparan todos.
    for i in 0..6 {
        let n = p.id(&format!("p{}", 100 + i));
        p.doc.set_attr(n, "style", "color: blue");
        p.styles.attribute_changed(&p.doc, n, "style", None);
        if i < 5 {
            p.styles.restyle(&p.doc, &NoState);
        }
    }
    assert!(p.update().compared >= 500);
}

/// apple.com cambia variables en `<html>` en cada fotograma: los `::before` de muchos elementos
/// heredan otro mapa de variables, pero sus valores no cambian y no hay que recolocar nada.
#[test]
fn variable_only_changes_in_pseudos_do_not_relayout() {
    let mut body = String::from("<style>:root { --a: 1px } :root.x { --a: 2px } p::before { content: '>'; color: blue }</style>");
    for i in 0..200 {
        body.push_str(&format!("<p id=p{i}>Parrafo {i}</p>"));
    }
    let mut p = page(&body);
    let before = p.dump();
    let root = p.doc.document_element().unwrap();
    p.doc.set_attr(root, "class", "x");
    p.styles.attribute_changed(&p.doc, root, "class", None);
    let s = p.update();
    // Solo la cadena de la raiz (su estilo pasa al lienzo); ninguno de los 200 parrafos.
    assert!(s.laid_out <= 4, "{s:?}");
    assert_eq!(p.dump(), before);
}

/// Los `::before` sin caja (`display: none`, contenido vacio dentro de un flex) tampoco cuentan
/// como cambiados en cada recalculo; los que cambian de verdad, si.
#[test]
fn pseudos_without_boxes_do_not_relayout() {
    let mut body = String::from(
        "<style>:root { --a: 1px } :root.x { --a: 2px } p::before { content: 'x'; display: none } div { display: flex } div::after { content: '' } .on::before { display: inline } .h { display: none } .h::before { content: 'y' }</style>",
    );
    for i in 0..100 {
        body.push_str(&format!("<p id=p{i}>Parrafo {i}</p><div>d</div><span class=h>oculto</span>"));
    }
    let mut p = page(&body);
    let before = p.dump();
    let root = p.doc.document_element().unwrap();
    p.doc.set_attr(root, "class", "x");
    p.styles.attribute_changed(&p.doc, root, "class", None);
    let s = p.update();
    assert!(s.laid_out <= 4, "{s:?}");
    assert_eq!(p.dump(), before);
    // Mostrar un `::before` si recoloca su parrafo.
    let n = p.id("p3");
    p.doc.set_attr(n, "class", "on");
    p.styles.attribute_changed(&p.doc, n, "class", None);
    let s = p.update();
    assert!(s.laid_out > 0, "{s:?}");
    assert_ne!(p.dump(), before);
}

/// Semillas que en su dia dieron un resultado distinto al completo.
#[test]
fn past_failures() {
    for seed in [323_841_163_818, 403_474_236_888, 2_734_068_842_070, 4_069_250_033_877] {
        run(seed, 60, 3);
    }
    for seed in [27_040_737_178_803, 134_930_279_009_808, 136_806_965_098_491] {
        run(seed, 60, 3);
    }
    for seed in [10_508_399_130_530_700, 10_828_655_104_032_588, 44_675_708_303_513_376] {
        run(seed, 25, 20);
    }
    for seed in [602_421_502_155_395_196, 617_233_340_929_857_516, 1_608_045_274_949_667_384] {
        run(seed, 25, 20);
    }
}
