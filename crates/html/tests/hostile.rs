//! Entradas hostiles: profundidad limitada y coste lineal. Los limites de tiempo son
//! holgados (tambien valen en compilacion de depuracion); un algoritmo cuadratico los
//! superaria por ordenes de magnitud.

use std::time::{Duration, Instant};

use rsm_dom::{Document, NodeId};
use rsm_html::{MAX_DEPTH, ParserOptions, parse_document, parse_fragment, serialize};

const BUDGET: Duration = Duration::from_secs(10);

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

fn timed(name: &str, src: &str) -> Document {
    let t = Instant::now();
    let doc = parse_document(src, ParserOptions::default());
    let el = t.elapsed();
    assert!(el < BUDGET, "{name}: {el:?}");
    let t = Instant::now();
    let out = serialize(&doc, doc.root());
    assert!(t.elapsed() < BUDGET, "{name}: serializar {:?}", t.elapsed());
    assert!(!out.is_empty());
    assert!(max_element_depth(&doc) <= MAX_DEPTH, "{name}: profundidad {}", max_element_depth(&doc));
    doc
}

const N: usize = 100_000;

#[test]
fn deep_nesting_is_capped() {
    let doc = timed("div", &"<div>".repeat(N));
    assert_eq!(max_element_depth(&doc), MAX_DEPTH);
    timed("span+text", &"<span>x".repeat(N));
    timed("table", &"<table><tr><td>".repeat(N / 3));
    timed("svg", &"<svg><g>".repeat(N / 2));
    timed("template", &"<template>".repeat(N));
    timed("object", &"<p><object>".repeat(N / 2));
    timed("button", &"<button><div>".repeat(N / 2));
    timed("li", &"<ul><li>".repeat(N / 2));
    timed("select", &"<select><option><optgroup>".repeat(N / 3));
    timed("ruby", &"<ruby><rb><rtc>".repeat(N / 3));
}

#[test]
fn formatting_elements_are_bounded() {
    let distinct: String = (0..N).map(|i| format!("<b id={i}>")).collect();
    timed("formato distinto", &distinct);
    timed("formato + texto", &format!("{distinct}{}", "x<!---->".repeat(N)));
    timed("adopcion", &"<a><div>".repeat(N / 2));
    timed("adopcion cierre", &format!("{}{}", "<b><p>".repeat(N / 2), "</b>".repeat(N / 2)));
    timed("misnest", &"<b><i></b></i>".repeat(N / 2));
    timed("nobr", &"<nobr><div>".repeat(N / 2));
    timed("formato en tabla", &format!("<table>{}", "<b><tr>x".repeat(N / 3)));
    timed("a anidados", &"<a href=x><table><a>".repeat(N / 3));
}

#[test]
fn tokenizer_inputs_are_linear() {
    let attrs: String = (0..N).map(|i| format!(" a{i}=v")).collect();
    let doc = timed("atributos", &format!("<p{attrs}>"));
    let p = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("p"))).unwrap();
    assert_eq!(doc.element(p).unwrap().attributes.len(), N);
    timed("atributos repetidos", &format!("<p{}>", " a=1".repeat(N)));
    timed("entidades", &"&amp&notit;&#x110000;&#99999999999999;&".repeat(N / 4));
    timed("entidad larga", &format!("&{}", "a".repeat(N * 10)));
    timed("comentario", &format!("<!--{}", "-!<".repeat(N)));
    timed("script escapado", &format!("<script><!--<script>{}", "--<s".repeat(N)));
    timed("cdata", &format!("<svg><![CDATA[{}", "]]".repeat(N)));
    timed("texto largo", &"a ".repeat(N * 20));
    timed("muchos nodos", &"<i>a</i><!--b-->c".repeat(N));
    timed("doctype", &format!("<!DOCTYPE {}", "x ".repeat(N)));
    timed("etiquetas de cierre", &"</x>".repeat(N));
    timed("tabla con espacios", &format!("<table>{}", " <!---->".repeat(N)));
}

#[test]
fn hostile_fragments() {
    let mut doc = Document::new();
    let ctx = doc.create_element("div");
    let t = Instant::now();
    let f = parse_fragment(&mut doc, ctx, &"<div><b>".repeat(N / 2), true);
    assert!(t.elapsed() < BUDGET);
    assert!(doc.children(f).count() > 0);
}
