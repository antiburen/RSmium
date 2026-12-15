//! Analisis de hojas: estructura de reglas, recuperacion de errores y anidamiento.

mod common;
use common::*;
use rsm_css::*;

fn rules(css: &str) -> Vec<CssRule> {
    StyleSheet::parse(css, ParseOptions::default()).rules
}

fn style_rule(r: &CssRule) -> &StyleRule {
    match r {
        CssRule::Style(s) => s,
        other => panic!("se esperaba una regla de estilo: {other:?}"),
    }
}

#[test]
fn basic_rules_and_declarations() {
    let r = rules("a, b.c { color: red; margin: 0 } /* x */ #d > e { top: 1px }");
    assert_eq!(r.len(), 2);
    let first = style_rule(&r[0]);
    assert_eq!(first.selectors.to_css(), "a, b.c");
    assert_eq!(first.block.css_text(), "color: rgb(255, 0, 0); margin: 0px;");
    assert_eq!(style_rule(&r[1]).selectors.to_css(), "#d > e");
}

#[test]
fn invalid_declarations_are_dropped_individually() {
    let r = rules("a { color: red; colr: blue; width: -5px; color: 12; height: 3px; @x; top: }");
    assert_eq!(style_rule(&r[0]).block.css_text(), "color: rgb(255, 0, 0); height: 3px;");
}

#[test]
fn recovery_skips_whole_blocks_and_bad_tokens() {
    // El punto y coma dentro de parentesis o llaves no termina la declaracion invalida.
    let r = rules("a { color: (; top: 1px); left: 2px; right: {;}; bottom: 3px }");
    assert_eq!(style_rule(&r[0]).block.css_text(), "left: 2px; bottom: 3px;");
    // Una cadena rota invalida su declaracion, no la regla.
    let r = rules("a { content: 'x\n; color: red }\nb { top: 0 }");
    assert_eq!(r.len(), 2);
    assert_eq!(style_rule(&r[0]).block.css_text(), "color: rgb(255, 0, 0);");
}

#[test]
fn invalid_selector_drops_only_that_rule() {
    let r = rules("a { top: 1px } b:: { top: 2px } :unknown-thing { top: 3px } c { top: 4px }");
    assert_eq!(r.len(), 2);
    assert_eq!(style_rule(&r[1]).selectors.to_css(), "c");
    // Un selector invalido invalida toda su lista.
    assert_eq!(rules("a, b! { top: 1px } c {}").len(), 1);
}

#[test]
fn unclosed_constructs_at_end_of_file() {
    let r = rules("a { color: red; b { top: calc(1px + (2px");
    let a = style_rule(&r[0]);
    assert_eq!(a.block.css_text(), "color: rgb(255, 0, 0);");
    assert_eq!(style_rule(&a.rules[0]).block.css_text(), "top: 3px;");
    assert_eq!(rules("a { color: red").len(), 1);
    assert_eq!(rules("a { content: \"abc").len(), 1);
    assert_eq!(rules("@media screen { a { top: 0").len(), 1);
}

#[test]
fn stray_tokens_at_top_level() {
    // Un `}` suelto forma parte del preludio de la siguiente regla, que resulta invalida.
    let r = rules("} a { top: 1px } b { top: 2px }");
    assert_eq!(r.len(), 1);
    assert_eq!(style_rule(&r[0]).selectors.to_css(), "b");
    assert_eq!(rules("<!-- a { top: 1px } -->").len(), 1);
    assert_eq!(rules("; a { top: 1px }").len(), 0);
}

#[test]
fn important_and_duplicates() {
    let r = rules("a { color: red !important; color: blue; top: 1px; top: 2px ! IMPORTANT }");
    let b = &style_rule(&r[0]).block;
    assert_eq!(b.css_text(), "color: rgb(255, 0, 0) !important; top: 2px !important;");
    assert!(b.property_is_important("color"));
    // `!important` mal colocado invalida la declaracion.
    assert!(
        style_rule(&rules("a { color: red !important blue; top: !important }")[0]).block.is_empty()
    );
}

