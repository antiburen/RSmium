//! `@scope`: alcance, limites, proximidad, raiz implicita, arboles de sombra y CSSOM. Los valores
//! esperados son los de Chrome.

#![forbid(unsafe_code)]

mod common;
use common::*;

/// Arbol de las pruebas: `.a` con `.b > .c#c`, un `.lim` con `.c#d`, un `.a` interior con `.c#e` y,
/// fuera, `.c#f`.
const TREE: &str = "<div class=a id=a><p class=b id=b><span class=c id=c>c</span></p><div class=lim id=lim><span class=c id=d>d</span></div><div class=a id=a2><span class=c id=e>e</span></div></div><span class=c id=f>f</span>";

/// El `z-index` calculado de cada `id`, separados por espacios.
fn z(t: &mut Test, ids: &str) -> String {
    let ids: Vec<String> = ids.split(' ').map(|id| format!("getComputedStyle(document.getElementById('{id}')).zIndex")).collect();
    t.js(&format!("[{}].join(' ')", ids.join(",")))
}

fn page(html: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html>{html}")).settle();
    t
}

fn tree(css: &str) -> Test {
    page(&format!("<style>* {{ position: relative }} {css}</style>{TREE}"))
}

#[test]
fn rules_reach_from_the_root_down_to_the_limits() {
    for (css, expected) in [
        ("@scope (.a) { .c { z-index: 1 } }", "1 1 1 auto"),
        ("@scope (.a) to (.lim) { .c { z-index: 1 } }", "1 auto 1 auto"),
        // El limite es relativo a la raiz: `.a` excluye al `.a` interior como raiz exterior, pero
        // este es raiz por si mismo.
        ("@scope (.a) to (.a) { .c { z-index: 1 } }", "1 1 1 auto"),
        ("@scope (.a) to (:scope) { .c { z-index: 1 } }", "auto auto auto auto"),
        ("@scope (.a) to (> .lim) { .c { z-index: 1 } }", "1 auto 1 auto"),
        ("@scope (.a) to (body .lim) { .c { z-index: 1 } }", "1 1 1 auto"),
        ("@scope (.a) { > .b > .c { z-index: 1 } }", "1 auto auto auto"),
        ("@scope (.b) { :scope .c { z-index: 1 } }", "1 auto auto auto"),
        ("@scope (.a) { .a .c { z-index: 1 } }", "auto auto 1 auto"),
        ("@scope (.a) { @scope (.lim) { .c { z-index: 1 } } }", "auto 1 auto auto"),
        ("@scope (.a) to (.lim) { @scope (.lim) { .c { z-index: 1 } } }", "auto auto auto auto"),
        (".a { @scope (.b) { .c { z-index: 1 } } }", "1 auto auto auto"),
    ] {
        assert_eq!(z(&mut tree(css), "c d e f"), expected, "{css}");
    }
}

#[test]
fn specificity_then_proximity_then_order() {
    for (css, expected) in [
        // `&` y las declaraciones sueltas no suman; `:scope`, como una clase.
        ("@scope (#a) { & .c { z-index: 1 } } .b .c { z-index: 2 }", "2"),
        ("@scope (#a) { :scope .c { z-index: 1 } } .c.c { z-index: 2 }", "1"),
        ("@scope (#a) { .c { z-index: 1 } } .c { z-index: 2 }", "1"),
        ("@scope (.b) { .c { z-index: 1 } } @scope (.a) { .c { z-index: 2 } }", "1"),
        ("@scope (.a) { .c { z-index: 2 } } @scope (.b) { .c { z-index: 1 } }", "1"),
        ("@scope (.a) { .b .c { z-index: 2 } } @scope (.b) { .c { z-index: 1 } }", "2"),
        ("@layer x, y; @layer x { @scope (.b) { .c { z-index: 1 } } } @layer y { .c { z-index: 2 } }", "2"),
    ] {
        assert_eq!(z(&mut tree(css), "c"), expected, "{css}");
    }
    // Las declaraciones sueltas van a la raiz, sin especificidad.
    let mut t = tree("@scope (.b) { z-index: 1; :where(&) { z-index: 2 } } @scope (.lim) { z-index: 3 } div { z-index: 4 }");
    assert_eq!(z(&mut t, "b lim"), "2 4");
}

#[test]
fn custom_properties_on_the_root_reach_the_page() {
    // El caso minimo de Zalando: sin `@scope` se perdia todo el espaciado.
    let mut t = page("<style>@scope (:root) { :scope { --m: 24px } } p { margin-left: var(--m) }</style><p>x");
    assert_eq!(t.js("getComputedStyle(document.querySelector('p')).marginLeft"), "24px");
}

