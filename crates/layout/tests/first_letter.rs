//! `::first-letter`. Las medidas esperadas son las de Chrome con Arial.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_dom::{NodeData, NodeId};
use rsm_layout::*;

const CSS: &str = "body { font: 16px/20px Arial } div { width: 300px } \
    .big::first-letter { font-size: 32px } .drop::first-letter { float: left; font-size: 48px; line-height: 40px; margin-right: 4px }";

fn show(body: &str) -> Page {
    page(&format!("<style>{CSS}</style>{body}"))
}

/// El primer texto con algo que ver dentro de `id`.
fn text(p: &Page, id: &str) -> NodeId {
    let shown = |n: &NodeId| p.doc.get(*n).and_then(|n| n.as_text()).is_some_and(|t| !t.trim().is_empty());
    p.doc.descendants(p.id(id)).find(shown).unwrap()
}

/// Rectangulo de los bytes `at..to` del texto, redondeado a decimas y relativo a su bloque.
fn at(p: &Page, id: &str, at: usize, to: usize) -> (f32, f32, f32, f32) {
    let tenth = |v: f32| (v * 10.0).round() / 10.0;
    let block = p.rect(id);
    let r = p.layout.range_rects(text(p, id), at..to)[0];
    (tenth(r.x - block.x), tenth(r.y - block.y), tenth(r.w), tenth(r.h))
}

/// El cuerpo de la letra: 36 px de alto es el de 32 px de Arial, 17 el de 16 px.
fn big(p: &Page, id: &str, byte: usize) -> bool {
    at(p, id, byte, byte + 1).3 > 30.0
}

#[test]
fn the_first_letter_takes_its_style() {
    let p = show("<div id=a class=big>Hola mundo</div>");
    assert_eq!(p.rect("a").h, 26.0);
    assert_eq!(at(&p, "a", 0, 1), (0.0, -8.0, 23.1, 36.0));
    assert_eq!(at(&p, "a", 1, 2), (23.1, 7.0, 8.9, 17.0));
    // Un intervalo que la cruza da sus dos partes.
    let both = p.layout.range_rects(text(&p, "a"), 0..3);
    assert_eq!(both.len(), 2);
    assert_eq!(p.layout.client_rects(text(&p, "a")).len(), 2);
}

#[test]
fn a_floated_letter_is_wrapped_by_the_lines() {
    let p = show(
        "<div id=b class=drop>Erase una vez un texto largo que rodea la letra capital y sigue por varias lineas hasta debajo de ella sin problema alguno</div>",
    );
    assert_eq!(at(&p, "b", 0, 1), (0.0, -7.0, 32.0, 53.0));
    assert_eq!(at(&p, "b", 1, 2), (36.0, 1.0, 5.3, 17.0));
    assert_eq!(p.rect("b").h, 80.0);
}

#[test]
fn punctuation_goes_with_the_letter() {
    for (text, letter, rest) in [
        ("\"(Hola)\" dijo", "\"(H", "o"),
        ("   ¿Qué? si", "¿Q", "u"),
        ("« Hola » dijo", "« H", "o"),
        ("A-B guion", "A", "-"),
        ("123 numeros", "1", "2"),
        ("e\u{301}a acento", "e\u{301}", "a"),
    ] {
        let p = show(&format!("<div id=t class=big>{text}</div>"));
        let start = text.find(letter).unwrap();
        assert!(big(&p, "t", start + letter.len() - 1 - usize::from(letter.ends_with('\u{301}'))), "{text}");
        assert!(!big(&p, "t", start + letter.len()), "{text}");
        assert!(text[start + letter.len()..].starts_with(rest));
    }
}

