//! Entradas hostiles: profundidad, tamanos y combinaciones que no deben abortar, colgar ni
//! disparar la memoria.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::NoState;
use rsm_dom::{Document, NodeId};
use rsm_layout::*;
use std::time::Duration;

fn nested(open: &str, close: &str, n: usize, inner: &str) -> String {
    format!("{}{inner}{}", open.repeat(n), close.repeat(n))
}

/// Coloca y ejercita todas las consultas; devuelve la CPU que gasto este hilo, que a diferencia del
/// reloj de pared no depende de la carga del equipo.
fn exercise(body: &str) -> (Page, Duration) {
    let cpu = || rsm_sys::process::current_thread_cpu_time().unwrap();
    let t = cpu();
    let p = page(body);
    let _ = p.dump();
    let _ = p.layout.paint().len();
    let _ = p.layout.hit_test(50.0, 50.0);
    (p, cpu() - t)
}

fn check_finite(p: &Page) {
    for n in p.doc.descendants(p.doc.root()) {
        for r in p.layout.client_rects(n) {
            assert!([r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite()), "{r:?}");
            assert!(r.w >= 0.0 && r.h >= 0.0, "{r:?}");
        }
    }
}

/// Anidar 60 niveles de flex y grid no cuesta exponencialmente: las medidas se recuerdan.
#[test]
fn nested_flex_and_grid_are_not_exponential() {
    let kinds = [
        "display:flex",
        "display:flex;flex-direction:column",
        "display:grid",
        "display:flex;flex-wrap:wrap",
        "display:grid;grid-template-columns:auto 1fr",
        "display:flex;align-items:center",
        "overflow:auto;display:flex;max-height:90%",
        "display:inline-block",
        "float:left",
        "display:table",
    ];
    for k in kinds {
        let n = if k == "display:table" { 40 } else { 60 };
        let body = nested(&format!("<div style=\"{k}\">"), "</div>", n, "texto <b>final</b>");
        let (p, _) = exercise(&body);
        check_finite(&p);
        let (mut l, device) = new_layout();
        let mut s = engine_for(&p.doc, device);
        s.restyle(&p.doc, &NoState);
        let st = l.update(&p.doc, &s, StyleChange::Unknown);
        assert!(st.laid_out < 40_000, "{k}: {st:?}");
    }
    // Mezcla de todos.
    let mix: String = (0..60).map(|i| format!("<div style=\"{}\">", kinds[i % 6])).collect();
    let (p, _) = exercise(&format!("{mix}x{}", "</div>".repeat(60)));
    check_finite(&p);
}

/// Los scripts pueden anidar sin limite: lo mas profundo se aplana y nada desborda la pila.
#[test]
fn extreme_depth_is_flattened() {
    for style in [
        "",
        "display:flex",
        "display:inline",
        "display:grid",
        "display:inline-block",
        "display:table",
        "position:relative;opacity:.9",
        "overflow:auto",
        "float:left",
        "columns:2",
        "display:table;float:left;columns:2",
        "display:inline-block;columns:2",
    ] {
        let mut doc = dom("<html><head></head><body></body></html>");
        let body = doc.descendants(doc.root()).find(|n| doc.element(*n).unwrap().is_html("body"));
        let mut at = body.unwrap();
        let mut last = at;
        for _ in 0..5000 {
            let e = doc.create_element("div");
            doc.set_attr(e, "style", style);
            doc.append(at, e).unwrap();
            (at, last) = (e, e);
        }
        let t = doc.create_text("fondo");
        doc.append(last, t).unwrap();
        let (mut l, device) = new_layout();
        let mut s = engine_for(&doc, device);
        s.restyle(&doc, &NoState);
        l.update(&doc, &s, StyleChange::Unknown);
        assert!(l.bounding_client_rect(t).is_some(), "{style}");
        l.paint();
        l.hit_test(5.0, 5.0);
        // Un cambio en el fondo tampoco.
        l.node_changed(&doc, t);
        l.update(&doc, &s, StyleChange::None);
    }
}

#[test]
fn extreme_values_stay_finite() {
    let values = ["1e30px", "-1e30px", "1e9%", "-1e9%", "calc(1e20px * 1e20)", "0.00001px", "1e9em"];
    let props = [
        "width",
        "height",
        "margin",
        "padding",
        "font-size",
        "line-height",
        "left",
        "gap",
        "min-width",
        "max-width",
        "flex-basis",
        "text-indent",
        "letter-spacing",
        "word-spacing",
        "border-width",
        "border-spacing",
        "column-width",
        "tab-size",
        "vertical-align",
    ];
    let displays = ["block", "flex", "grid", "table", "inline-block", "inline"];
    for d in displays {
        for prop in props {
            let mut body = String::new();
            for v in values {
                body.push_str(&format!(
                    "<div style=\"display:{d};position:relative;border-style:solid;{prop}:{v}\">a\tb \
                     <span style=\"{prop}:{v}\">c</span><div style=\"{prop}:{v}\">d</div></div>"
                ));
            }
            check_finite(&exercise(&body).0);
        }
    }
    // Porcentajes encadenados que crecerian sin fin.
    check_finite(&exercise(&nested("<div style=\"width:1000%;height:1000%;padding:200%\">", "</div>", 150, "x")).0);
    check_finite(&exercise("<div style=\"transform:scale(1e30) scale(1e30) rotate(1e30deg)\">x</div>").0);
    check_finite(&exercise("<div style=\"display:flex\"><div style=\"flex:1e30 1e30 1e30px\">a</div><div style=\"flex:0 0 1e30px\">b</div></div>").0);
}

