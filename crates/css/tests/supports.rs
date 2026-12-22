//! `CSS.supports()` y `@supports`, y lo que se puede insertar en cada sitio.
#![forbid(unsafe_code)]

use rsm_css::*;

#[test]
fn condition_and_bare_declaration() {
    for text in [
        "color: red",
        "(color: red)",
        "((color: red))",
        "(--x: )",
        "(--x:)",
        "display: grid !important",
        "(display: grid) and (color: red)",
        "selector(a) and (color: red)",
        "not selector(:frob)",
        "(selector(a))",
        "selector(a > b)",
        "selector(:has(a))",
        "selector(::before)",
        "selector(a:hover::after)",
        "selector(&)",
        "selector(& > a)",
        "selector(*|a)",
        "selector(::slotted(a))",
        "selector(:host(a))",
        "selector(::part(x))",
        "selector(:nth-child(1 of .a))",
        "font-format(woff2)",
        "at-rule(@media)",
        "at-rule(@layer)",
        "at-rule(@font-face)",
    ] {
        assert!(supports_condition(text), "{text}");
    }
    for text in [
        "selector(a, b)",
        "selector()",
        "selector(> a)",
        "selector(svg|a)",
        "selector(:frob)",
        "selector(:is(::before))",
        "selector(:is(.a, ::-foo))",
        "selector(:where(:frob))",
        "selector(::-webkit-foo)",
        "selector(::-moz-selection)",
        "selector(:-moz-focusring)",
        // Se analizan, pero aqui no tienen efecto.
        "selector(::first-line)",
        "selector(::first-letter)",
        "selector(::backdrop)",
        "selector(::-webkit-scrollbar)",
        "selector(video:playing)",
        "selector(:not(:paused))",
        "font-format(\"woff2\")",
        "font-tech(color-COLRv1)",
        "at-rule(@page)",
        "at-rule(@frob)",
        "at-rule(media)",
        "(display: grid) and",
        "(color: red) and (color: red) or (color: red)",
        "(a) b",
        "(--x: a; b)",
        "not-a-property: 1",
    ] {
        assert!(!supports_condition(text), "{text}");
    }
}

#[test]
fn property_and_value() {
    for (name, value) in [("color", "red"), ("COLOR", "RED"), ("color", "inherit"), ("width", "calc(1px + 2%)"), ("width", "var(--w)"), ("--x", "{ a; b }")] {
        assert!(supports_declaration(name, value), "{name}: {value}");
    }
    for (name, value) in
        [("color", "red !important"), ("color", "red;"), ("--x", ""), ("--y", "a;b"), (" color", "red"), ("not-a-prop", "inherit"), ("width", "banana")]
    {
        assert!(!supports_declaration(name, value), "{name}: {value}");
    }
}

#[test]
fn where_each_rule_may_be_inserted() {
    let sheet = StyleSheet::parse("@namespace svg url(http://www.w3.org/2000/svg);", ParseOptions::default());
    let outer = StyleSheet::parse(".p {}", ParseOptions::default());
    let CssRule::Style(style) = &outer.rules[0] else { panic!() };
    let (top, group, nested) = (None, Some(None), Some(Some(&style.selectors)));
    let parse = |text: &str, context| sheet.parse_rule(text, context, 0);
    // Los prefijos de `@namespace` de la hoja valen en lo que se inserta.
    assert!(parse("svg|a {}", top).is_ok());
    assert!(matches!(parse("@font-face {}", group), Ok(CssRule::FontFace(_))));
    assert!(matches!(parse("@layer a;", group), Ok(CssRule::LayerStatement(_))));
    assert_eq!(parse("@import 'a.css';", group), Err(CssError::Hierarchy));
    assert_eq!(parse("@namespace url(x);", group), Err(CssError::Hierarchy));
    assert_eq!(parse("color: red", group), Err(CssError::Syntax));
    assert_eq!(parse("@frob;", group), Err(CssError::Syntax));
    assert_eq!(parse("@keyframes k {}", nested), Err(CssError::Hierarchy));
    assert_eq!(parse("@layer a;", nested), Err(CssError::Syntax));
    assert!(matches!(parse("color: red", nested), Ok(CssRule::NestedDeclarations(b)) if b.css_text() == "color: rgb(255, 0, 0);"));
    assert!(matches!(parse("& a {}", nested), Ok(CssRule::Style(_))));
    assert!(matches!(parse("@media print { color: blue }", nested), Ok(CssRule::Media { rules, .. }) if rules.len() == 1));
    assert_eq!(parse("a {} b {}", nested), Err(CssError::Syntax));
}

#[test]
fn nested_rules_follow_the_new_selector_of_their_parent() {
    let mut sheet = StyleSheet::parse(".p { & b { top: 1px } @media print { & i { top: 2px } } }", ParseOptions::default());
    let CssRule::Style(rule) = &mut sheet.rules[0] else { panic!() };
    assert!(rule.set_selector_text(".q"));
    let CssRule::Style(child) = &rule.rules[0] else { panic!() };
    // Especificidad de `.q b`: la del `&` es la del selector nuevo.
    assert_eq!(child.selectors.0[0].specificity_parts(), (0, 1, 1));
    assert!(rule.set_selector_text("#id"));
    let CssRule::Style(child) = &rule.rules[0] else { panic!() };
    assert_eq!(child.selectors.0[0].specificity_parts(), (1, 0, 1));
    let CssRule::Media { rules, .. } = &rule.rules[1] else { panic!() };
    let CssRule::Style(inner) = &rules[0] else { panic!() };
    assert_eq!(inner.selectors.0[0].specificity_parts(), (1, 0, 1));
}

#[test]
fn keyframes_one_at_a_time() {
    let frame = Keyframe::parse("from, 50% { left: 1px }", &ParseOptions::default()).unwrap();
    assert_eq!(frame.key_text(), "0%, 50%");
    assert_eq!(frame.css_text(), "0%, 50% { left: 1px; }");
    assert!(Keyframe::parse("0% {} 1% {}", &ParseOptions::default()).is_none());
    assert!(Keyframe::parse("110% {}", &ParseOptions::default()).is_none());
    assert_eq!(parse_keyframe_selector("20%, to"), Some(vec![0.2, 1.0]));
    assert_eq!(parse_keyframe_selector("20"), None);
}