#[test]
fn where_the_first_letter_is() {
    let p = show(
        "<div id=d class=big><span></span> <b>Negrita</b></div>\
         <div id=g class=big><p style=\"margin:0\">Parrafo dentro</p></div>\
         <div id=k class=big><div style=\"float:left\">F</div>detras</div>\
         <div id=f class=big><img width=10 height=10 src=x.svg>Imagen</div>\
         <div id=h class=big><span style=\"display:inline-block\">caja</span> texto</div>\
         <div id=i class=big><br>salto</div>\
         <div id=j class=big style=\"display:flex\">flexible</div>\
         <span id=s class=big>en linea</span>",
    );
    assert!(big(&p, "d", 0));
    assert!(big(&p, "g", 0));
    let after_float = p.doc.get(p.id("k")).unwrap().last_child().unwrap();
    assert!(p.layout.range_rects(after_float, 0..1)[0].h > 30.0);
    for id in ["f", "h", "i", "j", "s"] {
        assert!(p.layout.client_rects(text(&p, id)).iter().all(|r| r.h < 20.0), "{id}");
    }
}

#[test]
fn generated_content_can_hold_it() {
    let p = page(&format!("<style>{CSS} .q::before {{ content: 'Antes ' }}</style><div id=l class='big q'>resto</div>"));
    // La letra es la «A» del `::before`: el texto del documento empieza tras «Antes ».
    assert_eq!(at(&p, "l", 0, 1), (56.0, 7.0, 5.3, 17.0));
    assert_eq!(p.rect("l").h, 26.0);
}

#[test]
fn the_letter_answers_the_pointer_and_the_caret() {
    for class in ["big", "drop"] {
        let p = show(&format!("<div id=a class={class}>Hola mundo</div>"));
        let n = text(&p, "a");
        let first = p.layout.range_rects(n, 0..1)[0];
        let (x, y) = (first.x + first.w * 0.8, first.y + first.h / 2.0);
        let hit = p.layout.hit_test(x, y).unwrap();
        assert_eq!((hit.element, hit.part), (p.id("a"), Part::Text), "{class}");
        assert_eq!(p.layout.position_at(&p.doc, x, y), Some(TextPosition { node: n, offset: 1 }), "{class}");
        let caret = p.layout.caret_rect(TextPosition { node: n, offset: 0 }).unwrap();
        assert!((caret.x - first.x).abs() < 0.1 && caret.h > 20.0, "{class}: {caret:?}");
        let second = p.layout.range_rects(n, 1..2)[0];
        let caret = p.layout.caret_rect(TextPosition { node: n, offset: 2 }).unwrap();
        assert!((caret.x - second.right()).abs() < 0.1 && caret.h < 20.0, "{class}: {caret:?}");
    }
}

#[test]
fn inside_a_link_it_keeps_what_the_link_gave_it() {
    let p = page(&format!("<style>{CSS} a {{ color: rgb(0, 0, 200) }}</style><div id=a class=big><a>Enlace</a></div>"));
    let text = p.layout.paint().iter().filter(|i| p.layout.glyph_run(i).is_some());
    let colors: Vec<_> = text.map(|i| p.layout.paint_style(i).unwrap().text.color.clone()).collect();
    assert_eq!(colors.len(), 2);
    assert_eq!(colors[0], colors[1]);
}

#[test]
fn it_follows_changes_of_style_and_text() {
    let mut p = show("<div id=a>Hola</div>");
    let (a, n) = (p.id("a"), text(&p, "a"));
    let set_class = |p: &mut Page, class: &str| {
        let old = p.doc.attr(a, "class").map(str::to_string);
        p.doc.set_attr(a, "class", class);
        p.styles.attribute_changed(&p.doc, a, "class", old.as_deref());
        p.update();
    };
    for class in ["big", "drop", "", "drop", "big"] {
        set_class(&mut p, class);
        let h = match class {
            "big" => 36.0,
            "drop" => 53.0,
            _ => 17.0,
        };
        assert_eq!(at(&p, "a", 0, 1).3, h, "{class}");
    }
    for new in ["Adios", "", "\"Si\""] {
        if let Some(NodeData::Text(s)) = p.doc.data_mut(n) {
            *s = new.to_string();
        }
        p.styles.text_changed(&p.doc, a);
        p.layout.node_changed(&p.doc, n);
        p.update();
        let len = if new.starts_with('"') { 2 } else { 1 };
        if !new.is_empty() {
            assert!(big(&p, "a", len - 1) && !big(&p, "a", len), "{new}");
        }
    }
}