#[test]
fn at_rules_structure() {
    let r = rules(
        "@charset 'utf-8'; @import url(a.css) screen; @import 'b.css' layer(x.y) supports(display: grid);
         @namespace svg url(http://www.w3.org/2000/svg);
         @layer one, two.three;
         @media (min-width: 10px) { a { top: 0 } }
         @supports (display: grid) and (not (display: zzz)) { a { top: 0 } }
         @layer one { a { top: 0 } }
         @font-face { font-family: F; src: url(f.woff2) format('woff2'), local(Arial) }
         @keyframes spin { from { opacity: 0 } 50%, 75% { opacity: .5 } to { opacity: 1 } }
         @container card (width > 300px) { a { top: 0 } }
         @page :first { margin: 1in }
         @unknown foo { bar } @other baz;",
    );
    let names: Vec<&str> = r
        .iter()
        .map(|r| match r {
            CssRule::Import(_) => "import",
            CssRule::Namespace { .. } => "namespace",
            CssRule::LayerStatement(_) => "layer-statement",
            CssRule::Media { .. } => "media",
            CssRule::Supports { .. } => "supports",
            CssRule::Layer { .. } => "layer",
            CssRule::FontFace(_) => "font-face",
            CssRule::Keyframes(_) => "keyframes",
            CssRule::Container { .. } => "container",
            CssRule::Page { .. } => "page",
            CssRule::Unknown { .. } => "unknown",
            _ => "other",
        })
        .collect();
    assert_eq!(
        names,
        [
            "import",
            "import",
            "namespace",
            "layer-statement",
            "media",
            "supports",
            "layer",
            "font-face",
            "keyframes",
            "container",
            "page",
            "unknown",
            "unknown"
        ]
    );
    let CssRule::Import(imp) = &r[1] else { panic!() };
    assert_eq!(&*imp.url.url, "b.css");
    assert_eq!(imp.layer, Some(Some(vec!["x".into(), "y".into()])));
    assert_eq!(imp.supports, Some(true));
    let CssRule::Supports { enabled, .. } = &r[5] else { panic!() };
    assert!(enabled);
    let CssRule::Keyframes(k) = &r[8] else { panic!() };
    assert_eq!(&*k.name, "spin");
    assert_eq!(
        k.frames.iter().map(|f| f.offsets.clone()).collect::<Vec<_>>(),
        [vec![0.0], vec![0.5, 0.75], vec![1.0]]
    );
}

#[test]
fn import_must_come_first() {
    let r = rules("a { top: 0 } @import 'late.css'; @namespace x url(y);");
    assert!(matches!(r[1], CssRule::Unknown { .. }));
    assert!(matches!(r[2], CssRule::Unknown { .. }));
    // `@layer` en forma de sentencia si puede preceder a un `@import`.
    let r = rules("@layer a; @import 'ok.css';");
    assert!(matches!(r[1], CssRule::Import(_)));
}

#[test]
fn supports_conditions() {
    let on = |cond: &str| match &rules(&format!("@supports {cond} {{ a {{ top: 0 }} }}"))[0] {
        CssRule::Supports { enabled, .. } => *enabled,
        _ => panic!(),
    };
    assert!(on("(display: flex)"));
    assert!(!on("(display: flexx)"));
    assert!(on("not (display: flexx)"));
    assert!(on("(display: flexx) or (color: red)"));
    assert!(!on("(display: flex) and (color: redd)"));
    assert!(on("selector(a > b:has(c))"));
    assert!(!on("selector(a >)"));
    assert!(on("(--custom: anything at all)"));
    // Mezclar `and` y `or` sin parentesis es invalido; lo desconocido es falso.
    assert!(!on("(color: red) and (color: blue) or (color: green)"));
    assert!(!on("unknown-fn(x)"));
    assert!(!on("not unknown-fn(x)"));
}

#[test]
fn font_face_descriptors() {
    let r = rules(
        "@font-face { font-family: 'My Font'; src: url(a.woff2) format('woff2'), url(b.eot) format('embedded-opentype'), local('Arial Bold');
           font-weight: 100 900; font-style: italic; font-stretch: 75% 125%; unicode-range: U+0-7F, u+4??, U+1F600; font-display: swap }
         @font-face { font-family: NoSrc }",
    );
    assert_eq!(r.len(), 1);
    let CssRule::FontFace(f) = &r[0] else { panic!() };
    assert_eq!(&*f.family, "My Font");
    assert_eq!(f.sources.len(), 2);
    assert!(
        matches!(&f.sources[0], FontSource::Url { url, format: Some(fmt) } if &*url.url == "a.woff2" && &**fmt == "woff2")
    );
    assert!(matches!(&f.sources[1], FontSource::Local(n) if &**n == "Arial Bold"));
    assert_eq!(f.weight, (100.0, 900.0));
    assert_eq!(f.stretch, (75.0, 125.0));
    assert_eq!(f.unicode_range, [(0, 0x7f), (0x400, 0x4ff), (0x1f600, 0x1f600)]);
    assert_eq!(f.display, FontDisplay::Swap);
}