#[test]
fn invalid_preludes_drop_the_whole_rule() {
    let mut t = page("<p>x");
    for bad in [
        "@scope (.a) .b {}",
        "@scope to {}",
        "@scope (.a) to () {}",
        "@scope () {}",
        "@scope (.a) junk {}",
        "@scope .a {}",
        "@scope (.a) to (.b) x {}",
        "@scope (.a) to {}",
        "@scope (::before) {}",
        "@scope (.a, !) {}",
        "@scope (.a);",
    ] {
        let n = t.js(&format!("var s = new CSSStyleSheet(); s.replaceSync({bad:?} + ' p {{}}'); s.cssRules.length"));
        assert_eq!(n, "1", "{bad}");
    }
    assert_eq!(t.js("CSS.supports('at-rule(@scope)') + ' ' + CSS.supports('selector(:scope > a)') + ' ' + CSS.supports('selector(&)')"), "true true true");
}

#[test]
fn the_implicit_root_is_where_the_sheet_is() {
    let style = "<style>@scope { :scope { z-index: 1 } b { z-index: 2 } } * { position: relative }</style>";
    let mut t = page(&format!("<div id=a>{style}<b id=x>x</b></div><div id=m></div><b id=y>y</b>"));
    assert_eq!(z(&mut t, "a x m y"), "1 2 auto auto");
    // Al mover el `<style>` se mueve la raiz.
    t.js("document.getElementById('m').appendChild(document.querySelector('style'))");
    assert_eq!(z(&mut t, "a x m y"), "auto auto 1 auto");
    // Dos textos iguales tienen cada uno su raiz; una hoja insertada despues, tambien.
    let mut t = page("<div><style>@scope { b { z-index: 3; position: relative } }</style><b id=x>x</b></div><div id=m><b id=y>y</b></div><b id=z>z</b>");
    assert_eq!(z(&mut t, "x y z"), "3 auto auto");
    t.js("var s = document.createElement('style'); s.textContent = '@scope { b { z-index: 3; position: relative } }'; document.getElementById('m').appendChild(s)");
    assert_eq!(z(&mut t, "x y z"), "3 3 auto");
    // Una hoja construida no tiene duenio: su raiz es la del documento (asi lo dicen la norma y
    // WPT; Chrome no la aplica).
    t.js("var c = new CSSStyleSheet(); c.replaceSync('@scope { b { z-index: 4 } :scope > body { z-index: 6; position: relative } }'); document.adoptedStyleSheets = [c]");
    assert_eq!(z(&mut t, "z"), "4");
    assert_eq!(t.js("getComputedStyle(document.body).zIndex"), "6");
    t.js("document.adoptedStyleSheets = []");
    assert_eq!(z(&mut t, "z"), "auto");
}

#[test]
fn shadow_trees_scope_from_their_host() {
    let rules = ":scope { z-index: 5; position: relative } .c { z-index: 6; position: relative }";
    let attach = "var h = document.getElementById('h'), r = h.attachShadow({mode: 'open'});";
    let read = "[getComputedStyle(h).zIndex, getComputedStyle(r.querySelector('.c')).zIndex].join(' ')";
    for start in ["", "(:host)"] {
        let mut t = page("<div id=h class=k></div>");
        t.js(&format!("{attach} r.innerHTML = '<style>@scope {start} {{ {rules} }}</style><span class=c>c</span>'"));
        assert_eq!(t.js(read), "5 6", "{start}");
    }
    // Adoptada en la sombra, desde el anfitrion; el anfitrion solo cumple `:host` y `:scope`.
    let mut t = page("<div id=h class=k></div>");
    t.js(&format!(
        "{attach} var s = new CSSStyleSheet(); s.replaceSync('@scope {{ {rules} }}'); r.innerHTML = '<span class=c>c</span>'; r.adoptedStyleSheets = [s]"
    ));
    assert_eq!(t.js(read), "5 6");
    let mut t = page("<div id=h class=k></div>");
    t.js(&format!("{attach} r.innerHTML = '<style>@scope (.k) {{ {rules} }} @scope (:host) {{ :scope.k {{ z-index: 7 }} }}</style><span class=c>c</span>'"));
    assert_eq!(t.js(read), "auto auto");
    // Un `<style>` mas adentro: su raiz es su padre.
    let mut t = page("<div id=h></div>");
    t.js(&format!("{attach} r.innerHTML = '<div id=w><style>@scope {{ {rules} }}</style><span class=c>c</span></div><span class=c id=o>o</span>'"));
    assert_eq!(
        t.js("[r.getElementById('w'), r.querySelector('.c'), r.getElementById('o'), h].map(e => getComputedStyle(e).zIndex).join(' ')"),
        "5 6 auto auto"
    );
}

