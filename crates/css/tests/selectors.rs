//! Selectores: analisis, serializacion, especificidad y comparacion con el DOM.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::*;
use rsm_dom::{Document, NodeId};

fn sel(text: &str) -> SelectorList {
    parse_selector_list(text).unwrap_or_else(|| panic!("selector invalido: {text}"))
}

fn ids(doc: &Document, nodes: &[NodeId]) -> Vec<String> {
    nodes.iter().map(|n| doc.attr(*n, "id").unwrap_or("?").to_string()).collect()
}

fn all(doc: &Document, selector: &str) -> Vec<String> {
    ids(doc, &query_selector_all(doc, &NoState, doc.root(), &sel(selector)))
}

fn all_with(doc: &Document, state: &dyn ElementState, selector: &str) -> Vec<String> {
    ids(doc, &query_selector_all(doc, state, doc.root(), &sel(selector)))
}

const TREE: &str = "<html id=html><body id=body>\
    <div id=d1 class='a b' title='Hola Mundo' lang=es-MX>\
      <p id=p1 class=a>uno</p><p id=p2></p><span id=s1 data-x='a-b'></span><p id=p3 class='b c'>tres</p>\
    </div>\
    <ul id=ul><li id=l1></li><li id=l2 class=sel></li><li id=l3></li><li id=l4 class=sel></li><li id=l5></li></ul>\
    </body></html>";

#[test]
fn round_trip_serialization() {
    for s in [
        "a",
        "*",
        "a.b#c",
        "a > b + c ~ d e",
        "[x]",
        "[x=\"y\"]",
        "[x~=\"y\" i]",
        "[x|=\"y\" s]",
        "[x^=\"y\"]",
        "[x$=\"y\"]",
        "[x*=\"y\"]",
        "a:hover:not(.b, #c)",
        ":is(a, b) > c",
        ":where(.a .b)",
        "a:has(> b, + c d)",
        "li:nth-child(2n+1)",
        "li:nth-child(-n+3)",
        "li:nth-last-child(odd of .x, .y)",
        "p:nth-of-type(3)",
        "a::before",
        "p::first-line",
        "input::placeholder",
        ":root",
        ":lang(es, en)",
        ":dir(rtl)",
        "a:focus-visible",
        "li:nth-child(n)",
        ".a\\:b",
        "#\\31 23",
    ] {
        let expected = match s {
            "li:nth-last-child(odd of .x, .y)" => "li:nth-last-child(2n+1 of .x, .y)",
            other => other,
        };
        assert_eq!(sel(s).to_css(), expected, "selector {s}");
    }
    assert_eq!(sel("A  >B,c").to_css(), "A > B, c");
    assert_eq!(sel("a:before").to_css(), "a::before");
    assert_eq!(sel(":nth-child( 2n + 1 )").to_css(), ":nth-child(2n+1)");
    assert_eq!(sel(":nth-child(even)").to_css(), ":nth-child(2n)");
}

#[test]
fn invalid_selectors() {
    for s in [
        "",
        "a,",
        ",a",
        "a >",
        "> a",
        "a..b",
        "a#",
        "[x=]",
        "[=x]",
        "a:unknown",
        "a::unknown",
        ":not()",
        ":has()",
        ":nth-child()",
        ":nth-child(2n+)",
        ":nth-child(n n)",
        "a b::before c",
        "::before:hover",
        ":has(a::before)",
        ":nth-of-type(2 of a)",
        "a!b",
        "[x=y z]",
        ":lang()",
        ":dir(up)",
        "unknown|a",
        "a:not(b,)",
        "#1abc",
    ] {
        assert!(parse_selector_list(s).is_none(), "deberia ser invalido: {s:?}");
    }
    // Al acabarse el texto, los bloques abiertos se dan por cerrados.
    assert_eq!(sel("[x").to_css(), "[x]");
    assert_eq!(sel(":not(a").to_css(), ":not(a)");
    // `:is()` y `:where()` toleran lo que no entienden.
    assert_eq!(sel(":is(a, :unknown, b!)").to_css(), ":is(a)");
    assert_eq!(sel(":where()").to_css(), ":where()");
    // Los pseudoelementos `-webkit-` desconocidos son validos.
    assert!(parse_selector_list("a::-webkit-scrollbar").is_some());
}