#[test]
fn huge_grids_and_tables_are_bounded() {
    let cases = [
        "<div style=\"display:grid;grid-template-columns:repeat(10000,1px)\"><div style=\"grid-area:9999/9999\">x</div></div>".to_string(),
        "<div style=\"display:grid\"><div style=\"grid-row:span 10000;grid-column:span 10000\">x</div><div>y</div></div>".into(),
        "<div style=\"display:grid\"><div style=\"grid-area:-10000/-10000/10000/10000\">x</div><div>y</div></div>".into(),
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fill,0.001px)\"><div>x</div></div>".into(),
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fill,minmax(0,1fr) 1px);gap:0\"><div>x</div></div>".into(),
        format!("<div style=\"display:grid;grid-auto-flow:dense\">{}</div>", "<div style=\"grid-row:span 900;grid-column:span 900\"></div>".repeat(300)),
        "<table><tbody><tr><td colspan=\"4000000000\" rowspan=\"4000000000\">x</td><td>y</td></tr></tbody></table>".into(),
        format!("<table style=\"border-collapse:collapse\"><tbody>{}</tbody></table>", "<tr><td colspan=\"1000\" rowspan=\"65000\">x</td></tr>".repeat(50)),
        "<table><colgroup span=\"1000000\"></colgroup><tbody><tr><td>x</td></tr></tbody></table>".into(),
        "<div style=\"columns:100000;width:50px\">uno dos tres cuatro cinco</div>".into(),
        "<div style=\"columns:1px\">uno dos tres cuatro cinco</div>".into(),
        "<ol start=\"2147483647\"><li>a</li><li>b</li></ol><ol start=\"-2147483648\" reversed><li>a</li><li>b</li></ol>".into(),
    ];
    for c in cases {
        let (p, t) = exercise(&c);
        check_finite(&p);
        assert!(t < Duration::from_secs(20), "{t:?}: {}", &c[..c.len().min(120)]);
        assert!(p.layout.memory_usage().fragment_bytes < 200 << 20);
    }
}

/// Entradas grandes y planas: el coste debe crecer de forma casi lineal.
#[test]
fn large_flat_inputs_are_not_quadratic() {
    let word = "a".repeat(200_000);
    let cases = [
        format!("<div style=\"overflow-wrap:anywhere;width:50px\">{word}</div>"),
        format!("<div style=\"word-break:break-all;width:50px\">{word}</div>"),
        "<div style=\"float:left;width:10px;height:10px\"></div>texto ".repeat(4000),
        "<span style=\"display:inline-block\">x</span>".repeat(5000),
        "<span style=\"position:absolute\">x</span>".repeat(5000),
        "<b>x </b>".repeat(10_000),
        "<div style=\"position:relative;z-index:1\">x</div>".repeat(4000),
        format!("<div style=\"display:flex;flex-wrap:wrap\">{}</div>", "<div>x</div>".repeat(5000)),
        format!("<div style=\"display:grid;grid-template-columns:repeat(5,1fr)\">{}</div>", "<div>x</div>".repeat(5000)),
        nested("<b>", "</b>", 190, &"x ".repeat(3000)),
        // Cajas cada vez mas altas junto a flotados cada vez mas anchos: cada una alargaba la
        // franja de la linea y la repetia.
        format!(
            "<div style=\"width:4000px\">{}{}</div>",
            (0..3000).map(|i| format!("<div style=\"float:left;clear:left;width:{}px;height:1px\"></div>", i + 1)).collect::<String>(),
            (0..3000).map(|i| format!("<span style=\"display:inline-block;width:0;height:{}px\"></span>", i + 1)).collect::<String>()
        ),
        // Lo mismo en lineas cortas de `<br>`.
        format!(
            "<div style=\"width:4000px\">{}{}</div>",
            (0..16_000).map(|i| format!("<div style=\"float:left;clear:left;width:{}px;height:1px\"></div>", i % 8 + 1)).collect::<String>(),
            ((1..=6).map(|h| format!("<span style=\"display:inline-block;width:0;height:{h}px\"></span>")).collect::<String>() + "<br>").repeat(2000)
        ),
    ];
    for c in cases {
        let (_, t) = exercise(&c);
        assert!(t < Duration::from_secs(20), "{t:?}: {}", &c[..c.len().min(100)]);
    }
}

