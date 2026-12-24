//! Diferencial: lo que admite el camino rapido sale igual que por el parser completo, y lo que no
//! admite deja el documento como estaba.

use std::fmt::Write as _;

use rsm_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId, QuirksMode};

use super::fragment as fast;

fn dump(doc: &Document, node: NodeId, out: &mut String) {
    for child in doc.children(node) {
        match &doc.get(child).expect("nodo vivo").data {
            NodeData::Element(e) => {
                let _ = write!(out, "<{:?} {}", e.namespace, e.name.as_str());
                for Attribute { namespace, prefix, name, value } in &e.attributes {
                    let _ = write!(out, " {namespace:?} {prefix:?} {}={value:?}", name.as_str());
                }
                out.push('>');
                if let Some(contents) = e.template_contents {
                    out.push('[');
                    dump(doc, contents, out);
                    out.push(']');
                }
                dump(doc, child, out);
                out.push_str("</>");
            }
            NodeData::Text(t) => {
                let _ = write!(out, "{t:?}");
            }
            other => {
                let _ = write!(out, "{{{other:?}}}");
            }
        }
    }
}

/// Un contexto de cada clase: nombre y si va colgado de un `<form>`.
const CONTEXTS: &[(&str, bool)] = &[
    ("div", false),
    ("div", true),
    ("p", false),
    ("span", false),
    ("a", false),
    ("button", false),
    ("li", false),
    ("ul", false),
    ("ol", false),
    ("dl", false),
    ("dd", false),
    ("dt", false),
    ("h1", false),
    ("body", false),
    ("td", false),
    ("th", false),
    ("template", false),
    ("form", false),
    ("option", false),
    ("x-caja", false),
    ("label", false),
    ("section", false),
    ("select", false),
    ("optgroup", false),
    ("table", false),
    ("tbody", false),
    ("tr", false),
    ("caption", false),
    ("colgroup", false),
    ("textarea", false),
    ("title", false),
    ("style", false),
    ("script", false),
    ("pre", false),
    ("noscript", false),
    ("plaintext", false),
    ("iframe", false),
    ("html", false),
    ("head", false),
    ("br", false),
    ("img", false),
    ("input", false),
    ("svg svg", false),
    ("svg foreignObject", false),
    ("math mi", false),
];

fn context(doc: &mut Document, (name, in_form): (&str, bool)) -> NodeId {
    let element = if let Some(local) = name.strip_prefix("svg ") {
        Element::new(Namespace::Svg, local)
    } else if let Some(local) = name.strip_prefix("math ") {
        Element::new(Namespace::MathMl, local)
    } else {
        Element::new(Namespace::Html, name)
    };
    let node = doc.create(NodeData::Element(element));
    if in_form {
        let form = doc.create_element("form");
        let root = doc.root();
        let _ = doc.append(root, form);
        doc.append(form, node).expect("contexto en el form");
    }
    node
}

/// Generador con semilla (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }
}

const TAGS: &[&str] = &[
    "div",
    "div",
    "span",
    "span",
    "li",
    "li",
    "ul",
    "ol",
    "p",
    "a",
    "a",
    "b",
    "i",
    "em",
    "strong",
    "button",
    "h1",
    "h2",
    "h6",
    "dl",
    "dd",
    "dt",
    "section",
    "article",
    "nav",
    "header",
    "label",
    "code",
    "small",
    "x-caja",
    "my-el",
    "br",
    "img",
    "input",
    "hr",
    "wbr",
    "blockquote",
    "details",
    "summary",
    "figure",
    "fieldset",
    "font",
    "time",
    "menu",
    "dialog",
    "search",
    "legend",
    "address",
    "center",
    "u",
    "s",
    "tt",
    "big",
    "strike",
    "abbr",
    "acronym",
    "cite",
    "kbd",
    "samp",
    "var",
    "sub",
    "sup",
    "mark",
    "q",
    "dfn",
    "bdi",
    "bdo",
    "data",
    "output",
    "del",
    "ins",
    "aside",
    "footer",
    "main",
    "figcaption",
    "hgroup",
    "h3",
    "h4",
    "h5",
];

const ATTRS: &[&str] = &[
    "class",
    "id",
    "href",
    "title",
    "data-n",
    "aria-label",
    "onclick",
    "style",
    "name",
    "type",
    "value",
    "form",
    "xml:lang",
    "xmlns",
    "_x",
    ":k",
    "src",
    "alt",
];

const TEXTS: &[&str] = &["a", "hola mundo", " ", "  \n ", "\t", "ñ€😀", "x > y", "1=2", "\"'", "\u{feff}", "\u{c}", "\u{1}", "\u{fdd0}"];

