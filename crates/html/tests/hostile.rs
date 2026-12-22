//! Entradas hostiles: profundidad limitada y coste lineal.
//!
//! El coste no se cronometra (dependeria de la carga de la maquina, NORMAS regla 9): se cuenta
//! con el contador de trabajo del crate (`work_taken`, caracteristica `contador`), que suma los
//! caracteres consumidos, los elementos recorridos de las pilas y las iteraciones de los bucles
//! del parser y del serializador. Cada entrada se analiza con dos tamanos, `n` y `2n`: con un
//! coste lineal el trabajo se duplica; uno cuadratico lo multiplicaria por cuatro.
#![forbid(unsafe_code)]

use rsm_dom::{Document, NodeId};
use rsm_html::{MAX_DEPTH, ParserOptions, parse_document, parse_fragment, serialize, work_taken};

fn max_element_depth(doc: &Document) -> usize {
    let mut max = 0;
    let mut stack: Vec<(NodeId, usize)> = vec![(doc.root(), 0)];
    while let Some((n, d)) = stack.pop() {
        let d = if doc.element(n).is_some() { d + 1 } else { d };
        max = max.max(d);
        stack.extend(doc.children(n).map(|c| (c, d)));
    }
    max
}

/// Analiza y serializa `src`: el documento y el trabajo que costo.
fn parse(name: &str, src: &str) -> (Document, u64) {
    work_taken();
    let doc = parse_document(src, ParserOptions::default());
    let out = serialize(&doc, doc.root());
    let work = work_taken();
    assert!(!out.is_empty());
    assert!(max_element_depth(&doc) <= MAX_DEPTH, "{name}: profundidad {}", max_element_depth(&doc));
    (doc, work)
}

/// Con el doble de entrada, como mucho algo mas del doble de trabajo (margen para lo que no
/// escala, como los topes de profundidad).
fn assert_linear(name: &str, small: u64, big: u64) {
    assert!(small > 0, "{name}: sin trabajo contado");
    assert!(big * 4 <= small * 9 + 4000, "{name}: {small} pasos con n y {big} con 2n (no es lineal)");
}

/// Analiza `make(n)` con `n` = [`N`] / 2 y [`N`]; devuelve el documento grande.
fn linear(name: &str, make: impl Fn(usize) -> String) -> Document {
    let (_, small) = parse(name, &make(N / 2));
    let (doc, big) = parse(name, &make(N));
    assert_linear(name, small, big);
    doc
}

const N: usize = 100_000;

#[test]
fn deep_nesting_is_capped() {
    let doc = linear("div", |n| "<div>".repeat(n));
    assert_eq!(max_element_depth(&doc), MAX_DEPTH);
    linear("span+text", |n| "<span>x".repeat(n));
    linear("table", |n| "<table><tr><td>".repeat(n / 3));
    linear("svg", |n| "<svg><g>".repeat(n / 2));
    linear("template", |n| "<template>".repeat(n));
    linear("object", |n| "<p><object>".repeat(n / 2));
    linear("button", |n| "<button><div>".repeat(n / 2));
    linear("li", |n| "<ul><li>".repeat(n / 2));
    linear("select", |n| "<select><option><optgroup>".repeat(n / 3));
    linear("ruby", |n| "<ruby><rb><rtc>".repeat(n / 3));
}

#[test]
fn formatting_elements_are_bounded() {
    let distinct = |n: usize| (0..n).map(|i| format!("<b id={i}>")).collect::<String>();
    linear("formato distinto", distinct);
    linear("formato + texto", |n| format!("{}{}", distinct(n), "x<!---->".repeat(n)));
    linear("adopcion", |n| "<a><div>".repeat(n / 2));
    linear("adopcion cierre", |n| format!("{}{}", "<b><p>".repeat(n / 2), "</b>".repeat(n / 2)));
    linear("misnest", |n| "<b><i></b></i>".repeat(n / 2));
    linear("nobr", |n| "<nobr><div>".repeat(n / 2));
    linear("formato en tabla", |n| format!("<table>{}", "<b><tr>x".repeat(n / 3)));
    linear("a anidados", |n| "<a href=x><table><a>".repeat(n / 3));
}

#[test]
fn tokenizer_inputs_are_linear() {
    let attrs = |n: usize| (0..n).map(|i| format!(" a{i}=v")).collect::<String>();
    let doc = linear("atributos", |n| format!("<p{}>", attrs(n)));
    let p = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("p"))).unwrap();
    assert_eq!(doc.element(p).unwrap().attributes.len(), N);
    linear("atributos repetidos", |n| format!("<p{}>", " a=1".repeat(n)));
    linear("entidades", |n| "&amp&notit;&#x110000;&#99999999999999;&".repeat(n / 4));
    linear("entidad larga", |n| format!("&{}", "a".repeat(n * 10)));
    linear("comentario", |n| format!("<!--{}", "-!<".repeat(n)));
    linear("script escapado", |n| format!("<script><!--<script>{}", "--<s".repeat(n)));
    linear("cdata", |n| format!("<svg><![CDATA[{}", "]]".repeat(n)));
    linear("texto largo", |n| "a ".repeat(n * 20));
    linear("muchos nodos", |n| "<i>a</i><!--b-->c".repeat(n));
    linear("doctype", |n| format!("<!DOCTYPE {}", "x ".repeat(n)));
    linear("etiquetas de cierre", |n| "</x>".repeat(n));
    linear("tabla con espacios", |n| format!("<table>{}", " <!---->".repeat(n)));
}

#[test]
fn hostile_fragments() {
    let fragment = |n: usize| {
        let mut doc = Document::new();
        let ctx = doc.create_element("div");
        work_taken();
        let f = parse_fragment(&mut doc, ctx, &"<div><b>".repeat(n / 2), true);
        let work = work_taken();
        assert!(doc.children(f).count() > 0);
        work
    };
    assert_linear("fragmento", fragment(N / 2), fragment(N));
}
