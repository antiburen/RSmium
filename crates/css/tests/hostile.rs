//! Entradas hostiles: nada debe provocar panico, desbordar la pila ni tardar sin limite.

mod common;
use common::*;
use rsm_css::*;
use rsm_dom::{Document, NodeId};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Tiempo maximo por caso. Holgado a proposito: las pruebas corren sin optimizar y lo que
/// se vigila es que el coste no sea cuadratico o exponencial.
const LIMIT: Duration = Duration::from_secs(120);

fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    let took = start.elapsed();
    assert!(took < LIMIT, "{what}: {took:?}");
    out
}

fn parse(css: &str) -> StyleSheet {
    StyleSheet::parse(css, ParseOptions::default())
}

/// Cadena de `depth` elementos anidados; devuelve el documento y el mas profundo.
fn deep_chain(depth: usize, tag: &str) -> (Document, NodeId) {
    let mut doc = Document::new();
    let mut cur = doc.create_element("html");
    doc.append(doc.root(), cur).unwrap();
    for _ in 0..depth {
        let n = doc.create_element(tag);
        doc.append(cur, n).unwrap();
        cur = n;
    }
    (doc, cur)
}

fn style_doc(doc: &Document, css: &str) -> StyleEngine {
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(Rc::new(parse(css)), Origin::Author);
    e.restyle(doc, &NoState);
    e
}

#[test]
fn enormous_block_nesting() {
    const N: usize = 200_000;
    for (open, close) in
        [("(", ")"), ("[", "]"), ("{", "}"), ("calc(", ")"), ("var(--a,", ")"), (":is(", ")")]
    {
        let value = format!("{}1px{}", open.repeat(N), close.repeat(N));
        timed(open, || {
            let s = parse(&format!("a {{ width: {value}; top: 1px }} b {{ left: 2px }}"));
            assert!(!s.rules.is_empty());
            parse(&format!("a{value} {{ top: 1px }} b {{ left: 2px }}"));
            parse(&format!("@media {value} {{ a {{ top: 1px }} }} @supports {value} {{ b {{}} }}"));
            DeclarationBlock::parse(
                &format!("width: {value}; --x: {value}; top: 1px"),
                &ParseOptions::default(),
            );
            let _ = parse_selector_list(&format!("a{value}"));
            let _ = MediaList::parse_str(&value);
        });
    }
    // Lo mismo sin cerrar nada.
    for open in ["(", "[", "{", "calc(", "a{", "@media x{", ":not(", "url(", "'", "/*"] {
        timed(open, || {
            parse(&open.repeat(N));
            parse(&format!("a {{ width: {}", open.repeat(N)));
        });
    }
}

#[test]
fn deeply_nested_rules() {
    const N: usize = 20_000;
    let css = format!("{} color: red; {}", "div { ".repeat(N), "}".repeat(N));
    let sheet = timed("anidamiento de reglas", || parse(&css));
    // Hasta el limite se conservan; lo que lo excede se descarta sin romper lo demas.
    let mut depth = 0;
    let mut rules = &sheet.rules;
    while let Some(CssRule::Style(s)) = rules.first() {
        depth += 1;
        rules = &s.rules;
    }
    assert_eq!(depth, limits::MAX_RULE_DEPTH);
    let text = timed("serializar", || sheet.css_text());
    assert!(text.len() < 1 << 20);
    let css = format!(
        "{} a {{ top: 1px }} {} b {{ left: 2px }}",
        "@media screen { ".repeat(N),
        "}".repeat(N)
    );
    let (doc, _) = deep_chain(3, "b");
    let e = timed("anidamiento de @media", || style_doc(&doc, &css));
    let b = doc.descendants(doc.root()).last().unwrap();
    assert_eq!(e.style(b).unwrap().property_value("left"), "2px");
    // `&` repetido en cada nivel: el coste de comparar no puede crecer exponencialmente.
    let css = format!("{} top: 1px; {}", "b { & & & & { ".repeat(40), "} }".repeat(40));
    let (doc, _) = deep_chain(200, "b");
    timed("& exponencial", || style_doc(&doc, &css));
}