/// Lo que no se admite, o solo a veces.
const NOISE: &[&str] = &[
    "&amp;",
    "&",
    "&nbsp",
    "\r",
    "\r\n",
    "\0",
    "<!--c-->",
    "<!-->",
    "<DIV>",
    "<Span>",
    "</P>",
    "</p>",
    "</br>",
    "</div>",
    "</span>",
    "</a>",
    "</li>",
    "<table>",
    "<tr>",
    "<td>",
    "<tbody>",
    "<caption>",
    "<col>",
    "<form>",
    "</form>",
    "<select>",
    "<option>",
    "<optgroup>",
    "<svg>",
    "</svg>",
    "<math>",
    "<mi>",
    "<script>x</script>",
    "<style>a{}</style>",
    "<textarea>",
    "<pre>\n",
    "<listing>",
    "<xmp>",
    "<plaintext>",
    "<template>",
    "</template>",
    "<image>",
    "<nobr>",
    "<noscript>",
    "<iframe>",
    "<object>",
    "<marquee>",
    "<applet>",
    "<body class=b>",
    "<html lang=a>",
    "<head>",
    "<frameset>",
    "<frame>",
    "<base href=x>",
    "<meta>",
    "<link>",
    "<title>t</title>",
    "<ruby>",
    "<rp>",
    "<rt>",
    "<button>",
    "<a>",
    "<li>",
    "<dd>",
    "<p>",
    "<h2>",
    "<div/>",
    "<br/>",
    "<span />",
    "<",
    "< a",
    ">",
    "</",
    "</ >",
    "<?x>",
    "<!DOCTYPE html>",
    "<![CDATA[x]]>",
    "<a b=c>",
    "<a b='c' b='d'>",
    "<a b=\"1\"c=\"2\">",
    "<p/x>",
    "<x-y is=\"z\">",
    "<annotation-xml>",
    "<font-face>",
    "<b>",
    "</b>",
    "<i>",
    "</i>",
    "<font>",
    "&lt",
    "&#65",
    "&#x41;",
    "&copy",
    "&notit;",
    "<p><p>",
    "<table><div>",
    "<select><div>",
    "</select>",
    "</table>",
    "<svg><p>",
    "<math><div>",
    "<template><p>",
    "<div a=\"<b>\">",
    "<div \"=1>",
    "<div a =  'x'  >",
    "<div a>",
    "=",
    "\"",
];

fn attributes(r: &mut Rng, out: &mut String) {
    for _ in 0..r.below(4).saturating_sub(r.below(3)) {
        out.push_str(r.pick(&[" ", " ", " ", "  ", "\n", "\t", "\u{c}"]));
        out.push_str(r.pick(ATTRS));
        match r.below(4) {
            0 => {}
            1 => {
                let _ = write!(out, "='{}'", r.pick(TEXTS).replace('\'', "\""));
            }
            _ => {
                let _ = write!(out, "=\"{}\"", r.pick(TEXTS).replace('"', "'"));
            }
        }
    }
}

fn element(r: &mut Rng, depth: usize, noise: usize, out: &mut String) {
    for _ in 0..r.below(4) + usize::from(depth == 0) {
        if r.below(100) < noise {
            out.push_str(r.pick(NOISE));
        }
        if depth > 4 || r.below(3) == 0 {
            out.push_str(r.pick(TEXTS));
            continue;
        }
        let tag = r.pick(TAGS);
        let _ = write!(out, "<{tag}");
        attributes(r, out);
        if matches!(tag, "br" | "img" | "input" | "hr" | "wbr") {
            out.push_str(r.pick(&[">", ">", "/>", " />"]));
            continue;
        }
        out.push('>');
        element(r, depth + 1, noise, out);
        if r.below(100) < noise {
            continue;
        }
        let _ = write!(out, "</{tag}{}>", r.pick(&["", "", "", " ", "\n"]));
    }
}

/// Compara `cases` fragmentos aleatorios; devuelve cuantos admitio el camino rapido.
fn differential(seed: u64, cases: usize, new_doc: fn() -> Document) -> usize {
    let mut r = Rng(seed);
    let mut accepted = 0;
    let mut doc = new_doc();
    let mut html = String::new();
    for case in 0..cases {
        if case % 512 == 0 {
            doc = new_doc();
            doc.quirks_mode = [QuirksMode::NoQuirks, QuirksMode::LimitedQuirks, QuirksMode::Quirks][r.below(3)];
        }
        // La mayoria en contextos admitidos; el ruido, de nada a mucho.
        let ctx = if r.below(2) == 0 { CONTEXTS[0] } else { CONTEXTS[r.below(CONTEXTS.len())] };
        let noise = [0, 0, 1, 4, 15, 40][r.below(6)];
        html.clear();
        element(&mut r, 0, noise, &mut html);
        let node = context(&mut doc, ctx);
        let before = (doc.len(), doc.version());
        let Some(quick) = fast(&mut doc, node, &html) else {
            assert_eq!((doc.len(), doc.version()), before, "rechazado pero con efectos: {ctx:?} {html:?}");
            continue;
        };
        accepted += 1;
        let full = crate::full_fragment(&mut doc, node, &html, false, false);
        let (mut a, mut b) = (String::new(), String::new());
        dump(&doc, quick, &mut a);
        dump(&doc, full, &mut b);
        assert_eq!(a, b, "caso {case} (semilla {seed}), contexto {ctx:?}: {html:?}");
    }
    accepted
}

