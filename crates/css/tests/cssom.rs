//! CSSOM basico: leer, escribir y borrar declaraciones y reglas, y serializarlas.
#![forbid(unsafe_code)]

mod common;
use rsm_css::*;

fn block(text: &str) -> DeclarationBlock {
    DeclarationBlock::parse(text, &ParseOptions::default())
}

fn opts() -> ParseOptions {
    ParseOptions::default()
}

#[test]
fn style_attribute_parsing() {
    let b = block("color: red; ; margin: 1px 2px;; bogus; width: 10px !important; height");
    assert_eq!(b.css_text(), "color: rgb(255, 0, 0); margin: 1px 2px; width: 10px !important;");
    assert_eq!(b.len(), 6);
    assert_eq!(b.item(0).as_deref(), Some("color"));
    assert_eq!(b.item(1).as_deref(), Some("margin-top"));
    assert_eq!(b.item(6), None);
    // No admite reglas ni llaves: se saltan hasta el siguiente punto y coma.
    let b = block("a { color: red }; top: 1px; @media x { left: 2px } right: 3px; bottom: 4px");
    assert_eq!(b.css_text(), "top: 1px; bottom: 4px;");
    assert!(block("").is_empty());
    assert!(block("   /* nada */  ").is_empty());
}

#[test]
fn reading_properties() {
    let b = block("margin: 1px 2px 3px; color: RED; --x:  a  b ; border: 1px solid; width: 1em; top: var(--x)");
    assert_eq!(b.property_value("margin"), "1px 2px 3px");
    assert_eq!(b.property_value("margin-left"), "2px");
    assert_eq!(b.property_value("MARGIN-TOP"), "1px");
    assert_eq!(b.property_value("color"), "rgb(255, 0, 0)");
    assert_eq!(b.property_value("--x"), "a  b");
    assert_eq!(b.property_value("--X"), "");
    assert_eq!(b.property_value("border"), "1px solid");
    assert_eq!(b.property_value("border-top-style"), "solid");
    // Lo que depende del elemento conserva el texto original.
    assert_eq!(b.property_value("width"), "1em");
    assert_eq!(b.property_value("top"), "var(--x)");
    assert_eq!(b.property_value("padding"), "");
    assert_eq!(b.property_value("no-such-thing"), "");
    assert!(!b.property_is_important("margin"));
}

#[test]
fn shorthand_with_var_is_kept_whole() {
    let b = block("margin: var(--m) 2px; padding: 1px; padding-left: var(--p)");
    assert_eq!(b.property_value("margin"), "var(--m) 2px");
    assert_eq!(b.property_value("margin-top"), "");
    assert_eq!(b.property_value("padding"), "");
    assert_eq!(b.property_value("padding-left"), "var(--p)");
    assert_eq!(b.css_text(), "margin: var(--m) 2px; padding-top: 1px; padding-right: 1px; padding-bottom: 1px; padding-left: var(--p);");
}

#[test]
fn priorities() {
    let b = block("margin: 1px !important; margin-left: 2px; color: red !important");
    assert!(b.property_is_important("margin-top"));
    // Una declaracion normal posterior no pisa a una importante.
    assert_eq!(b.property_value("margin-left"), "1px");
    assert!(b.property_is_important("margin"));
    assert!(b.property_is_important("color"));
    assert_eq!(b.css_text(), "margin: 1px !important; color: rgb(255, 0, 0) !important;");
    let b = block("margin: 1px; margin-left: 2px !important");
    assert!(!b.property_is_important("margin"));
    assert_eq!(b.property_value("margin"), "");
    assert_eq!(b.css_text(), "margin-top: 1px; margin-right: 1px; margin-bottom: 1px; margin-left: 2px !important;");
}

