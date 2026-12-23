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
    let (top, group, nested) = (RuleContext::Sheet, RuleContext::Group, RuleContext::Nested(&style.selectors));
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
    assert!(matches!(parse("color: red", nested), Ok(CssRule::NestedDeclarations(b)) if b.css_text() == "color: red;"));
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

/// Los nombres de otros motores, como en Chrome 159: ninguno de `-moz-`, y de `-webkit-` solo
/// los suyos.
#[test]
fn prefixed_names_are_the_ones_chrome_accepts() {
    for name in ["appearance", "box-shadow", "transform", "user-select", "animation", "mask-image", "text-emphasis-color"] {
        assert!(supports_declaration(&format!("-webkit-{name}"), "initial"), "{name}");
        assert!(!supports_declaration(&format!("-moz-{name}"), "initial"), "{name}");
    }
    for name in [
        "-webkit-column-rule-color",
        "-webkit-column-span",
        "-webkit-font-feature-settings",
        "-webkit-opacity",
        "-webkit-writing-mode",
        "-webkit-border-start",
        "-webkit-border-after-width",
        "-webkit-margin-before",
        "-webkit-logical-height",
        "-webkit-column-break-inside",
        "-webkit-line-break",
        "-webkit-mask-position-x",
        "-webkit-font-smoothing",
        "-webkit-text-size-adjust",
        "text-size-adjust",
        "-webkit-tap-highlight-color",
    ] {
        assert!(supports_declaration(name, "initial"), "{name}");
    }
    for name in [
        "-webkit-backdrop-filter",
        "-webkit-hyphens",
        "-webkit-tab-size",
        "-webkit-transform-box",
        "-webkit-transition-behavior",
        "line-clamp",
        "font-width",
        "mask-position-x",
    ] {
        assert!(!supports_declaration(name, "initial"), "{name}");
    }
    for (name, value) in [
        ("outline", "-webkit-focus-ring-color auto 5px"),
        ("outline-color", "-webkit-focus-ring-color"),
        ("font", "-webkit-small-control"),
        ("unicode-bidi", "-webkit-isolate-override"),
        ("cursor", "-webkit-image-set(url(a.png) 1x), pointer"),
        ("background-image", "-webkit-radial-gradient(center, circle cover, red, blue)"),
        ("background-image", "-webkit-repeating-radial-gradient(red, blue 10px)"),
        ("background-image", "-webkit-gradient(linear, left top, left bottom, from(red), to(blue))"),
        ("background-image", "-webkit-gradient(radial, 50% 50%, 0, 50% 50%, 100, from(red), color-stop(20%, blue))"),
        ("-webkit-font-smoothing", "subpixel-antialiased"),
        ("width", "-webkit-fill-available"),
    ] {
        assert!(supports_declaration(name, value), "{name}: {value}");
    }
    for (name, value) in [
        ("width", "-moz-calc(1px)"),
        ("width", "-moz-fit-content"),
        ("flex-basis", "-webkit-max-content"),
        ("text-align", "-moz-center"),
        ("user-select", "-moz-none"),
        ("user-select", "contain"),
        ("position", "-webkit-sticky"),
        ("cursor", "hand"),
        ("image-rendering", "optimizeSpeed"),
        ("white-space", "-webkit-pre-wrap"),
        ("background-image", "-moz-linear-gradient(red, blue)"),
        ("color", "-webkit-focus-ring-color"),
        ("border-color", "-webkit-focus-ring-color"),
        ("-webkit-font-smoothing", "grayscale"),
        ("text-size-adjust", "-5%"),
    ] {
        assert!(!supports_declaration(name, value), "{name}: {value}");
    }
}

#[test]
fn rules_with_prefixed_selectors_are_kept_or_dropped_as_in_chrome() {
    let kept = |css: &str| StyleSheet::parse(css, ParseOptions::default()).rules.iter().any(|r| !matches!(r, CssRule::Unknown { .. }));
    for css in [
        "a, ::-webkit-scrollbar-thumb:hover {}",
        "::-webkit-scrollbar:horizontal:hover {}",
        "::-webkit-anything:hover {}",
        "::-webkit-input-placeholder, a {}",
        "@-webkit-keyframes x { from { top: 0 } }",
    ] {
        assert!(kept(css), "{css}");
    }
    for css in [
        "a, ::-moz-selection {}",
        "a, :-moz-focusring {}",
        "::-moz-placeholder {}",
        "a:-moz-read-only {}",
        ":-moz-any(a) {}",
        "::-webkit-anything::before {}",
        "::-webkit-scrollbar:frob {}",
        "@-moz-keyframes x { from { top: 0 } }",
    ] {
        assert!(!kept(css), "{css}");
    }
}