#[test]
fn matches_the_full_parser() {
    let accepted = differential(0x9e37_79b9_7f4a_7c15, 40_000, Document::new);
    // Que la prueba no se quede sin casos que comparar.
    assert!(accepted > 8_000, "solo {accepted} admitidos");
}

#[test]
#[ignore = "pasada larga del diferencial del camino rapido de fragmentos"]
fn matches_the_full_parser_long() {
    for seed in 1..=200_u64 {
        differential(seed.wrapping_mul(0x2545_f491_4f6c_dd1d), 100_000, Document::new);
    }
}

/// Un documento XHTML (aqui solo llega `setHTMLUnsafe`; `innerHTML` usa el parser de XML).
fn xhtml() -> Document {
    let mut doc = Document::new();
    let root = doc.root();
    let source = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body/></html>";
    crate::parse_xml_into(&mut doc, crate::XmlParser::document(source, root)).expect("XHTML valido");
    doc
}

#[test]
fn matches_the_full_parser_in_an_xhtml_document() {
    assert!(differential(0x1234_5678_9abc_def1, 5_000, xhtml) > 1_000);
}

/// Lo corriente se admite; cada cosa que pide una correccion del arbol, no.
#[test]
fn accepts_plain_markup_and_nothing_else() {
    let mut doc = Document::new();
    let body = context(&mut doc, ("body", false));
    for html in [
        "",
        "solo texto",
        "<ul><li class=\"a\"><a href='/x' data-n=\"1\">uno</a></li>\n<li><b>dos</b><br></li></ul>",
        "<div><h2>t</h2><p>uno <em>dos</em></p><img src=\"a\" alt=\"\" /><x-caja hidden></x-caja></div>",
        "<ul><li><ul><li>dentro</li></ul></li></ul>",
        "<dl><dt>a</dt><dd><dl><dt>b</dt></dl></dd></dl>",
    ] {
        assert!(fast(&mut doc, body, html).is_some(), "{html:?}");
    }
    for html in [
        "a&amp;b",
        "a\rb",
        "a\0b",
        "<div title=\"&\"></div>",
        "<!-- c -->",
        "<DIV></DIV>",
        "<div Id=\"a\"></div>",
        "<div>",
        "<div></span>",
        "</p>",
        "</br>",
        "<div/>",
        "<div a=b></div>",
        "<div a=\"1\" a=\"2\"></div>",
        "<x-y is=\"z\"></x-y>",
        "<p><div></div></p>",
        "<p><ul></ul></p>",
        "<p><hr></p>",
        "<a><a></a></a>",
        "<a><span><a></a></span></a>",
        "<button><button></button></button>",
        "<li><li></li></li>",
        "<li><div><li></li></div></li>",
        "<dd><dt></dt></dd>",
        "<h1><h2></h2></h1>",
        "<table></table>",
        "<tr></tr>",
        "<form></form>",
        "<select></select>",
        "<option></option>",
        "<svg></svg>",
        "<math></math>",
        "<script></script>",
        "<style></style>",
        "<textarea></textarea>",
        "<pre></pre>",
        "<template></template>",
        "<image>",
        "<nobr></nobr>",
        "<body>",
        "<annotation-xml></annotation-xml>",
        "< div>",
        "<",
        "<div",
        "<div title=\"a></div>",
        &format!("{}{}", "<div>".repeat(70), "</div>".repeat(70)),
    ] {
        let before = (doc.len(), doc.version());
        assert!(fast(&mut doc, body, html).is_none(), "{html:?}");
        assert_eq!((doc.len(), doc.version()), before, "{html:?}");
    }
    for name in ["select", "table", "tr", "textarea", "style", "script", "title", "plaintext", "noscript", "html", "head", "svg svg", "math mi", "br"] {
        let node = context(&mut doc, (name, false));
        assert!(fast(&mut doc, node, "a").is_none(), "{name}");
    }
}