#[test]
fn writing_properties() {
    let mut b = block("color: red");
    assert!(b.set_property("width", "10px", false, &opts()));
    assert!(b.set_property("margin", "1px 2px", true, &opts()));
    assert!(b.set_property("--theme", " dark ", false, &opts()));
    assert!(b.set_property("COLOR", "blue", false, &opts()));
    // Lo que ya estaba cambia en su sitio, como en Chrome.
    assert_eq!(b.css_text(), "color: rgb(0, 0, 255); width: 10px; margin: 1px 2px !important; --theme: dark;");
    // Valores invalidos o con `!important` dentro no cambian nada.
    assert!(!b.set_property("width", "banana", false, &opts()));
    assert!(!b.set_property("width", "5px !important", false, &opts()));
    assert!(!b.set_property("nonsense", "1", false, &opts()));
    assert!(!b.set_property("width", "1px; color: red", false, &opts()));
    assert_eq!(b.property_value("width"), "10px");
    // Reescribir cambia tambien la prioridad.
    assert!(b.set_property("margin-top", "5px", false, &opts()));
    assert!(!b.property_is_important("margin-top"));
    assert!(b.property_is_important("margin-left"));
    assert_eq!(b.property_value("margin"), "");
    // Un valor vacio elimina.
    assert!(b.set_property("width", "", false, &opts()));
    assert!(!b.set_property("width", "  ", false, &opts()));
    assert_eq!(b.property_value("width"), "");
}

/// Recorrer el bloque por indice poniendo cada declaracion como importante las alcanza todas:
/// cambiar una no la mueve.
#[test]
fn changing_every_declaration_by_index_reaches_them_all() {
    let mut b = block("display: flex; flex-direction: column; justify-content: center; width: 100%");
    for i in 0..b.len() {
        let name = b.item(i).unwrap();
        let value = b.property_value(&name);
        assert!(b.set_property(&name, &value, true, &opts()));
    }
    assert_eq!(b.css_text(), "display: flex !important; flex-direction: column !important; justify-content: center !important; width: 100% !important;");
}

/// Si detras de la propiedad cambiada hay una logica de su grupo (o al reves), pasa al final:
/// en su sitio no ganaria.
#[test]
fn a_changed_property_moves_past_its_logical_rival() {
    let mut b = block("margin-left: 1px; color: red; margin-inline-start: 2px; top: 1px");
    assert!(b.set_property("margin-left", "3px", false, &opts()));
    assert_eq!(b.css_text(), "color: rgb(255, 0, 0); margin-inline-start: 2px; top: 1px; margin-left: 3px;");
    assert!(b.set_property("margin-inline-start", "4px", false, &opts()));
    assert_eq!(b.css_text(), "color: rgb(255, 0, 0); top: 1px; margin-left: 3px; margin-inline-start: 4px;");
    // Una logica de otro grupo no compite.
    assert!(b.set_property("top", "5px", false, &opts()));
    assert!(b.set_property("color", "blue", false, &opts()));
    assert_eq!(b.css_text(), "color: rgb(0, 0, 255); top: 5px; margin-left: 3px; margin-inline-start: 4px;");
}

#[test]
fn removing_properties() {
    let mut b = block("margin: 1px 2px; color: red; --x: 1; border-top: 1px solid");
    assert_eq!(b.remove_property("margin-left").as_deref(), Some("2px"));
    assert_eq!(b.property_value("margin"), "");
    assert_eq!(b.property_value("margin-top"), "1px");
    assert_eq!(b.remove_property("margin").as_deref(), Some(""));
    assert_eq!(b.remove_property("margin"), None);
    assert_eq!(b.remove_property("--x").as_deref(), Some("1"));
    assert_eq!(b.remove_property("border-top").as_deref(), Some("1px solid"));
    assert_eq!(b.remove_property("unknown"), None);
    assert_eq!(b.css_text(), "color: rgb(255, 0, 0);");
}