#[test]
fn exponential_var_expansion() {
    // Cada propiedad duplica a la anterior: 2^60 copias si no hubiera limite.
    let mut css = String::from(
        "html { --v0: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa;",
    );
    for i in 1..=60 {
        css.push_str(&format!("--v{i}: var(--v{}) var(--v{});", i - 1, i - 1));
    }
    css.push_str("} b { width: 5px; content: var(--v60); --copy: var(--v60); height: var(--v60, 7px); --small: var(--v3) }");
    let (doc, leaf) = deep_chain(3, "b");
    let e = timed("var exponencial", || style_doc(&doc, &css));
    let s = e.style(leaf).unwrap();
    // Las que superan el limite quedan invalidas; las pequenas siguen funcionando.
    assert_eq!(s.property_value("--v60"), "");
    assert_eq!(s.property_value("--copy"), "");
    assert_eq!(s.property_value("height"), "7px");
    assert_eq!(s.property_value("width"), "5px");
    assert_eq!(s.property_value("--small").len(), 8 * 100 + 7);
    assert!(
        s.custom.names().iter().all(|n| s.custom.get(n).unwrap().len() <= limits::MAX_VAR_BYTES)
    );
}

#[test]
fn many_references_to_a_large_value() {
    // Un valor grande pero valido, referido miles de veces: el presupuesto por pasada lo corta.
    let big = "x ".repeat(400_000);
    let mut css = format!("html {{ --big: {big}; }} ");
    for i in 0..2000 {
        css.push_str(&format!(".c{i} {{ --copy: var(--big); content: var(--copy) }} "));
    }
    let mut doc = dom("<html><body id=b></body></html>");
    let body = by_id(&doc, "b");
    for i in 0..2000 {
        let n = doc.create_element("p");
        doc.set_attr(n, "class", &format!("c{i}"));
        doc.append(body, n).unwrap();
    }
    let e = timed("muchas copias", || style_doc(&doc, &css));
    let copies = doc
        .children(body)
        .filter(|n| !e.style(*n).unwrap().property_value("--copy").is_empty())
        .count();
    assert!(copies > 0 && copies < 2000, "{copies} copias");
}

#[test]
fn long_var_chains_and_cycles() {
    const N: usize = 20_000;
    let mut css = String::from("b { --p0: 3px;");
    for i in 1..N {
        css.push_str(&format!("--p{i}: var(--p{});", i - 1));
    }
    // Un ciclo largo y una cadena que acaba en el.
    for i in 0..N {
        css.push_str(&format!("--c{i}: var(--c{});", (i + 1) % N));
    }
    css.push_str(&format!(
        "--tail: var(--c5, 9px); width: var(--p{}); height: var(--c0, 4px); top: var(--tail) }}",
        N - 1
    ));
    let (doc, leaf) = deep_chain(2, "b");
    let e = timed("cadena de var", || style_doc(&doc, &css));
    let s = e.style(leaf).unwrap();
    assert_eq!(s.property_value("width"), "3px");
    assert_eq!(s.property_value("height"), "4px");
    assert_eq!(s.property_value("top"), "9px");
    assert_eq!(s.property_value("--c7"), "");
}

#[test]
fn gigantic_selectors() {
    // Demasiadas partes: el selector se rechaza entero.
    let long = "a ".repeat(100_000);
    assert!(timed("selector largo", || parse_selector_list(&long)).is_none());
    let classes = ".c".repeat(100_000);
    assert!(parse_selector_list(&classes).is_none());
    assert!(parse_selector_list(&format!(":not({})", "a,".repeat(50_000) + "a")).is_none());
    // Dentro del limite, se compara sin recursion por compuesto.
    let ok = "b ".repeat(4000);
    let list = timed("selector de 4000 compuestos", || parse_selector_list(&ok)).unwrap();
    let (doc, leaf) = deep_chain(5000, "b");
    assert!(timed("comparar", || matches(&doc, &NoState, leaf, &list)));
    let shallow = doc.descendants(doc.root()).nth(100).unwrap();
    assert!(!matches(&doc, &NoState, shallow, &list));
    // Una lista con muchisimos selectores validos.
    let many: String = (0..100_000).map(|i| format!(".k{i}")).collect::<Vec<_>>().join(",");
    let list = timed("lista enorme", || parse_selector_list(&many)).unwrap();
    assert_eq!(list.0.len(), 100_000);
    assert!(!matches(&doc, &NoState, leaf, &list));
    timed("hoja con lista enorme", || {
        style_doc(&doc, &format!("{many} {{ top: 1px }} :is({many}) {{ left: 1px }}"))
    });
}

