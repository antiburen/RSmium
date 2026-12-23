//! Shadow DOM y elementos personalizados en la pagina: arbol aplanado en estilo y layout,
//! hojas encapsuladas, `:defined` y cambios desde scripts.
#![forbid(unsafe_code)]

mod common;
use common::*;

const HOST: &str = "<!DOCTYPE html><style>body{margin:0} #l{display:block;height:10px} span{height:99px}</style>
<div id=h><template shadowrootmode=open><style>:host{display:block;width:200px} p{height:30px;margin:0} span{height:1px}</style><p>x</p><slot></slot></template><span id=l>luz</span><b id=u slot=nada>oculto</b></div><div id=after style='height:5px'></div>";

#[test]
fn arbol_aplanado_en_layout() {
    let mut t = Test::new();
    t.load(HOST).settle();
    let h = t.rect("h");
    assert_eq!(h[2], 200.0, "ancho de :host");
    assert_eq!(h[3], 40.0, "el parrafo de la sombra y el hijo asignado");
    assert_eq!(t.rect("l")[1], 30.0, "el hijo asignado va donde el slot");
    assert!(t.page.node_rect(t.id("u")).is_none(), "sin slot no se pinta");
    assert_eq!(t.rect("after")[1], 40.0);
}

#[test]
fn cambios_desde_scripts() {
    let mut t = Test::scripted();
    t.load(HOST).settle();
    t.js("document.getElementById('u').slot = ''");
    t.settle();
    assert!(t.page.node_rect(t.id("u")).is_some(), "asignado al cambiar `slot`");
    t.js("const d = document.createElement('div'); d.id = 'n'; d.innerHTML = '<i id=k style=\"display:block;height:7px\"></i>'; document.body.appendChild(d); d.attachShadow({mode:'open'}).innerHTML = '<div style=\"height:20px\"></div>'");
    t.settle();
    assert_eq!(t.rect("n")[3], 20.0, "la sombra sustituye al contenido");
    assert!(t.page.node_rect(t.id("k")).is_none());
    t.js("document.getElementById('n').shadowRoot.innerHTML += '<slot></slot>'");
    t.settle();
    assert_eq!(t.rect("n")[3], 27.0);
}

#[test]
fn defined_y_mejora() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><style>x-a{display:block} x-a:not(:defined){display:none}</style><x-a id=a></x-a>").settle();
    assert!(t.page.node_rect(t.id("a")).is_none(), "oculto hasta definirse");
    t.js("customElements.define('x-a', class extends HTMLElement { connectedCallback() { this.attachShadow({mode:'open'}).innerHTML = '<div style=\"height:15px\"></div>'; } })");
    t.settle();
    assert_eq!(t.rect("a")[3], 15.0);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn hojas_adoptadas_en_la_pagina() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><style>body{margin:0}</style><div id=h></div><p id=p style='margin:0'>x</p>").settle();
    t.js("const s = new CSSStyleSheet(); s.replaceSync('div { height: 12px }'); const r = document.getElementById('h').attachShadow({mode:'open'}); r.innerHTML = '<div></div>'; r.adoptedStyleSheets = [s]; window.s = s;");
    t.settle();
    assert_eq!(t.rect("h")[3], 12.0, "la hoja adoptada aplica dentro");
    t.js("s.replaceSync('div { height: 4px }')");
    t.settle();
    assert_eq!(t.rect("h")[3], 4.0, "y se actualiza al cambiarla");
    t.js("const d = new CSSStyleSheet(); d.replaceSync('#p { padding-top: 9px }'); document.adoptedStyleSheets = [d];");
    t.settle();
    assert_eq!(t.rect("p")[1], 4.0);
    assert_eq!(t.style("p", "padding-top"), "9px");
}