#[test]
fn specificity() {
    let spec = |s: &str| sel(s).0[0].specificity_parts();
    assert_eq!(spec("*"), (0, 0, 0));
    assert_eq!(spec("li"), (0, 0, 1));
    assert_eq!(spec("ul li"), (0, 0, 2));
    assert_eq!(spec("ul ol+li"), (0, 0, 3));
    assert_eq!(spec("h1 + *[rel=up]"), (0, 1, 1));
    assert_eq!(spec("ul ol li.red"), (0, 1, 3));
    assert_eq!(spec("li.red.level"), (0, 2, 1));
    assert_eq!(spec("#x34y"), (1, 0, 0));
    assert_eq!(spec("#s12:not(foo)"), (1, 0, 1));
    assert_eq!(spec(".foo :is(.bar, #baz)"), (1, 1, 0));
    assert_eq!(spec(":where(#a .b) c"), (0, 0, 1));
    assert_eq!(spec("a::before"), (0, 0, 2));
    assert_eq!(spec("a:hover"), (0, 1, 1));
    assert_eq!(spec(":has(#a, .b)"), (1, 0, 0));
    assert_eq!(spec(":nth-child(2n of .a, #b)"), (1, 1, 0));
    assert_eq!(spec(":nth-child(2n)"), (0, 1, 0));
}

#[test]
fn simple_and_compound_matching() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, "p"), ["p1", "p2", "p3"]);
    assert_eq!(all(&doc, ".a"), ["d1", "p1"]);
    assert_eq!(all(&doc, "p.a"), ["p1"]);
    assert_eq!(all(&doc, ".b.c"), ["p3"]);
    assert_eq!(all(&doc, "#p2"), ["p2"]);
    assert_eq!(all(&doc, "P"), ["p1", "p2", "p3"]);
    assert_eq!(all(&doc, ".A"), Vec::<String>::new());
    assert_eq!(all(&doc, "*").len(), 13);
    assert_eq!(all(&doc, "div, span, #l1"), ["d1", "s1", "l1"]);
}

#[test]
fn combinators() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, "div p"), ["p1", "p2", "p3"]);
    assert_eq!(all(&doc, "body > p"), Vec::<String>::new());
    assert_eq!(all(&doc, "div > p"), ["p1", "p2", "p3"]);
    assert_eq!(all(&doc, "p + p"), ["p2"]);
    assert_eq!(all(&doc, "p ~ p"), ["p2", "p3"]);
    assert_eq!(all(&doc, "span + p"), ["p3"]);
    assert_eq!(all(&doc, "html body .a > .a ~ span + .c"), ["p3"]);
    assert_eq!(all(&doc, "div ~ ul > li + li"), ["l2", "l3", "l4", "l5"]);
    // Hay que retroceder: el primer `div` candidato no siempre sirve.
    let doc = dom("<html><div class=x id=a><div id=b><div class=y id=c><span id=s></span></div></div></div></html>");
    assert_eq!(all(&doc, ".x > div .y span"), ["s"]);
    assert_eq!(all(&doc, ".x div > span"), ["s"]);
    assert_eq!(all(&doc, "div > div > div > div span"), Vec::<String>::new());
}

