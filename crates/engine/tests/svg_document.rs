//! SVG: los `<style>` de dentro de un `<svg>` y los documentos `.svg` sueltos. Los valores
//! esperados son los de Chrome.

#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn a_style_inside_inline_svg_applies_to_the_whole_document() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><p id=p class=a>x</p><svg width=20 height=20><defs><style>.a { z-index: 3; position: relative } rect { fill: rgb(0, 128, 0) }</style></defs><rect id=r width=10 height=10 /></svg>",
    )
    .settle();
    let read = "var cs = function (e) { return getComputedStyle(e) }; [cs(p).zIndex, cs(r).fill, document.styleSheets.length].join(' | ')";
    assert_eq!(t.js(&format!("var p = document.getElementById('p'), r = document.getElementById('r'); {read}")), "3 | rgb(0, 128, 0) | 1");
    let script =
        "var s = document.querySelector('style'); [s instanceof SVGStyleElement, s.sheet.cssRules.length, s.sheet.ownerNode === s, s.media, s.type].join(' ')";
    assert_eq!(t.js(script), "true 2 true  ");
    // Cambiar su texto, quitarlo y crear otro por script.
    assert_eq!(t.js("s.textContent = '.a { z-index: 4; position: relative }'; [cs(p).zIndex, cs(r).fill].join(' ')"), "4 rgb(0, 0, 0)");
    assert_eq!(t.js("s.firstChild.data = '.a { z-index: 5; position: relative }'; cs(p).zIndex"), "5");
    assert_eq!(t.js("s.remove(); [cs(p).zIndex, document.styleSheets.length].join(' ')"), "auto 0");
    let script = "var n = document.createElementNS('http://www.w3.org/2000/svg', 'style'); n.textContent = '.a { z-index: 6; position: relative }'; \
        document.querySelector('svg').appendChild(n); [cs(p).zIndex, n.sheet.cssRules.length].join(' ')";
    assert_eq!(t.js(script), "6 1");
}

#[test]
fn a_style_inside_svg_in_a_shadow_tree_stays_there() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><p class=a id=out>x</p><div id=h></div>").settle();
    let script = "var r = document.getElementById('h').attachShadow({mode: 'open'}); \
        r.innerHTML = '<svg><style>.a { z-index: 2; position: relative }</style></svg><p class=a>y</p>'; \
        [getComputedStyle(r.querySelector('p')).zIndex, getComputedStyle(document.getElementById('out')).zIndex].join(' ')";
    assert_eq!(t.js(script), "2 auto");
}

#[test]
fn a_blocked_style_inside_svg_does_not_apply() {
    let mut t = Test::scripted();
    t.headers.push(("content-security-policy".into(), "style-src 'none'".into()));
    t.load("<!DOCTYPE html><p class=a id=p>x</p><svg><style>.a { z-index: 2; position: relative }</style></svg>").settle();
    assert_eq!(t.js("getComputedStyle(document.getElementById('p')).zIndex"), "auto");
}

const URL: &str = "https://example.test/dir/a.svg";

fn svg(t: &mut Test, body: &str) {
    t.load_as(URL, "image/svg+xml", body.as_bytes()).settle();
}

#[test]
fn an_svg_file_is_an_xml_document_with_its_styles_and_scripts() {
    let mut t = Test::scripted();
    t.resource(
        "https://example.test/dir/out.js",
        "text/javascript",
        "out = [document.getElementById('r') !== null, document.getElementById('later') === null].join(' ')",
    );
    t.resource("https://example.test/dir/a.css", "text/css", "#c { fill: rgb(0, 0, 255) }");
    svg(
        &mut t,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<?xml-stylesheet href=\"a.css\" type=\"text/css\"?>\n\
         <!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\" [ <!ENTITY green \"rgb(0, 128, 0)\"> ]>\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" onload=\"loaded = evt.type + ' ' + (event === evt)\">\n\
         <title>  Una   figura </title>\n<style><![CDATA[ rect { fill: &green; } #r { fill: rgb(0, 128, 0) } ]]></style>\n\
         <rect id=\"r\" x=\"10\" y=\"20\" width=\"30\" height=\"40\"/>\n<circle id=\"c\" r=\"5\"/>\n\
         <script>here = [document.getElementById('r') !== null, document.getElementById('later') === null].join(' ')</script>\n\
         <script xlink:href=\"out.js\"/>\n\
         <script>state = [document.readyState]; added = []; addEventListener('DOMContentLoaded', function () { state.push(document.readyState) });\
         new MutationObserver(function (l) { l.forEach(function (r) { r.addedNodes.forEach(function (n) { added.push(n.nodeName) }) }) }).observe(document.documentElement, {childList: true})</script>\
         <g id=\"later\"/>\n</svg>\n",
    );
    let script = "[document.contentType, document.documentElement.tagName, document.documentElement instanceof SVGSVGElement, document.title, document.body, document.characterSet].join(' | ')";
    assert_eq!(t.js(script), "image/svg+xml | svg | true | Una figura |  | UTF-8");
    assert_eq!(t.host.titles.last().map(String::as_str), Some("Una figura"));
    assert_eq!(t.js("[here, out, loaded].join(' | ')"), "true true | true true | load true");
    // El analizador avisa de lo que inserta despues, y la carga sigue los mismos pasos.
    assert_eq!(t.js("[state, added.indexOf('g') >= 0, document.readyState].join(' | ')"), "loading,interactive | true | complete");
    let script = "var r = document.getElementById('r'), b = r.getBBox(); \
        [getComputedStyle(r).fill, getComputedStyle(document.getElementById('c')).fill, b.x, b.y, b.width, b.height, document.styleSheets.length, \
        document.elementFromPoint(15, 30) === r].join(' | ')";
    assert_eq!(t.js(script), "rgb(0, 128, 0) | rgb(0, 0, 255) | 10 | 20 | 30 | 40 | 2 | true");
    // Sin tamano propio, la raiz ocupa la ventana.
    let script = "var d = document.documentElement, b = d.getBoundingClientRect(); [b.x, b.y, b.width === innerWidth, b.height === innerHeight].join(' ')";
    assert_eq!(t.js(script), "0 0 true true");
    let px = raster(&t.paint(), 800, 600);
    assert_eq!(pixel(&px, 800, 20, 40), (0, 128, 0));
    let script = "var e = []; try { document.write('x') } catch (x) { e.push(x.name) } var n = document.createElementNS('http://www.w3.org/2000/svg', 'rect'); \
        var p = document.createElement('p'); [e, n instanceof SVGRectElement, p.namespaceURI, p instanceof HTMLElement].join(' | ')";
    assert_eq!(t.js(script), "InvalidStateError | true |  | false");
}