#[test]
fn las_hojas_de_la_sombra_se_releen_cuando_cambian() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=h></div><div id=other></div>").settle();
    t.js("const r = document.getElementById('h').attachShadow({mode:'open'}); r.innerHTML = '<div><style>p{height:10px;margin:0}</style></div><p>x</p>'");
    t.settle();
    let steps: [(&str, f32); 8] = [
        // Fuera de las hojas no se releen, pero tampoco se pierden.
        ("document.getElementById('other').textContent = 'algo'", 10.0),
        ("r.querySelector('style').textContent = 'p{height:11px;margin:0}'", 11.0),
        ("r.querySelector('style').firstChild.data = 'p{height:12px;margin:0}'", 12.0),
        ("r.querySelector('style').media = 'print'", 0.0),
        ("r.querySelector('style').removeAttribute('media')", 12.0),
        ("window.w = r.querySelector('div'); w.remove()", 0.0),
        ("r.appendChild(w)", 12.0),
        ("const s = new CSSStyleSheet(); s.replaceSync('p{height:13px !important}'); r.adoptedStyleSheets = [s]", 13.0),
    ];
    for (js, height) in steps {
        t.js(js);
        t.settle();
        let got: f32 = t.js("r.querySelector('p').getBoundingClientRect().height").parse().unwrap();
        // Sin hoja, el parrafo mide lo que su linea.
        if height == 0.0 {
            assert!(got > 14.0, "{js}: {got}");
        } else {
            assert_eq!(got, height, "{js}");
        }
    }
}

/// Entrar y salir con el raton a traves de una sombra, con un hijo asignado a un slot. Lo
/// esperado es lo que da Chrome 159 moviendo el raton por los mismos puntos.
#[test]
fn entrar_y_salir_con_el_raton_a_traves_de_una_sombra_como_chrome() {
    let mut t = Test::scripted();
    t.load(
        r#"<!DOCTYPE html><meta charset=utf-8><style>body{margin:0;font:16px/20px monospace}p{margin:0;height:40px}</style><p id=o>fuera</p><div id=h><b id=l style="display:block;height:20px;width:100px">luz</b></div><script>
var sr = h.attachShadow({mode: 'open'});
sr.innerHTML = '<style>div{margin:0;height:40px;width:300px}b{display:block;height:20px}</style><div id=w><div id=a><b id=ab>a</b></div><div id=c>c</div><slot id=s></slot></div>';
var L = [];
const N = n => !n ? '-' : n === document ? 'D' : n.id || n.localName;
for (const [n, w] of [[document.body, 'body'], [h, 'h'], [sr.getElementById('w'), 'w'], [sr.getElementById('a'), 'a'], [sr.getElementById('ab'), 'ab'], [sr.getElementById('c'), 'c'], [sr.getElementById('s'), 's'], [l, 'l']])
  for (const t of ['mouseover', 'mouseout', 'mouseenter', 'mouseleave'])
    n.addEventListener(t, e => L.push(t.slice(5) + '@' + w + ':' + N(e.target) + '/' + N(e.relatedTarget) + (e.composed ? '' : '!')));
var toma = () => L.splice(0).join(' ');
</script>"#,
    );
    t.move_to(100, 20);
    t.js("toma()");
    let steps = [
        ((100, 50), "out@body:o/h over@ab:ab/o over@a:ab/o over@w:ab/o over@h:h/o over@body:h/o enter@h:h/o! enter@w:w/o! enter@a:a/o! enter@ab:ab/o!"),
        ((100, 90), "out@ab:ab/c out@a:ab/c out@w:ab/c leave@ab:ab/c! leave@a:a/c! over@c:c/ab over@w:c/ab enter@c:c/ab!"),
        (
            (50, 130),
            "out@c:c/l out@w:c/l out@h:h/l out@body:h/l leave@c:c/l! over@l:l/h over@s:l/c over@w:l/c over@h:l/h over@body:l/h enter@s:s/c! enter@l:l/h!",
        ),
        ((100, 20), "out@l:l/o out@s:l/o out@w:l/o out@h:l/o out@body:l/o leave@l:l/o! leave@s:s/o! leave@w:w/o! leave@h:h/o! over@body:o/l"),
    ];
    for ((x, y), want) in steps {
        t.move_to(x, y);
        assert_eq!(t.js("toma()"), want, "{x},{y}");
    }
}