#[test]
fn attributes() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, "[title]"), ["d1"]);
    assert_eq!(all(&doc, "[title='Hola Mundo']"), ["d1"]);
    assert_eq!(all(&doc, "[title='hola mundo']"), Vec::<String>::new());
    assert_eq!(all(&doc, "[title='hola mundo' i]"), ["d1"]);
    assert_eq!(all(&doc, "[title~=Mundo]"), ["d1"]);
    assert_eq!(all(&doc, "[title^=Hol]"), ["d1"]);
    assert_eq!(all(&doc, "[title$=ndo]"), ["d1"]);
    assert_eq!(all(&doc, "[title*='a M']"), ["d1"]);
    assert_eq!(all(&doc, "[title*='']"), Vec::<String>::new());
    assert_eq!(all(&doc, "[lang|=es]"), ["d1"]);
    assert_eq!(all(&doc, "[data-x|=a]"), ["s1"]);
    assert_eq!(all(&doc, "[class~=b]"), ["d1", "p3"]);
    assert_eq!(all(&doc, "[TITLE]"), ["d1"]);
    // Ciertos atributos de HTML comparan su valor sin distinguir mayusculas.
    let doc = dom("<html><input id=i type=CHECKBOX><p id=p title=X></p></html>");
    assert_eq!(all(&doc, "[type=checkbox]"), ["i"]);
    assert_eq!(all(&doc, "[type=checkbox s]"), Vec::<String>::new());
    assert_eq!(all(&doc, "[title=x]"), Vec::<String>::new());
}

#[test]
fn logical_pseudo_classes() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, "p:not(.a)"), ["p2", "p3"]);
    assert_eq!(all(&doc, "p:not(.a, .c)"), ["p2"]);
    assert_eq!(all(&doc, ":is(p, span):not(:is(.a, .b))"), ["p2", "s1"]);
    assert_eq!(all(&doc, ":where(div, ul) > :is(.sel, .c)"), ["p3", "l2", "l4"]);
    assert_eq!(all(&doc, "p:not(div > .a)"), ["p2", "p3"]);
    assert_eq!(all(&doc, ":is(ul li, div p).a"), ["p1"]);
}

#[test]
fn has_pseudo_class() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, ":has(> .c)"), ["d1"]);
    assert_eq!(all(&doc, "body:has(.sel)"), ["body"]);
    assert_eq!(all(&doc, "div:has(.sel)"), Vec::<String>::new());
    assert_eq!(all(&doc, "p:has(+ span)"), ["p2"]);
    assert_eq!(all(&doc, "p:has(~ span)"), ["p1", "p2"]);
    assert_eq!(all(&doc, "li:has(+ .sel)"), ["l1", "l3"]);
    assert_eq!(all(&doc, "body:has(> div > span)"), ["body"]);
    assert_eq!(all(&doc, "html:has(> div > span)"), Vec::<String>::new());
    assert_eq!(all(&doc, "div:has(~ ul li.sel)"), ["d1"]);
    assert_eq!(all(&doc, "div:not(:has(em))"), ["d1"]);
    assert_eq!(all(&doc, ":has(p):has(span)"), ["html", "body", "d1"]);
    assert_eq!(all(&doc, "body:has(div:has(> .c))"), ["body"]);
}

#[test]
fn structural_pseudo_classes() {
    let doc = dom(TREE);
    assert_eq!(all(&doc, "li:first-child"), ["l1"]);
    assert_eq!(all(&doc, "li:last-child"), ["l5"]);
    assert_eq!(all(&doc, "li:nth-child(2)"), ["l2"]);
    assert_eq!(all(&doc, "li:nth-child(odd)"), ["l1", "l3", "l5"]);
    assert_eq!(all(&doc, "li:nth-child(2n)"), ["l2", "l4"]);
    assert_eq!(all(&doc, "li:nth-child(-n+2)"), ["l1", "l2"]);
    assert_eq!(all(&doc, "li:nth-child(n+4)"), ["l4", "l5"]);
    assert_eq!(all(&doc, "li:nth-last-child(2)"), ["l4"]);
    assert_eq!(all(&doc, "li:nth-child(0n+0)"), Vec::<String>::new());
    assert_eq!(all(&doc, "li:nth-child(1 of .sel)"), ["l2"]);
    assert_eq!(all(&doc, "li:nth-child(2 of .sel)"), ["l4"]);
    assert_eq!(all(&doc, "li:nth-last-child(1 of .sel)"), ["l4"]);
    assert_eq!(all(&doc, "li:nth-child(even of :not(.sel))"), ["l3"]);
    assert_eq!(all(&doc, "p:first-of-type"), ["p1"]);
    assert_eq!(all(&doc, "p:last-of-type"), ["p3"]);
    assert_eq!(all(&doc, "p:nth-of-type(2)"), ["p2"]);
    assert_eq!(all(&doc, "p:nth-last-of-type(1)"), ["p3"]);
    assert_eq!(all(&doc, "span:only-of-type"), ["s1"]);
    assert_eq!(all(&doc, "div > :only-child"), Vec::<String>::new());
    assert_eq!(all(&doc, ":root"), ["html"]);
    assert_eq!(all(&doc, "p:empty"), ["p2"]);
    assert_eq!(all(&doc, "body > :first-child"), ["d1"]);
    // El texto y los comentarios no cuentan como hermanos.
    let doc = dom("<html><div>texto<b id=b></b>mas</div></html>");
    assert_eq!(all(&doc, "b:only-child"), ["b"]);
}