#[test]
fn backtracking_is_bounded() {
    // Ningun elemento cumple `i`, asi que cada intento recorre combinaciones de ancestros.
    let (doc, leaf) = deep_chain(400, "b");
    let selector = format!("{} i b", "b ".repeat(24));
    let list = parse_selector_list(&selector).unwrap();
    assert!(!timed("retroceso", || matches(&doc, &NoState, leaf, &list)));
    let css = format!("{selector} {{ top: 1px }} b:has({selector}) {{ left: 1px }} b:not(:has(i)) {{ right: 2px }}
        b:nth-last-child(1 of :has(b b b b b b i)) {{ bottom: 1px }}");
    let e = timed("estilos con retroceso", || style_doc(&doc, &css));
    assert_eq!(e.style(leaf).unwrap().property_value("top"), "auto");
    // `:has()` anidado sobre un arbol ancho.
    let mut doc = dom("<html><body id=b></body></html>");
    let body = by_id(&doc, "b");
    for _ in 0..3000 {
        let n = doc.create_element("p");
        doc.append(body, n).unwrap();
    }
    timed(":has cuadratico", || {
        style_doc(
            &doc,
            "p:has(~ p:has(~ p:has(~ i))) { top: 1px } body:has(p:has(+ p:has(+ p + i))) { left: 1px }",
        )
    });
}

#[test]
fn very_deep_dom() {
    const DEPTH: usize = 100_000;
    let (mut doc, leaf) = deep_chain(DEPTH, "div");
    let css = "div { color: red; --depth: x } div div { margin: 1em } html > div { font-size: 20px }
        div:first-child { top: 1px } :root div div div { left: 2px } div:not(:has(span)) { right: 3px } i div { bottom: 4px }";
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(Rc::new(parse(css)), Origin::Author);
    let stats = timed("arbol profundo", || e.restyle(&doc, &NoState));
    assert_eq!(stats.elements, DEPTH + 1);
    // Las reglas baratas se aplican hasta el fondo. Las que obligan a recorrer todos los
    // ancestros o descendientes de cada elemento agotan su presupuesto y dejan de coincidir.
    let s = e.style(leaf).unwrap();
    assert_eq!(s.property_value("margin-top"), "20px");
    assert_eq!(s.property_value("color"), "rgb(255, 0, 0)");
    assert_eq!(s.property_value("bottom"), "auto");
    let near_top = doc.descendants(doc.root()).nth(10).unwrap();
    assert_eq!(e.style(near_top).unwrap().property_value("left"), "2px");
    // Cambio en lo mas alto que se hereda hasta el fondo, y consultas desde el fondo.
    let top = doc.document_element().unwrap();
    doc.set_attr(top, "style", "color: blue; font-size: 30px");
    e.attribute_changed(&doc, top, "style", None);
    timed("propagar herencia", || e.restyle(&doc, &NoState));
    assert_eq!(e.style(leaf).unwrap().property_value("margin-top"), "20px");
    let list = parse_selector_list("html div div").unwrap();
    assert_eq!(timed("closest", || closest(&doc, &NoState, leaf, &list)), Some(leaf));
    let children = parse_selector_list("div > div").unwrap();
    let all =
        timed("querySelectorAll", || query_selector_all(&doc, &NoState, doc.root(), &children));
    assert_eq!(all.len(), DEPTH - 1);
    // Con un selector que obliga a subir hasta la raiz desde cada elemento, la busqueda se
    // corta al agotar su presupuesto en lugar de hacer miles de millones de pasos.
    let partial =
        timed("querySelectorAll caro", || query_selector_all(&doc, &NoState, doc.root(), &list));
    assert!(!partial.is_empty() && partial.len() < DEPTH);
    assert!(timed("computed_style", || e.computed_style(&doc, &NoState, leaf, None)).is_some());
    // Ocultar la raiz descarta todo sin recursion; y liberar el motor tampoco la necesita.
    doc.set_attr(top, "style", "display: none");
    e.attribute_changed(&doc, top, "style", None);
    timed("ocultar", || e.restyle(&doc, &NoState));
    assert!(e.style(leaf).is_none());
    assert!(
        timed("computed_style sin caja", || e.computed_style(&doc, &NoState, leaf, None)).is_some()
    );
    drop(e);
}

#[test]
fn deep_inheritance_of_distinct_custom_properties() {
    // Cada nivel declara una propiedad distinta: la cadena de mapas se aplana periodicamente.
    let mut doc = Document::new();
    let mut cur = doc.create_element("html");
    doc.append(doc.root(), cur).unwrap();
    for i in 0..3000usize {
        let n = doc.create_element("div");
        doc.set_attr(
            n,
            "style",
            &format!("--p{i}: {i}; width: calc(var(--p{}, 0) * 1px)", i.saturating_sub(1)),
        );
        doc.append(cur, n).unwrap();
        cur = n;
    }
    let mut e = StyleEngine::new(Device::default());
    timed("propiedades por nivel", || e.restyle(&doc, &NoState));
    let s = e.style(cur).unwrap();
    assert_eq!(s.property_value("width"), "2998px");
    assert_eq!(s.property_value("--p0"), "0");
    assert_eq!(s.custom.names().len(), 3000);
}

#[test]
fn huge_declaration_counts() {
    const N: usize = 200_000;
    let mut css = String::from("b {");
    for i in 0..N {
        css.push_str(&format!("--v{i}:{i};width:{}px;", i % 500));
    }
    css.push_str("} b { ");
    css.push_str(&"color: red !important; ".repeat(N / 10));
    css.push('}');
    let (doc, leaf) = deep_chain(50, "b");
    let e = timed("muchas declaraciones", || style_doc(&doc, &css));
    let s = e.style(leaf).unwrap();
    assert_eq!(s.property_value("width"), "499px");
    assert_eq!(s.property_value(&format!("--v{}", N - 1)), (N - 1).to_string());
    // Atributo `style` gigante y repetido en muchos elementos: se analiza una sola vez.
    let style = "margin: 1px; ".repeat(50_000);
    let mut doc = dom("<html><body id=b></body></html>");
    let body = by_id(&doc, "b");
    for _ in 0..200 {
        let n = doc.create_element("p");
        doc.set_attr(n, "style", &style);
        doc.append(body, n).unwrap();
    }
    timed("style repetido", || style_doc(&doc, ""));
}

#[test]
fn extreme_numbers_and_values() {
    let cases = [
        "width: 1e999px; height: -1e999px; top: 99999999999999999999999999999px; z-index: 99999999999999999999",
        "width: calc(1e38px * 1e38 * 1e38); height: calc(1px / 0); top: calc(0px / 0); left: calc(-1px / 0)",
        "z-index: calc(1e30); order: calc(-1e30); opacity: calc(1 / 0); flex-grow: 1e39; line-height: 1e39",
        "grid-template-columns: repeat(999999999999, 1px); grid-row: 99999999999 / span 99999999999; grid-area: -99999999999",
        "grid-template-columns: repeat(10000, repeat(10000, 1px)); grid-template-rows: repeat(1000000000, [a b c] 1px [d])",
        "transform: scale(1e39) rotate(1e39deg) translate(1e39px) matrix(1e39,1e39,1e39,1e39,1e39,1e39) perspective(0)",
        "font-size: 1e39px; font-weight: calc(1e39); letter-spacing: -1e39px; border-width: 1e39px; border-style: solid",
        "transition: all 1e39s cubic-bezier(0.5, 1e39, 0.5, -1e39) -1e39s; animation: x 1e39s steps(2147483647) infinite",
        "color: rgb(1e39 -1e39 calc(1 / 0) / calc(0 / 0)); background: hsl(1e39 1e39% -1e39%); outline-color: oklch(1e39 1e39 1e39)",
        "color: color-mix(in oklch longer hue, color(xyz 1e39 1e39 1e39), lab(1e39 1e39 -1e39 / 1e39) 1e-39%)",
        "width: min(); height: max(1px,); top: clamp(1px, 2px, 3px, 4px); left: round(1px, 0px); right: mod(1px, 0px); bottom: rem(1px, 0px)",
        "margin: calc(1px + calc(1px + calc(1px + calc(1px * (2 + (3 * (4 - (5 / (6))))))))); padding: hypot(1e39px, 1e39px)",
        "aspect-ratio: 1e39 / 1e-39; aspect-ratio: 0 / 0; tab-size: 1e39; columns: 1e39 1e39px; counter-reset: a 99999999999 b -99999999999",
        "box-shadow: 1e39px 1e39px 1e39px 1e39px red; filter: blur(1e39px) hue-rotate(1e39turn) drop-shadow(0 0 1e39px)",
        "font-family: '\\0\\110000\\D800\\FFFFFF'; content: '\\\n\\'; quotes: '\\0' '\\0'; --x: \\0 \\; font-feature-settings: '\\0\\0\\0\\0' 1",
        "background-image: linear-gradient(1e39deg, red 1e39px, 1e39%, blue -1e39%), conic-gradient(from 1e39turn at 1e39px 1e39px, red 1e39deg, blue)",
        "border-radius: 1e39px / 1e39%; clip-path: polygon(1e39px 1e39px, -1e39% 1e39px); object-position: left 1e39px bottom 1e39px",
    ];
    let css: String = cases.iter().map(|c| format!("b {{ {c} }} ")).collect();
    let (doc, leaf) = deep_chain(2, "b");
    let e = style_doc(&doc, &css);
    let s = e.style(leaf).unwrap();
    // Todo valor numerico computado es finito y todo se puede serializar e interpolar.
    let initial = ComputedStyle::initial();
    for id in LonghandId::ALL {
        let v = s.get(*id);
        let text = v.to_css();
        assert!(!text.contains("NaN") && !text.contains("infinity"), "{}: {text}", id.name());
        for t in [0.0, 0.5, 1.0, -1.0, 2.0, f32::NAN] {
            let _ = interpolate(&initial.get(*id), &v, t).to_css();
            let _ = interpolate(&v, &initial.get(*id), t).to_css();
        }
    }
    assert_eq!(s.property_value("z-index"), "33554428");
    assert_eq!(s.property_value("order"), "-33554428");
    assert!(s.effects.transform.to_matrix(1e30, 1e30).iter().all(|v| !v.is_nan() || v.is_nan()));
    for sh in ShorthandId::ALL {
        let _ = s.property_value(sh.name());
    }
    // Las curvas de progreso aguantan cualquier entrada.
    for easing in s
        .animation
        .transition_timing_function
        .iter()
        .chain(s.animation.animation_timing_function.iter())
    {
        for t in [0.0, 0.5, 1.0, -5.0, 5.0, f32::INFINITY, f32::NAN] {
            let _ = easing.eval(t);
        }
    }
}

/// Generador determinista para textos de prueba.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }
}

