//! Los modos quirks en el layout.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_dom::QuirksMode;
use rsm_layout::*;

const BOX: &str = "<div id=d style=\"height:30px\"></div>";

fn with_mode(mode: QuirksMode, css: &str, body: &str) -> Page {
    page_with(&format!("<style>body {{ margin: 8px }} {css}</style>{body}"), |doc| doc.quirks_mode = mode)
}

fn body(p: &Page) -> Rect {
    let n = p.doc.descendants(p.doc.root()).find(|n| p.doc.element(*n).is_some_and(|e| e.is_html("body"))).unwrap();
    p.layout.bounding_client_rect(n).unwrap()
}

fn html(p: &Page) -> Rect {
    p.layout.bounding_client_rect(p.doc.document_element().unwrap()).unwrap()
}

/// El nombre del elemento bajo un punto, por debajo del contenido.
fn under(p: &Page, y: f32) -> String {
    let n = p.layout.hit_test(300.0, y).unwrap().element;
    p.doc.element(n).unwrap().name.to_string()
}

#[test]
fn only_full_quirks_stretches_the_body() {
    for (mode, height, hit) in [(QuirksMode::Quirks, HEIGHT - 16.0, "body"), (QuirksMode::LimitedQuirks, 30.0, "html"), (QuirksMode::NoQuirks, 30.0, "html")] {
        let p = with_mode(mode, "", BOX);
        assert_eq!(body(&p).h, height, "{mode:?}");
        assert_eq!(under(&p, 400.0), hit, "{mode:?}");
        // Sin contenido tambien: sus margenes no lo atraviesan.
        let empty = with_mode(mode, "", "");
        assert_eq!(body(&empty).h, if mode == QuirksMode::Quirks { HEIGHT - 16.0 } else { 0.0 }, "{mode:?}");
    }
    assert_eq!(html(&with_mode(QuirksMode::Quirks, "", BOX)).h, HEIGHT);
    assert_eq!(html(&with_mode(QuirksMode::NoQuirks, "", BOX)).h, 46.0);
}

#[test]
fn the_body_fills_what_html_leaves() {
    let q = QuirksMode::Quirks;
    let p = with_mode(q, "html { width: 200px; height: 200px } body { margin: 10px 11px 12px 14px; border: solid }", BOX);
    assert_eq!((body(&p).w, body(&p).h), (175.0, 178.0));
    let p = with_mode(q, "html { border: 3px solid; padding: 2px; margin: 10px 0 }", BOX);
    assert_eq!((html(&p).h, body(&p).h), (HEIGHT - 20.0, HEIGHT - 46.0));
    // El contenido mas alto manda.
    assert_eq!(body(&with_mode(q, "", "<div style=\"height:900px\"></div>")).h, 900.0);
    // Un margen que sale por el `<body>` tambien cuenta: no aparece desplazamiento.
    let p = with_mode(q, "", "<div style=\"height:30px;margin:40px 0 20px\"></div>");
    assert_eq!((body(&p).y, body(&p).h), (40.0, HEIGHT - 60.0));
    let root = p.doc.document_element().unwrap();
    assert_eq!(p.layout.scroll_metrics(root).max_top, 0.0);
}

#[test]
fn percentages_inside_a_stretched_body() {
    for css in ["", "html { height: 100% }"] {
        let p = with_mode(QuirksMode::Quirks, css, "<div id=d style=\"height:50%\"></div>");
        assert_eq!(p.rect("d").h, (HEIGHT - 16.0) / 2.0, "{css}");
    }
    for display in ["flex; flex-direction: column", "grid; align-content: center"] {
        let p = with_mode(QuirksMode::Quirks, &format!("body {{ display: {display}; justify-content: center }}"), BOX);
        assert_eq!((body(&p).h, p.rect("d").y), (HEIGHT - 16.0, (HEIGHT - 30.0) / 2.0), "{display}");
    }
}

#[test]
fn a_body_out_of_the_flow_is_not_stretched() {
    for css in ["float: left", "position: absolute", "display: inline-block", "height: auto; position: fixed"] {
        let p = with_mode(QuirksMode::Quirks, &format!("body {{ {css} }}"), BOX);
        assert_eq!(body(&p).h, 30.0, "{css}");
    }
    assert_eq!(body(&with_mode(QuirksMode::Quirks, "body { height: 40px }", BOX)).h, 40.0);
}

#[test]
fn a_taller_window_stretches_it_again() {
    let mut p = with_mode(QuirksMode::Quirks, "", BOX);
    p.layout.set_viewport(WIDTH, 800.0);
    p.update();
    assert_eq!(body(&p).h, 784.0);
}

#[test]
fn line_height_in_the_quirks_modes() {
    // Medido en Chrome: en quirks y en quirks limitado solo da alto de linea lo que tiene texto,
    // o borde o relleno a los lados.
    const IMG: &str = "<img width=10 height=10 src=x.svg>";
    let cases = [
        ("<span>texto</span>".to_string(), 40.0, 40.0),
        (IMG.to_string(), 10.0, 40.0),
        (format!("<span style=\"line-height:80px\"></span>{IMG}"), 10.0, 80.0),
        (format!("<span style=\"line-height:80px; border-left:1px solid\"></span>{IMG}"), 80.0, 80.0),
        ("<span style=\"line-height:80px; padding-right:1px\"></span>".to_string(), 80.0, 80.0),
        (format!("<span style=\"line-height:80px; margin:0 5px\"></span>{IMG}"), 10.0, 80.0),
        (format!("<span style=\"line-height:80px; border-top:3px solid\"></span>{IMG}"), 10.0, 80.0),
        (format!("<span style=\"line-height:80px\">{IMG}</span>"), 10.0, 80.0),
        ("<span style=\"line-height:60px\"><span style=\"line-height:20px\">dentro</span></span>".to_string(), 20.0, 60.0),
        ("<br>".to_string(), 40.0, 40.0),
        ("<span style=\"line-height:80px\"><br></span>".to_string(), 80.0, 80.0),
        (format!("<span style=\"line-height:80px\"> </span>{IMG}"), 10.0, 80.0),
    ];
    let css = "div { line-height: 40px; font: 16px/40px Arial }";
    for (content, quirk, standard) in cases {
        for (mode, h) in [(QuirksMode::Quirks, quirk), (QuirksMode::LimitedQuirks, quirk), (QuirksMode::NoQuirks, standard)] {
            let p = with_mode(mode, css, &format!("<div id=d>{content}</div>"));
            assert_eq!(p.rect("d").h, h, "{mode:?} {content}");
        }
    }
}