#[test]
fn state_pseudo_classes_come_from_the_integrator() {
    let doc = dom("<html><a id=a href=x><b id=b></b></a><input id=i><button id=btn></button></html>");
    let mut st = States::default();
    st.0.insert(by_id(&doc, "a"), StateFlags::HOVER | StateFlags::FOCUS_WITHIN);
    st.0.insert(by_id(&doc, "b"), StateFlags::HOVER | StateFlags::ACTIVE);
    st.0.insert(by_id(&doc, "i"), StateFlags::FOCUS | StateFlags::FOCUS_VISIBLE | StateFlags::INVALID);
    assert_eq!(all_with(&doc, &st, ":hover"), ["a", "b"]);
    assert_eq!(all_with(&doc, &st, ":active"), ["b"]);
    assert_eq!(all_with(&doc, &st, ":focus"), ["i"]);
    assert_eq!(all_with(&doc, &st, ":focus-visible"), ["i"]);
    assert_eq!(all_with(&doc, &st, ":focus-within"), ["a"]);
    assert_eq!(all_with(&doc, &st, "a:hover > b:not(:focus)"), ["b"]);
    assert_eq!(all_with(&doc, &st, ":invalid"), ["i"]);
    assert_eq!(all_with(&doc, &st, ":valid"), ["btn"]);
    assert_eq!(all(&doc, ":hover"), Vec::<String>::new());
}

#[test]
fn form_pseudo_classes() {
    let doc = dom("<html><form>\
         <input id=c1 type=checkbox checked><input id=c2 type=checkbox><input id=r type=radio checked>\
         <input id=t required placeholder=p><input id=t2 value=v placeholder=p readonly>\
         <select id=s><option id=o1 selected></option><option id=o2></option></select>\
         <fieldset id=f disabled><legend id=lg><input id=in_legend></legend><input id=in_fs><button id=btn></button></fieldset>\
         <textarea id=ta disabled></textarea><div id=ce contenteditable><span id=ces></span></div>\
         <details id=dt open></details><progress id=pr></progress>\
         </form></html>");
    assert_eq!(all(&doc, ":checked"), ["c1", "r", "o1"]);
    assert_eq!(all(&doc, ":default"), ["c1", "r", "o1"]);
    assert_eq!(all(&doc, ":required"), ["t"]);
    assert_eq!(all(&doc, "input:optional"), ["c1", "c2", "r", "t2", "in_legend", "in_fs"]);
    assert_eq!(all(&doc, ":placeholder-shown"), ["t"]);
    assert_eq!(all(&doc, ":disabled"), ["f", "in_fs", "btn", "ta"]);
    assert_eq!(all(&doc, "input:enabled"), ["c1", "c2", "r", "t", "t2", "in_legend"]);
    assert_eq!(all(&doc, ":read-write"), ["t", "in_legend", "ce", "ces"]);
    assert_eq!(all(&doc, "input:read-only"), ["c1", "c2", "r", "t2", "in_fs"]);
    assert_eq!(all(&doc, ":open"), ["dt"]);
    assert_eq!(all(&doc, ":indeterminate"), ["pr"]);
    // El estado del integrador manda sobre los atributos.
    let mut st = States::default();
    st.0.insert(by_id(&doc, "c1"), StateFlags::CHECKED_DIRTY);
    st.0.insert(by_id(&doc, "c2"), StateFlags::CHECKED_DIRTY | StateFlags::CHECKED);
    st.0.insert(by_id(&doc, "t"), StateFlags::VALUE_DIRTY | StateFlags::HAS_VALUE);
    assert_eq!(all_with(&doc, &st, "input:checked"), ["c2", "r"]);
    assert_eq!(all_with(&doc, &st, ":placeholder-shown"), Vec::<String>::new());
}