#[test]
fn only_svg_and_xhtml_elements_of_a_file_do_anything() {
    let mut t = Test::scripted();
    svg(
        &mut t,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:x=\"urn:x\" xmlns:h=\"http://www.w3.org/1999/xhtml\">\
         <x:script>ran = (self.ran || '') + 'x'</x:script><script xmlns=\"urn:y\">ran = (self.ran || '') + 'y'</script>\
         <x:style>rect { fill: red }</x:style><x:meta http-equiv=\"refresh\" content=\"0;url=/no\"/><x:iframe src=\"/no\"/>\
         <rect id=\"r\" width=\"1\" height=\"1\"/><h:script>ran = (self.ran || '') + 'h'</h:script></svg>",
    );
    let script = "var k = document.documentElement.children; \
        [ran, k[0].localName, k[0].prefix, k[0].namespaceURI, k[1].localName, k[1].namespaceURI, getComputedStyle(document.getElementById('r')).fill, document.styleSheets.length].join(' | ')";
    assert_eq!(t.js(script), "h | script | x | urn:x | script | urn:y | rgb(0, 0, 0) | 0");
    assert!(t.host.navigations.is_empty() && t.host.frame_loads.is_empty());
}

#[test]
fn a_broken_svg_file_shows_what_was_read_and_the_error() {
    let mut t = Test::scripted();
    svg(&mut t, "<svg xmlns=\"http://www.w3.org/2000/svg\">\n <rect id=\"r\"/>\n <g></h>\n <rect id=\"after\"/>\n</svg>");
    let script = "var e = document.querySelector('parsererror'); \
        [document.documentElement.localName, e.namespaceURI, e.querySelector('div').textContent.trim(), !!document.getElementById('r'), !!document.getElementById('after')].join(' | ')";
    assert_eq!(t.js(script), "html | http://www.w3.org/1999/xhtml | error on line 3 at column 5: opening and ending tag mismatch | true | false");
}

#[test]
fn the_policy_of_the_response_rules_the_scripts_and_styles_of_an_svg_file() {
    let mut t = Test::scripted();
    t.headers.push(("content-security-policy".into(), "default-src 'none'".into()));
    svg(
        &mut t,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"ran = 1\"><style>rect { fill: red }</style><script>ran = 2</script>\
         <rect id=\"r\" width=\"1\" height=\"1\"/></svg>",
    );
    assert_eq!(t.js("[typeof ran, getComputedStyle(document.getElementById('r')).fill].join(' ')"), "undefined rgb(0, 0, 0)");
}

#[test]
fn an_svg_file_with_a_sandbox_policy_is_a_document_under_the_host_sandbox() {
    // La directiva la aplica el navegador: dice al motor que el origen es opaco.
    let mut t = Test::scripted();
    t.headers.push(("content-security-policy".into(), "sandbox allow-scripts".into()));
    t.page.set_sandbox(true, true);
    svg(&mut t, "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>document.title = origin</script></svg>");
    assert_eq!(t.host.titles.last().map(String::as_str), Some("null"));
    // Un SVG sin `<title>` recibe uno al ponerlo desde el script.
    let mut t = Test::scripted();
    svg(&mut t, "<svg xmlns=\"http://www.w3.org/2000/svg\"><g/><script>document.title = 'new'</script></svg>");
    assert_eq!(t.js("[document.title, document.documentElement.firstChild.tagName].join(' ')"), "new title");
    // La politica que solo informa no cambia nada.
    let mut t = Test::scripted();
    t.headers.push(("content-security-policy-report-only".into(), "sandbox".into()));
    svg(&mut t, "<svg xmlns=\"http://www.w3.org/2000/svg\"><title>t</title><script>document.title = 'ran'</script></svg>");
    assert_eq!(t.host.titles.last().map(String::as_str), Some("ran"));
}

#[test]
fn the_size_and_view_box_of_the_root_place_an_svg_file() {
    let mut t = Test::scripted();
    let rect = "<rect id=\"r\" x=\"10\" y=\"20\" width=\"30\" height=\"40\"/>";
    svg(&mut t, &format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\">{rect}</svg>"));
    // La vista de 100x100 se centra en la ventana: con la escala del alto.
    let script = "var s = Math.min(innerWidth, innerHeight) / 100, x = (innerWidth - 100 * s) / 2, y = (innerHeight - 100 * s) / 2; \
        document.elementFromPoint(x + 25 * s, y + 40 * s).id";
    assert_eq!(t.js(script), "r");
    svg(&mut t, &format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"80\">{rect}</svg>"));
    let script = "var b = document.documentElement.getBoundingClientRect(); [b.width, b.height, document.elementFromPoint(20, 30).id].join(' ')";
    assert_eq!(t.js(script), "100 80 r");
}