/// La hoja de un `<link>` en la sombra tiene su propia raiz y no corre la de las que la siguen.
#[test]
fn a_linked_sheet_in_a_shadow_tree_has_its_own_root() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "@scope { .c { z-index: 1; position: relative } }");
    t.load(
        "<!DOCTYPE html><div id=h><template shadowrootmode=open><div><link rel=stylesheet href=a.css><i class=c id=a>a</i></div>\
         <div><style>@scope { .c { z-index: 2; position: relative } }</style><i class=c id=b>b</i></div><i class=c id=o>o</i></template></div>",
    );
    t.settle();
    assert_eq!(t.js("['a', 'b', 'o'].map(i => getComputedStyle(h.shadowRoot.getElementById(i)).zIndex).join(' ')"), "1 2 auto");
}

#[test]
fn entering_and_leaving_a_scope_restyles() {
    let mut t = tree("@scope (.on) to (.off) { .c { z-index: 1 } }");
    for (change, expected) in [
        ("a.classList.add('on')", "1 1"),
        ("b.classList.add('off')", "auto 1"),
        ("b.classList.remove('off'); d.parentNode.classList.add('off')", "1 auto"),
        ("a.classList.remove('on')", "auto auto"),
        ("document.body.classList.add('on')", "1 auto"),
        ("document.body.classList.remove('on'); b.classList.add('on')", "1 auto"),
    ] {
        t.js(&format!("var a = document.getElementById('a'), b = document.getElementById('b'), d = document.getElementById('d'); {change}"));
        assert_eq!(z(&mut t, "c d"), expected, "{change}");
    }
}

#[test]
fn cssom_reads_and_writes_scope_rules() {
    let mut t =
        page("<style>@scope (.a, .z) to (.lim > *) { .c { color: red; } :scope { top: 0px; } & p { left: 0px; } > q { right: 0px; } color: blue; }</style>");
    t.js("var s = document.styleSheets[0], r = s.cssRules[0]");
    assert_eq!(t.js("[r.constructor.name, r instanceof CSSGroupingRule, r.type, r.start, r.end].join(';')"), "CSSScopeRule;true;0;.a, .z;.lim > *");
    assert_eq!(
        t.js("r.cssText"),
        "@scope (.a, .z) to (.lim > *) {\n  .c { color: red; }\n  :scope { top: 0px; }\n  & p { left: 0px; }\n  > q { right: 0px; }\n  color: blue;\n}"
    );
    assert_eq!(t.js("Array.from(r.cssRules, x => x.constructor.name).join()"), "CSSStyleRule,CSSStyleRule,CSSStyleRule,CSSStyleRule,CSSNestedDeclarations");
    t.js("r.insertRule('> .b { top: 0px }', 0); r.insertRule('color: green;', 0); r.cssRules[1].selectorText = '~ x'");
    assert_eq!(t.js("r.cssRules[0].cssText + ' ' + r.cssRules[1].selectorText"), "color: green; ~ x");
    t.js("s.insertRule('@scope {}', 0); s.insertRule('@scope to (.x) {}', 1); s.insertRule('.a { @scope (.b, > .d) to (> .f) { color: red; } }', 2)");
    assert_eq!(t.js("[s.cssRules[0].start, s.cssRules[0].end, s.cssRules[0].cssText, s.cssRules[1].end].join(';')"), ";;@scope {\n};.x");
    assert_eq!(t.js("s.cssRules[0].start === null && s.cssRules[0].end === null"), "true");
    assert_eq!(t.js("var n = s.cssRules[2].cssRules[0]; [n.start, n.end].join(';')"), "& .b, & > .d;> .f");
    assert_eq!(t.js("s.cssRules[2].selectorText = '.q'; n.start"), "& .b, & > .d");
}

#[test]
fn a_removed_style_stops_applying_at_once() {
    let mut t = page("<div id=w><style>@scope (body) { p { z-index: 1; position: relative } }</style></div><p id=p></p>");
    let read = "[getComputedStyle(p).zIndex, document.styleSheets.length].join(' ')";
    assert_eq!(t.js(&format!("var p = document.getElementById('p'), w = document.getElementById('w'); w.remove(); {read}")), "auto 0");
    assert_eq!(t.js(&format!("document.body.appendChild(w); {read}")), "1 1");
    assert_eq!(t.js(&format!("var s = w.firstChild; s.remove(); var a = {read}; document.body.appendChild(s); a + ' ' + {read}")), "auto 0 1 1");
}

#[test]
fn a_scope_on_the_host_reaches_it_through_nesting_and_is() {
    let mut t = page("<div id=a></div><div id=b></div>");
    let script = "var z = ['a', 'b'].map(function (id) { var h = document.getElementById(id), r = h.attachShadow({mode: 'open'}); \
        r.innerHTML = '<style>@scope (:host) { ' + (id == 'a' ? ':scope { & { z-index: 1 } }' : ':is(:scope, .x) { z-index: 2 }') + ' }</style><p class=x></p>'; \
        return [getComputedStyle(h).zIndex, getComputedStyle(r.querySelector('p')).zIndex].join(' '); }); z.join(' ')";
    assert_eq!(t.js(script), "1 auto 2 2");
}