#[test]
fn links_lang_and_dir() {
    let doc = dom("<html lang=en><a id=a1 href=x></a><a id=a2></a><area id=ar href=y>\
         <div id=d lang=es-MX dir=rtl><p id=p></p><p id=q lang=fr dir=ltr></p></div></html>");
    assert_eq!(all(&doc, ":link"), ["a1", "ar"]);
    assert_eq!(all(&doc, ":any-link"), ["a1", "ar"]);
    assert_eq!(all(&doc, "a:not(:link)"), ["a2"]);
    assert_eq!(all(&doc, ":lang(es)"), ["d", "p"]);
    assert_eq!(all(&doc, ":lang(es-MX, fr)"), ["d", "p", "q"]);
    assert_eq!(all(&doc, "p:lang(en)"), Vec::<String>::new());
    assert_eq!(all(&doc, ":dir(rtl)"), ["d", "p"]);
    assert_eq!(all(&doc, "p:dir(ltr)"), ["q"]);
}

#[test]
fn visited_is_never_visible_to_scripts() {
    let doc = dom("<html><a id=v href=x><b id=b></b></a><a id=u href=y></a></html>");
    let mut st = States::default();
    st.0.insert(by_id(&doc, "v"), StateFlags::VISITED);
    // Para los selectores de scripts todo enlace es `:link`, visitado o no.
    assert_eq!(all_with(&doc, &st, ":visited"), Vec::<String>::new());
    assert_eq!(all_with(&doc, &st, ":link"), ["v", "u"]);
    assert_eq!(all_with(&doc, &st, ":visited b, :not(:link) > b"), Vec::<String>::new());
    assert!(!matches(&doc, &st, by_id(&doc, "v"), &sel(":visited")));
    assert_eq!(closest(&doc, &st, by_id(&doc, "b"), &sel(":visited")), None);

    // El estilo computado tampoco lo revela; los colores de pintura si lo usan.
    let mut engine = StyleEngine::new(Device::default());
    engine.add_sheet(
        sheet(":link { color: rgb(0, 0, 255); width: 1px } :visited { color: rgb(255, 0, 0); width: 99px; background-color: rgba(0, 255, 0, 0.5) } :visited b { color: rgb(1, 2, 3) }"),
        Origin::Author,
    );
    engine.restyle(&doc, &st);
    let (v, u, b) = (by_id(&doc, "v"), by_id(&doc, "u"), by_id(&doc, "b"));
    assert_eq!(engine.style(v).unwrap().property_value("color"), "rgb(0, 0, 255)");
    assert_eq!(engine.style(v).unwrap().property_value("width"), "1px");
    assert_eq!(engine.style(b).unwrap().property_value("color"), "rgb(0, 0, 255)");
    assert_eq!(engine.computed_style(&doc, &st, v, None).unwrap().property_value("color"), "rgb(0, 0, 255)");
    let paint = engine.visited_colors(v).unwrap();
    assert_eq!(paint.color.to_rgba8(), [255, 0, 0, 255]);
    // El alfa sale del estilo normal: un fondo transparente sigue siendolo.
    assert_eq!(paint.background_color.to_rgba8(), [0, 255, 0, 0]);
    assert_eq!(engine.visited_colors(b).unwrap().color.to_rgba8(), [1, 2, 3, 255]);
    assert!(engine.visited_colors(u).is_none());
}