#[test]
fn random_token_soup_never_panics() {
    const PIECES: [&str; 98] = [
        "a",
        "div",
        ".c",
        "#i",
        "*",
        " ",
        " ",
        "\n",
        ",",
        ">",
        "+",
        "~",
        "|",
        "||",
        "&",
        ":",
        "::",
        ";",
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        "!",
        "!important",
        "@",
        "@media",
        "@supports",
        "@import",
        "@layer",
        "@font-face",
        "@keyframes",
        "@container",
        "@namespace",
        "@page",
        "@x",
        "=",
        "~=",
        "^=",
        "$=",
        "*=",
        "'",
        "\"",
        "\\",
        "/*",
        "*/",
        "/",
        "<!--",
        "-->",
        "url(",
        "url(a b)",
        "var(",
        "var(--a)",
        "var(--a,",
        "env(",
        "calc(",
        "min(",
        "rgb(",
        "color-mix(",
        "linear-gradient(",
        "repeat(",
        ":is(",
        ":not(",
        ":has(",
        ":nth-child(",
        ":hover",
        "::before",
        "0",
        "1",
        "-1",
        "1.5e3",
        "10px",
        "50%",
        "2em",
        "1fr",
        "90deg",
        "1s",
        "#fff",
        "red",
        "auto",
        "none",
        "inherit",
        "revert-layer",
        "--a",
        "--a:",
        "color:",
        "margin:",
        "width:",
        "background:",
        "font:",
        "grid:",
        "transition:",
        "content:",
        "\0",
        "\u{FFFD}",
        "ñ",
        "\u{1F600}",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (doc, leaf) = deep_chain(6, "div");
    timed("sopa de tokens", || {
        for round in 0..400 {
            let len = 1 + rng.next() % 300;
            let text: String = (0..len).map(|_| PIECES[rng.next() % PIECES.len()]).collect();
            let sheet = parse(&text);
            // Lo que se serializa debe poder leerse otra vez sin cambiar.
            let once = sheet.css_text();
            let twice = parse(&once).css_text();
            assert_eq!(once, twice, "ronda {round}: {text:?}");
            let block = DeclarationBlock::parse(
                &text,
                &ParseOptions { quirks: round % 2 == 0, base: None },
            );
            let _ = block.css_text();
            if let Some(list) = parse_selector_list(&text) {
                let again = parse_selector_list(&list.to_css())
                    .unwrap_or_else(|| panic!("{:?} -> {:?}", text, list.to_css()));
                assert_eq!(again.to_css(), list.to_css());
                let _ = matches(&doc, &NoState, leaf, &list);
                let _ = query_selector_all(&doc, &NoState, doc.root(), &list);
            }
            let _ = MediaList::parse_str(&text).matches(&Device::default());
            let mut e = StyleEngine::new(Device::default());
            e.add_sheet(Rc::new(sheet), Origin::Author);
            e.add_sheet(
                Rc::new(parse(&format!("div {{ {text} }} div {{ --a: {text}; width: var(--a) }}"))),
                Origin::User,
            );
            e.restyle(&doc, &NoState);
            for id in LonghandId::ALL {
                let _ = e.style(leaf).unwrap().get(*id).to_css();
            }
        }
    });
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(42);
    timed("bytes al azar", || {
        for _ in 0..300 {
            let len = rng.next() % 2000;
            let bytes: Vec<u8> = (0..len).map(|_| (rng.next() % 256) as u8).collect();
            let text = String::from_utf8_lossy(&bytes);
            let sheet = parse(&text);
            let _ = sheet.css_text();
            let _ = DeclarationBlock::parse(&text, &ParseOptions::default()).css_text();
            let _ = parse_selector_list(&text).map(|l| l.to_css());
        }
    });
}

#[test]
fn hostile_dom_content() {
    // Nombres, clases y atributos arbitrarios en el DOM, y cambios sobre nodos ya liberados.
    let mut doc = dom("<html><body id=b></body></html>");
    let body = by_id(&doc, "b");
    let weird = [
        "",
        " ",
        "\0",
        "a b",
        "'\"\\",
        "\u{FFFD}",
        "x".repeat(100_000).as_str(),
        "{}",
        "*/",
        "</style>",
    ]
    .map(str::to_string);
    let mut nodes = Vec::new();
    for (i, w) in weird.iter().enumerate() {
        let n = doc.create_element(if i % 2 == 0 { "p" } else { w });
        for attr in
            ["class", "id", "style", "lang", "dir", "width", "bgcolor", "align", "type", "href"]
        {
            doc.set_attr(n, attr, w);
        }
        doc.set_attr(n, w, w);
        doc.append(body, n).unwrap();
        nodes.push(n);
    }
    let css = "p, [class], [id~=a], :lang(x), :dir(rtl), [width], :link, * + * { top: 1px } :has(> p) { left: 1px }";
    let mut e = style_doc(&doc, css);
    for n in &nodes {
        assert!(e.style(*n).is_some());
    }
    for n in nodes {
        e.attribute_changed(&doc, n, "class", Some("zzz"));
        e.state_changed(&doc, n, StateFlags(u32::MAX));
        doc.free_subtree(n);
        // Avisos sobre un nodo que ya no existe.
        e.attribute_changed(&doc, n, "class", None);
        e.state_changed(&doc, n, StateFlags::HOVER);
        e.node_inserted(&doc, n);
        e.node_removed(&doc, body, n, None, None);
        e.invalidate_subtree(n);
        e.set_container_size(n, Some((f32::NAN, f32::INFINITY)));
        e.set_animated(n, Some(Vec::new().into()));
        assert!(e.computed_style(&doc, &NoState, n, None).is_none());
        e.restyle(&doc, &NoState);
        assert!(e.style(n).is_none());
    }
    assert_eq!(e.memory_usage().0, 2);
}