#[test]
fn css_text_groups_shorthands() {
    for (input, expected) in [
        ("margin-top: 1px; margin-right: 2px; margin-bottom: 1px; margin-left: 2px", "margin: 1px 2px;"),
        ("border: 1px solid red", "border: 1px solid rgb(255, 0, 0);"),
        (
            "border: 1px solid red; border-left-width: 2px",
            "border-width: 1px 1px 1px 2px; border-style: solid; border-color: rgb(255, 0, 0); border-image: none;",
        ),
        ("overflow: hidden auto", "overflow: hidden auto;"),
        ("flex: 1", "flex: 1 1 0%;"),
        ("background: url(a.png) no-repeat", "background: url(\"a.png\") no-repeat;"),
        ("font: 12px/1.5 Arial", "font: 12px / 1.5 \"Arial\";"),
        ("transition: opacity 1s", "transition: opacity 1s ease 0s normal;"),
        ("all: unset", "all: unset;"),
        ("all: revert !important; color: red", "all: revert !important;"),
        ("all: initial; color: red", "display: initial; position: initial; float: initial;"),
        ("color: inherit; margin: inherit", "color: inherit; margin: inherit;"),
        ("margin: 0 auto; margin-top: inherit", "margin-right: auto; margin-bottom: 0px; margin-left: auto; margin-top: inherit;"),
        ("grid-area: a", "grid-area: a / a / a / a;"),
        ("inset: 0", "inset: 0px;"),
        ("--a: 1; --b: { x }", "--a: 1; --b: { x };"),
        ("white-space: nowrap", "white-space: nowrap;"),
    ] {
        let text = block(input).css_text();
        // Del bloque `all` parcialmente pisado solo se comprueba el comienzo.
        assert!(text == expected || (input.starts_with("all: initial") && text.starts_with(expected)), "{input} -> {text}");
    }
    // `all` abarca todas las propiedades salvo direction y unicode-bidi.
    let all = block("all: unset");
    assert_eq!(all.len(), LonghandId::ALL.len() - 2);
    assert_eq!(all.property_value("display"), "unset");
    assert_eq!(all.property_value("direction"), "");
}

#[test]
fn serialized_blocks_parse_back_to_the_same_block() {
    for input in [
        "color: red; margin: 1px 2px 3px 4px; background: url(a.png) center / cover no-repeat fixed, linear-gradient(to right, red, blue)",
        "font: italic bold 12px/2 'A B', serif; border: 2px dashed blue; border-radius: 1px 2px / 3px",
        "transform: translate(10px, 5%) rotate(30deg); filter: blur(2px) drop-shadow(1px 1px red); box-shadow: inset 0 0 1px 2px red",
        "grid-template: 'a b' 10px 'c d' / 1fr 2fr; grid-area: 1 / 2 / span 3 / x; gap: 1px 2px",
        "transition: all 1s ease-in, color 2s steps(3, start) 1s; animation: spin 1s linear infinite alternate",
        "content: 'x' counter(a, upper-roman) url(i.png); quotes: '<' '>'; list-style: square inside url(x.png)",
        "width: calc(100% - 2em); --v: calc( 1 + var(--w) ); height: var(--v); margin: var(--v) 0",
        "text-decoration: underline wavy red 2px; cursor: url(a.cur) 1 2, pointer; clip-path: inset(1px 2px round 3px)",
        "color: color-mix(in oklch, red 30%, blue); outline: 1px solid lab(50 10 -10 / 0.5)",
    ] {
        let once = block(input);
        let text = once.css_text();
        let twice = block(&text);
        assert_eq!(twice.css_text(), text, "no es estable: {input}");
        assert_eq!(once.len(), twice.len(), "{input}\n -> {text}");
    }
}