#[test]
fn query_api() {
    let doc = dom(TREE);
    let d1 = by_id(&doc, "d1");
    let p3 = by_id(&doc, "p3");
    assert_eq!(query_selector(&doc, &NoState, doc.root(), &sel("li.sel")), Some(by_id(&doc, "l2")));
    assert_eq!(query_selector(&doc, &NoState, d1, &sel("li")), None);
    // El elemento de partida no se incluye, pero si cuenta para los combinadores.
    assert_eq!(ids(&doc, &query_selector_all(&doc, &NoState, d1, &sel("div > p, div"))), ["p1", "p2", "p3"]);
    assert_eq!(ids(&doc, &query_selector_all(&doc, &NoState, d1, &sel(":scope > .a"))), ["p1"]);
    assert!(matches(&doc, &NoState, p3, &sel("div > .c")));
    assert!(!matches(&doc, &NoState, p3, &sel("div > .c::before")));
    assert_eq!(closest(&doc, &NoState, p3, &sel("p")), Some(p3));
    assert_eq!(closest(&doc, &NoState, p3, &sel("body, .a")), Some(d1));
    assert_eq!(closest(&doc, &NoState, p3, &sel("ul")), None);
}

/// Con listas largas se descartan selectores por las claves del elemento: el resultado es el de
/// buscar cada selector por separado.
#[test]
fn long_lists_match_the_union_of_their_selectors() {
    let parts = [
        "#p1",
        ".sel",
        "li:first-child",
        "[data-x]",
        "[TITLE]",
        "span",
        ".nada, .b.c",
        ":is(.a, #l3)",
        "div > p:not(.a)",
        "ul li + li.sel",
        "#ul > :last-child",
        "linearGradient",
        "foreignobject",
        "[lang|=es]",
        ".A",
    ];
    let svg = "<svg:svg><svg:linearGradient id=g></svg:linearGradient><svg:foreignObject id=fo></svg:foreignObject></svg:svg>";
    let mut doc = dom(&TREE.replace("</body>", &format!("{svg}</body>")));
    for quirks in [rsm_dom::QuirksMode::NoQuirks, rsm_dom::QuirksMode::Quirks] {
        doc.quirks_mode = quirks;
        let everything = all(&doc, "*");
        for from in 0..parts.len() {
            // Ventanas de la lista, para que cada selector sea a veces el unico que coincide.
            let chosen: Vec<&str> = parts.iter().cycle().skip(from).take(5).copied().collect();
            let singles: Vec<Vec<String>> = chosen.iter().map(|s| all(&doc, s)).collect();
            let union: Vec<String> = everything.iter().filter(|id| singles.iter().any(|m| m.contains(id))).cloned().collect();
            let list = chosen.join(", ");
            assert_eq!(all(&doc, &list), union, "{list}");
            let first = query_selector(&doc, &NoState, doc.root(), &sel(&list)).map(|n| ids(&doc, &[n]).remove(0));
            assert_eq!(first, union.first().cloned(), "{list}");
        }
    }
}

#[test]
fn quirks_mode_ignores_case_of_classes_and_ids() {
    let mut doc = dom("<html><p id=Uno class=Azul></p></html>");
    assert_eq!(all(&doc, ".azul, #uno"), Vec::<String>::new());
    doc.quirks_mode = rsm_dom::QuirksMode::Quirks;
    assert_eq!(all(&doc, ".azul"), ["Uno"]);
    assert_eq!(all(&doc, "#UNO"), ["Uno"]);
}