#[test]
fn nesting_basic() {
    let r = rules(
        ".card { color: red; &:hover { color: blue } .title { top: 1px } > p { top: 2px }
                 & + & { top: 3px } .x & { top: 4px } h1, h2 { top: 5px } }",
    );
    let card = style_rule(&r[0]);
    let sels: Vec<String> = card.rules.iter().map(|r| style_rule(r).selectors.to_css()).collect();
    assert_eq!(sels, ["&:hover", "& .title", "& > p", "& + &", ".x &", "& h1, & h2"]);
}

#[test]
fn nesting_declarations_vs_rules() {
    // `a:hover` parece una declaracion; al no serlo, se reinterpreta como regla.
    let r = rules(
        "div { color: red; a:hover { top: 1px } span { top: 2px } left: 3px; b:not(.x) { top: 4px } }",
    );
    let div = style_rule(&r[0]);
    assert_eq!(div.block.css_text(), "color: rgb(255, 0, 0);");
    assert_eq!(div.rules.len(), 4);
    assert_eq!(style_rule(&div.rules[0]).selectors.to_css(), "& a:hover");
    // Las declaraciones tras una regla anidada conservan su posicion en la cascada.
    assert!(
        matches!(&div.rules[2], CssRule::NestedDeclarations(b) if b.css_text() == "left: 3px;")
    );
    // Una declaracion invalida no arrastra a la regla siguiente.
    let r = rules("div { colr: red; a { top: 1px } }");
    assert_eq!(style_rule(&r[0]).rules.len(), 1);
}

#[test]
fn nesting_applies_through_conditional_groups() {
    let (doc, e) = styled(
        "<html><body><div class=a id=a><p id=p></p></div><div class='a b' id=ab></div></body></html>",
        ".a { top: 1px;
              @media (min-width: 1px) { left: 2px; p { left: 3px } }
              @media (min-width: 99999px) { right: 4px }
              &.b { top: 5px }
              @supports (display: grid) { & > p { right: 6px } } }",
    );
    assert_eq!(value(&doc, &e, "a", "top"), "1px");
    assert_eq!(value(&doc, &e, "a", "left"), "2px");
    assert_eq!(value(&doc, &e, "a", "right"), "auto");
    assert_eq!(value(&doc, &e, "p", "left"), "3px");
    assert_eq!(value(&doc, &e, "p", "right"), "6px");
    assert_eq!(value(&doc, &e, "ab", "top"), "5px");
}

#[test]
fn nested_specificity_uses_parent_list() {
    // `&` vale lo que el selector mas especifico de la lista padre, como `:is()`.
    let (doc, e) = styled(
        "<html><body><div class=a id=x><p id=p class=q></p></div></body></html>",
        "#zzz, .a { p { top: 1px } } .a .q.q { top: 2px }",
    );
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
}

#[test]
fn top_level_ampersand_is_scope() {
    let (doc, e) =
        styled("<html id=h><body id=b></body></html>", "& { top: 1px } & > body { left: 2px }");
    assert_eq!(value(&doc, &e, "h", "top"), "1px");
    assert_eq!(value(&doc, &e, "b", "left"), "2px");
}

#[test]
fn sheet_serialization_round_trips() {
    let css = "@import url(\"a.css\") screen;\n@media (min-width: 10px) {\n  a { top: 1px; }\n}\n.x { color: rgb(255, 0, 0);\n  & b { left: 2px; }\n}\n@keyframes k {\n  0% { opacity: 0; }\n  100% { opacity: 1; }\n}\n@layer a, b.c;\n";
    let sheet = StyleSheet::parse(css, ParseOptions::default());
    let text = sheet.css_text();
    assert_eq!(text, css);
    assert_eq!(StyleSheet::parse(&text, ParseOptions::default()).css_text(), text);
}