#[test]
fn rules_api() {
    let mut s = StyleSheet::parse("@import 'a.css'; a { top: 1px } b { top: 2px }", opts());
    assert_eq!(s.insert_rule("c { top: 3px }", 2), Ok(2));
    assert_eq!(s.insert_rule("d { top: 4px }", 4), Ok(4));
    assert_eq!(s.insert_rule("e { top: 5px }", 9), Err(CssError::IndexSize));
    // Texto invalido, vacio o con mas de una regla.
    assert_eq!(s.insert_rule("f {", 1), Ok(1));
    assert_eq!(s.insert_rule("", 1), Err(CssError::Syntax));
    assert_eq!(s.insert_rule("x! { }", 1), Err(CssError::Syntax));
    assert_eq!(s.insert_rule("g {} h {}", 1), Err(CssError::Syntax));
    // Nada puede ir antes de un `@import`, y un `@import` no puede ir tras otras reglas.
    assert_eq!(s.insert_rule("z { top: 0 }", 0), Err(CssError::Hierarchy));
    assert_eq!(s.insert_rule("@import 'b.css';", 3), Err(CssError::Hierarchy));
    // `@namespace` va tras los `@import`, y solo si aun no hay otras reglas.
    assert_eq!(s.insert_rule("@namespace x url(y);", 1), Err(CssError::State));
    assert_eq!(s.insert_rule("@namespace x url(y);", 0), Err(CssError::Hierarchy));
    assert_eq!(s.insert_rule("@import 'b.css';", 1), Ok(1));
    assert_eq!(s.delete_rule(2), Ok(()));
    assert_eq!(s.delete_rule(99), Err(CssError::IndexSize));
    let text: Vec<String> = s.rules.iter().map(CssRule::css_text).collect();
    assert_eq!(text, ["@import url(\"a.css\");", "@import url(\"b.css\");", "a { top: 1px; }", "c { top: 3px; }", "b { top: 2px; }", "d { top: 4px; }"]);
    let CssRule::Style(rule) = &mut s.rules[2] else { panic!() };
    assert!(rule.set_selector_text("a:hover, .x > y"));
    assert!(!rule.set_selector_text("a:::b"));
    rule.block_mut().remove_property("top");
    assert_eq!(s.rules[2].css_text(), "a:hover, .x > y { }");
}

#[test]
fn rule_serialization() {
    let css = "@namespace svg url(http://www.w3.org/2000/svg);
        @media screen and (min-width: 100px) { a { top: 1px } @supports (display: grid) { b { left: 2px } } }
        @layer base { c { color: red } } @layer;
        @font-face { font-family: \"X Y\"; src: url(x.woff2) format(\"woff2\"); font-weight: 400 700 }
        @container sidebar (min-width: 400px) { d { right: 3px } }
        @page :first { margin: 1in }
        @property --x { syntax: '<length>'; inherits: false; initial-value: 0px }
        .p { color: blue; &:hover { color: red } @media print { color: black } .q & { top: 0 } }";
    let sheet = StyleSheet::parse(css, opts());
    let text = sheet.css_text();
    assert_eq!(
        text,
        "@namespace svg url(\"http://www.w3.org/2000/svg\");
@media screen and (min-width: 100px) {
  a { top: 1px; }
  @supports (display: grid) {
    b { left: 2px; }
  }
}
@layer base {
  c { color: rgb(255, 0, 0); }
}
@font-face { font-family: \"X Y\"; src: url(x.woff2) format(\"woff2\"); font-weight: 400 700; }
@container sidebar (min-width: 400px) {
  d { right: 3px; }
}
@page :first { margin: 96px; }
@property --x { syntax: '<length>'; inherits: false; initial-value: 0px }
.p { color: rgb(0, 0, 255);
  &:hover { color: rgb(255, 0, 0); }
  @media print {
    color: rgb(0, 0, 0);
  }
  .q & { top: 0px; }
}
"
    );
    assert_eq!(StyleSheet::parse(&text, opts()).css_text(), text);
}

#[test]
fn computed_style_enumerates_custom_properties() {
    use common::*;
    let (doc, e) = styled("<html><body style='--a: 1; --b: 2'><p id=p style='--b: 3; --c: var(--a)'></p></body></html>", "");
    let style = e.style(by_id(&doc, "p")).unwrap();
    let mut names: Vec<String> = style.custom.names().iter().map(|n| n.to_string()).collect();
    names.sort();
    assert_eq!(names, ["--a", "--b", "--c"]);
    assert_eq!(style.custom.get("--b").map(|v| &**v), Some("3"));
    assert_eq!(style.property_value("--c"), "1");
}