/// Lineas junto a muchos flotados: el trabajo del corte de lineas (no el reloj, que con umbrales
/// generosos no distingue lo cuadratico de lo lineal) debe crecer casi en proporcion.
#[test]
fn line_breaking_next_to_floats_scales_linearly() {
    // Cajas cada vez mas altas junto a flotados cada vez mas anchos.
    let growing = |n: usize| {
        format!(
            "<div style=\"width:4000px\">{}{}</div>",
            (0..n).map(|i| format!("<div style=\"float:left;clear:left;width:{}px;height:1px\"></div>", i + 1)).collect::<String>(),
            (0..n).map(|i| format!("<span style=\"display:inline-block;width:0;height:{}px\"></span>", i + 1)).collect::<String>()
        )
    };
    // Lineas de `<br>` con cajas de alturas distintas: mirar mas alla del salto las hacia cubicas.
    let breaks = |n: usize| {
        let floats: String = (0..n * 8).map(|i| format!("<div style=\"float:left;clear:left;width:{}px;height:1px\"></div>", i % 8 + 1)).collect();
        let line: String = (1..=6).map(|h| format!("<span style=\"display:inline-block;width:0;height:{h}px\"></span>")).collect::<String>() + "<br>";
        format!("<div style=\"width:4000px\">{floats}{}</div>", line.repeat(n))
    };
    let steps = |body: String| {
        let mut p = page(&body);
        p.layout.invalidate_all();
        p.update().line_steps as f64
    };
    for (name, make) in [("growing", &growing as &dyn Fn(usize) -> String), ("breaks", &breaks)] {
        let (a, b) = (steps(make(200)), steps(make(400)));
        assert!(b / a < 3.0, "{name}: {a} -> {b} pasos al doblar la entrada");
    }
}

#[test]
fn balanced_and_pretty_wrapping_work_is_bounded() {
    if !has_fonts() {
        return;
    }
    let steps = |style: &str, text: &str| {
        let mut p = page(&format!("<div style=\"width:200px;{style}\">{text}</div>"));
        p.layout.invalidate_all();
        p.update().line_steps as f64
    };
    let title = "uno dos tres ".repeat(6);
    // Sin `balance` ni `pretty`, ni un paso mas.
    assert_eq!(steps("", &title), steps("text-wrap:stable", &title));
    // Un titulo equilibrado prueba cortes, pero un numero acotado.
    assert!(steps("text-wrap:balance", &title) < steps("", &title) * 60.0);
    // En un texto largo, `balance` solo cuenta hasta la septima linea.
    let long = "uno dos tres ".repeat(2000);
    assert!(steps("text-wrap:balance", &long) < steps("", &long) + 100.0);
    // Muchos parrafos en un mismo bloque, cada uno con una palabra sola al final: lineal.
    let paragraphs = |n: usize| format!("{}\n", "uno dos tres cuatro cinco seis siete ocho nueve supercalifragilistico\n".repeat(n));
    let style = "white-space:pre-line;text-wrap:pretty";
    let (a, b) = (steps(style, &paragraphs(100)), steps(style, &paragraphs(200)));
    assert!(b / a < 2.5, "{a} -> {b} pasos al doblar los parrafos");
}

#[test]
fn odd_trees() {
    for c in [
        "",
        "<table></table>",
        "<table><tbody></tbody></table>",
        "<table><caption></caption></table>",
        "<div style=\"display:table-row\"></div>",
        "<span style=\"display:table-cell\">x</span>y",
        "<ul><div style=\"display:list-item;list-style:inside decimal\"></div></ul>",
        "<div style=\"display:flex\">   </div>",
        "<div style=\"display:grid\"><br></div>",
        "<fieldset><legend></legend></fieldset>",
        "<fieldset><legend style=\"float:left\">a</legend></fieldset>",
        "<button></button>",
        "<b><p><i><div>x</div></i></p></b>",
        "<wbr><br><wbr>",
        "<div style=\"display:contents\"><td>x</td></div>",
        "<span style=\"position:fixed\"><div></div></span>",
        "<div style=\"columns:2\"></div>",
        "<div style=\"display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:1\"><p>a</p><p>b</p></div>",
        "\u{202E}\u{2066}abc\u{5D0}\u{FFFC}\u{0}\u{AD}",
        "<div style=\"width:0\">\u{301}\u{301}a\u{200D}\u{200B}</div>",
    ] {
        check_finite(&exercise(c).0);
    }
    // Documento vacio y raices que no son `<html>`.
    let (mut l, device) = new_layout();
    let mut doc = Document::new();
    let s = engine_for(&doc, device.clone());
    l.update(&doc, &s, StyleChange::Unknown);
    assert!(l.hit_test(1.0, 1.0).is_none() && l.paint().is_empty());
    let e = doc.create_element("p");
    doc.append(doc.root(), e).unwrap();
    let mut s = engine_for(&doc, device);
    s.restyle(&doc, &NoState);
    l.invalidate_all();
    l.update(&doc, &s, StyleChange::Unknown);
    assert!(l.bounding_client_rect(e).is_some());
    // Nodos de otro documento o ya liberados.
    doc.free_subtree(e);
    assert_eq!(l.client_rects(e).len(), 1);
    l.node_changed(&doc, e);
    l.children_changed(&doc, doc.root());
    l.update(&doc, &s, StyleChange::Unknown);
    let stale: Vec<NodeId> = vec![e];
    assert!(l.bounding_client_rect(stale[0]).is_none());
}