#[test]
fn namespaces() {
    let doc = dom("<html><a id=h></a><svg:svg id=s><svg:a id=sa></svg:a><svg:linearGradient id=g></svg:linearGradient></svg:svg></html>");
    assert_eq!(all(&doc, "a"), ["h", "sa"]);
    // Fuera de HTML los nombres distinguen mayusculas.
    assert_eq!(all(&doc, "lineargradient"), Vec::<String>::new());
    assert_eq!(all(&doc, "linearGradient"), ["g"]);
    assert_eq!(all(&doc, "*|a"), ["h", "sa"]);
    let (doc, e) = styled(
        "<html><a id=h></a><svg:svg><svg:a id=sa></svg:a></svg:svg></html>",
        "@namespace url(http://www.w3.org/1999/xhtml); @namespace svg url(http://www.w3.org/2000/svg);
         a { top: 1px } svg|a { left: 2px } *|a { right: 3px }",
    );
    assert_eq!((value(&doc, &e, "h", "top"), value(&doc, &e, "sa", "top")), ("1px".into(), "auto".into()));
    assert_eq!((value(&doc, &e, "h", "left"), value(&doc, &e, "sa", "left")), ("auto".into(), "2px".into()));
    assert_eq!((value(&doc, &e, "h", "right"), value(&doc, &e, "sa", "right")), ("3px".into(), "3px".into()));
}

#[test]
fn pseudo_elements_get_their_own_style() {
    let (doc, e) = styled(
        "<html><body><p id=p></p><li id=li></li><input id=i><q id=q></q></body></html>",
        "p::before { content: 'a' attr(title) counter(n); color: red } p::after { color: blue }
         li::marker { color: green } p::first-line { color: rgb(1, 1, 1) } #i::placeholder { top: 5px }
         p::selection { background: yellow } p::-webkit-scrollbar { top: 9px }",
    );
    let p = by_id(&doc, "p");
    let before = e.pseudo_style(p, PseudoElement::Before).unwrap();
    assert_eq!(before.property_value("content"), "\"a\" attr(title) counter(n)");
    assert_eq!(before.property_value("color"), "rgb(255, 0, 0)");
    assert_eq!(before.property_value("display"), "inline");
    // Sin `content`, `::after` no existe.
    assert!(e.pseudo_style(p, PseudoElement::After).is_none());
    assert_eq!(e.pseudo_style(p, PseudoElement::FirstLine).unwrap().property_value("color"), "rgb(1, 1, 1)");
    assert_eq!(e.pseudo_style(p, PseudoElement::Selection).unwrap().property_value("background-color"), "rgb(255, 255, 0)");
    assert_eq!(e.pseudo_style(by_id(&doc, "li"), PseudoElement::Marker).unwrap().property_value("color"), "rgb(0, 128, 0)");
    assert!(e.pseudo_style(p, PseudoElement::Marker).is_none());
    let ph = e.pseudo_style(by_id(&doc, "i"), PseudoElement::Placeholder).unwrap();
    assert_eq!(ph.property_value("top"), "5px");
    // La hoja del agente de usuario aporta las comillas de `q`.
    let q = e.pseudo_style(by_id(&doc, "q"), PseudoElement::Before).unwrap();
    assert_eq!(q.property_value("content"), "open-quote");
    assert_eq!(value(&doc, &e, "p", "top"), "auto");
}

#[test]
fn has_results_are_reused_within_a_pass() {
    // `A:has(...) ~ B` vuelve a mirar el `:has()` de cada hermano anterior para cada B: sin
    // guardar los resultados, la pasada agota su presupuesto de pasos y los ultimos B dejan de
    // coincidir (lo que colgaba Airbnb con `:is(:has(...)) ~ :is(...)`).
    let leaf = "<i></i>".repeat(400);
    let mut html = String::from("<html><body><div id=s0 class=s><b class=x><i></i></b></div>");
    for k in 1..300 {
        html.push_str(&format!("<div id=s{k} class=s><b>{leaf}</b></div>"));
    }
    html.push_str("</body></html>");
    let doc = dom(&html);
    let found = all(&doc, ".s:has(.x > *) ~ .s");
    assert_eq!(found.len(), 299);
    assert_eq!(found.last().map(String::as_str), Some("s299"));
}
