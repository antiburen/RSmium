//! SVG: el DOM (medidas del texto ya colocado, matrices y valores animables) y sus pinturas. El comportamiento
//! esperado esta comparado con Chrome 159; las medidas que dependen de la fuente se comprueban
//! unas contra otras.
#![forbid(unsafe_code)]

mod common;
use common::*;

const PAGE: &str = "<!DOCTYPE html><body style='margin:8px'><div style='height:30px'></div>\
<svg id=s width=400 height=200 viewBox='0 0 200 100' style='font:10px monospace;border:2px solid;padding:3px'>\
<text id=a x=5 y=20>abcd</text>\
<text id=b x='10 40 100' dx='0 0 0 5' y=30 rotate='0 30'>abcde</text>\
<text id=c x=100 y=40 text-anchor=middle>  mid  <tspan id=ct dx=10>span</tspan>  end </text>\
<text id=d x=10 y=50 textLength=120>stretch</text>\
<text id=w x=10 y=60 textLength=88 lengthAdjust=spacingAndGlyphs>wide</text>\
<text id=m x=5 y=70>a&#x1F600;b</text>\
<g id=g transform='translate(5,7)'><rect id=r x=10% y=2em width=50 height=10 /></g>\
<svg x=10 y=20 width=50 height=40 viewBox='0 0 10 10' preserveAspectRatio=none><circle id=ci cx=5 cy=5 r=2 /></svg>\
<linearGradient id=lg x1=10% gradientTransform='rotate(45)' xlink:href='#nada'><stop id=st offset=50% /></linearGradient>\
</svg>";

/// Carga la pagina y evalua `code` con `$(id)`, `f(n)` (3 decimales) y `w` (avance de la letra).
fn run(code: &str) -> String {
    let mut t = Test::scripted();
    t.load(&format!(
        "{PAGE}<script>var $ = id => document.getElementById(id), f = v => Math.round(v * 100) / 100, pt = p => f(p.x) + ',' + f(p.y); \
         var w = $('a').getSubStringLength(0, 1); var m = x => [x.a, x.b, x.c, x.d, x.e, x.f].map(f).join(' ')</script>"
    ));
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t.js(code)
}

#[test]
fn text_is_measured_where_it_is_painted() {
    // Cada caracter avanza lo mismo en una fuente monoespaciada.
    assert_eq!(
        run("var a = $('a'); [a.getNumberOfChars(), f(a.getComputedTextLength() / w), pt(a.getStartPositionOfChar(0)), \
             f((a.getEndPositionOfChar(3).x - 5) / w), f(a.getSubStringLength(1, 9) / w), a.getRotationOfChar(2), \
             a.getCharNumAtPosition({x: 5 + 1.5 * w, y: 18}), a.getCharNumAtPosition({x: 500, y: 18})].join(' ')"),
        "4 4 5,20 4 3 0 1 -1"
    );
    // La caja es la de las celdas: empieza en `x`, mide lo que el texto y rodea la linea base.
    assert_eq!(
        run("var b = $('a').getBBox(), e = $('a').getExtentOfChar(2); [f(b.x), f(b.width / w), b.y < 20 && b.y + b.height > 20, \
             f((e.x - 5) / w), f(e.width / w), f(e.y - b.y)].join(' ')"),
        "5 4 true 2 1 0"
    );
    // Lo que no se dibuja no mide nada.
    assert_eq!(run("var a = $('a'); a.setAttribute('display', 'none'); [a.getNumberOfChars(), a.getBBox().width, a.getBBox().y].join(' ')"), "0 0 0");
    assert_eq!(run("try { $('a').getStartPositionOfChar(4) } catch (e) { e.name }"), "IndexSizeError");
}

#[test]
fn position_lists_rotation_anchor_and_text_length() {
    // `x` por caracter, `dx` sumado al avance y `rotate` repitiendo el ultimo valor.
    assert_eq!(
        run("var b = $('b'), s = i => b.getStartPositionOfChar(i); [f(s(0).x), f(s(1).x), f(s(2).x), f((s(3).x - 100) / w), \
             b.getRotationOfChar(0), b.getRotationOfChar(4), f((b.getEndPositionOfChar(1).y - 30) / w * 2)].join(' ')"),
        "10 40 100 1.91 0 30 1"
    );
    // Los espacios se juntan y el ancla centra el tramo entero, con su `dx`.
    assert_eq!(
        run("var c = $('c'), t = $('ct'), first = c.getStartPositionOfChar(0).x, end = c.getEndPositionOfChar(11).x; \
             [c.getNumberOfChars(), t.getNumberOfChars(), f((first + end) / 2), f((end - first - 10) / w), \
              f((t.getStartPositionOfChar(0).x - first) / w) > 4, f(c.getComputedTextLength() / w)].join(' ')"),
        "12 4 100 12 true 12"
    );
    // `textLength`: los huecos se reparten, o los glifos se estiran.
    assert_eq!(
        run("var d = $('d'), n = $('w'); [f(d.getEndPositionOfChar(6).x), f(d.getComputedTextLength() / w), f(d.textLength.baseVal.value), \
             f(n.getEndPositionOfChar(3).x), f(n.getComputedTextLength()), f(n.getExtentOfChar(1).width), n.lengthAdjust.baseVal].join(' ')"),
        "130 7 120 98 88 22 2"
    );
    // Las dos unidades de un par sustituto son el mismo caracter.
    assert_eq!(
        run("var e = $('m'); [e.getNumberOfChars(), e.getStartPositionOfChar(1).x === e.getStartPositionOfChar(2).x, \
             f(e.getSubStringLength(1, 2) - e.getSubStringLength(1, 1)), f(e.getComputedTextLength() - 2 * w - e.getSubStringLength(1, 1))].join(' ')"),
        "4 true 0 0"
    );
}

#[test]
fn matrices_follow_viewports_and_transforms() {
    let at = |id: &str| run(&format!("m($('{id}').getCTM()) + ' | ' + m($('{id}').getScreenCTM())"));
    assert_eq!(at("s"), "2 0 0 2 0 0 | 2 0 0 2 13 43");
    assert_eq!(at("r"), "2 0 0 2 10 14 | 2 0 0 2 23 57");
    // Dentro de un `<svg>` anidado, `getCTM` llega a su viewport.
    assert_eq!(at("ci"), "5 0 0 4 10 20 | 10 0 0 8 33 83");
    // Lo que necesita `d3.pointer`: de pixeles de pantalla a unidades del elemento.
    assert_eq!(run("var p = $('s').createSVGPoint(); p.x = 43; p.y = 77; pt(p.matrixTransform($('r').getScreenCTM().inverse()))"), "10,10");
}

#[test]
fn lengths_read_and_write_their_attributes() {
    assert_eq!(
        run("var r = $('r'), x = r.x.baseVal; [x.value, x.valueAsString, x.unitType, x.valueInSpecifiedUnits, r.y.baseVal.value, \
             r.rx.baseVal.value, r.x === r.x, r.x.baseVal === x].join(' ')"),
        "20 10% 2 10 20 0 true true"
    );
    assert_eq!(
        run("var r = $('r'); r.x.baseVal.value = 30; r.y.baseVal.value = 30; var out = [r.getAttribute('x'), r.getAttribute('y')]; \
             r.width.baseVal.valueAsString = '1in'; out.push(r.width.baseVal.value); \
             r.width.baseVal.newValueSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_CM, 2); out.push(r.getAttribute('width')); \
             r.width.baseVal.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX); out.push(r.getAttribute('width')); \
             r.setAttribute('height', '7'); out.push(r.height.animVal.value); \
             try { r.width.animVal.value = 3 } catch (e) { out.push(e.name) } out.join(' ')"),
        "15% 3em 96 2cm 75.5906px 7 NoModificationAllowedError"
    );
    assert_eq!(
        run("var g = $('lg'), h = g.href; var out = [g.x1.baseVal.value, g.x2.baseVal.valueAsString, g.gradientUnits.baseVal, \
             g.spreadMethod.baseVal, $('st').offset.baseVal, h.baseVal, h instanceof SVGAnimatedString]; \
             g.gradientUnits.baseVal = SVGUnitTypes.SVG_UNIT_TYPE_USERSPACEONUSE; h.baseVal = '#otro'; \
             out.push(g.getAttribute('gradientUnits'), g.getAttribute('xlink:href'), String(g.getAttribute('href'))); out.join(' ')"),
        "20 100% 2 1 0.5 #nada true userSpaceOnUse #otro null"
    );
    assert_eq!(
        run("var b = $('b'), l = b.x.baseVal, n = $('s').createSVGLength(); n.value = 7; l.appendItem(n); \
             var out = [l.numberOfItems, l.getItem(1).value, l[3].value, b.getAttribute('x'), b.rotate.baseVal.getItem(1).value]; \
             l.getItem(0).value = 11; l.removeItem(3); out.push(b.getAttribute('x')); \
             b.setAttribute('x', '1 2'); out.push(l.length, l.getItem(1).value); out.join(' ')"),
        "4 40 7 10 40 100 7 30 11 40 100 2 2"
    );
}

#[test]
fn transform_lists_parse_consolidate_and_write_back() {
    assert_eq!(
        run("var g = $('g'), l = g.transform.baseVal, t = $('s').createSVGTransform(); t.setRotate(90, 0, 0); l.appendItem(t); \
             var out = [l.numberOfItems, l.getItem(0).type, l.getItem(1).angle, g.getAttribute('transform')]; \
             var c = l.consolidate(); out.push(c.type, m(c.matrix), l.numberOfItems, g.getAttribute('transform').split('(')[0]); \
             l.getItem(0).setTranslate(1, 2); out.push(g.getAttribute('transform'), m($('r').getCTM())); \
             l.clear(); out.push(String(g.getAttribute('transform')), String(l.consolidate())); out.join(' ')"),
        "2 2 90 translate(5 7) rotate(90 0 0) 1 0 1 -1 0 5 7 1 matrix translate(1 2) 2 0 0 2 2 4 null null"
    );
    assert_eq!(
        run("var g = $('g'), l = g.transform.baseVal; g.setAttribute('transform', 'scale(3),skewX(5)'); \
             var out = [l.numberOfItems, l.getItem(0).type, l.getItem(1).type, l.getItem(1).angle]; \
             l.getItem(0).matrix.e = 4; out.push(g.getAttribute('transform').split(' skewX')[0], l.getItem(0).type); \
             g.setAttribute('transform', 'scale(1) x'); out.push(l.numberOfItems, $('lg').gradientTransform.baseVal.getItem(0).angle); \
             out.join(' ')"),
        "2 3 5 5 matrix(3 0 0 3 4 0) 1 0 45"
    );
}

#[test]
fn font_and_colour_attributes_are_inherited_by_descendants() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><svg width=300 height=100 font-size=20 font-family=monospace color=red>\
         <text id=a x=0 y=50>99</text><text id=b x=0 y=90 font-size=10><tspan id=c x=0 y=50>99</tspan></text><g><path id=p /></g></svg>",
    );
    let style = |t: &mut Test, id: &str, p: &str| t.js(&format!("getComputedStyle(document.getElementById('{id}')).{p}"));
    assert_eq!([style(&mut t, "c", "fontSize"), style(&mut t, "c", "fontFamily"), style(&mut t, "p", "color")], ["10px", "monospace", "rgb(255, 0, 0)"]);
    assert_eq!(t.js("var w = i => document.getElementById(i).getBBox().width; [w('c') * 2 === w('a'), w('c') === w('b')].join(' ')"), "true true");
}

/// Pinta un `<svg>` de 200 x 100 en la esquina y devuelve el color (r, g, b) de cada punto.
fn paint<const N: usize>(content: &str, points: [(u32, u32); N]) -> [(u8, u8, u8); N] {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body style='margin:0'><svg width=200 height=100 style='display:block;color:green'>{content}</svg>"));
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    let list = t.paint();
    let px = raster(&list, W, H);
    points.map(|(x, y)| pixel(&px, W, x, y))
}

#[test]
fn patterns_tile_fills_and_strokes() {
    // Con `fill-opacity`, y contenido relativo a la caja.
    let half = "<pattern id=p width=1 height=1 patternContentUnits=objectBoundingBox><rect fill=lime width=1 height=1 /></pattern>\
                <rect width=200 height=100 fill='url(#p)' fill-opacity=0.5 />";
    let [(r, g, b)] = paint(half, [(100, 50)]);
    assert!(g == 255 && r.abs_diff(127) <= 1 && b == r, "{r} {g} {b}");
    // Teselas de 20 px en coordenadas de usuario: media roja y media azul, hasta la ultima. La
    // plantilla pone el contenido.
    let tiles = "<pattern id=base><rect width=10 height=20 fill=red /><rect x=10 width=10 height=20 fill=blue /></pattern>\
                 <pattern id=p href='#base' width=20 height=20 patternUnits=userSpaceOnUse />\
                 <rect width=190 height=100 fill='url(#p)' />";
    let red = (255, 0, 0);
    let blue = (0, 0, 255);
    let white = (255, 255, 255);
    assert_eq!(paint(tiles, [(5, 5), (15, 5), (165, 85), (175, 85), (195, 50)]), [red, blue, red, blue, white]);
    // En el trazo solo se ve el contorno.
    let stroke = "<pattern id=p width=10 height=10 patternUnits=userSpaceOnUse><rect width=10 height=10 fill=red /></pattern>\
                  <rect x=20 y=20 width=60 height=60 fill=none stroke='url(#p)' stroke-width=10 />";
    assert_eq!(paint(stroke, [(20, 50), (50, 20), (50, 50), (90, 50)]), [red, red, white, white]);
    // Un patron que se rellena a si mismo acaba.
    let cycle = "<pattern id=p width=50 height=50 patternUnits=userSpaceOnUse><rect width=50 height=50 fill='url(#p)' /></pattern>\
                 <rect width=200 height=100 fill='url(#p)' />";
    paint(cycle, [(1, 1)]);
}

#[test]
fn gradients_inherit_their_colour_and_template() {
    let green = (0, 128, 0);
    let flat = |content: &str| paint(content, [(5, 50), (95, 50)]);
    // `currentColor` de una parada es el color que hereda ella.
    let current = "<linearGradient id=g><stop stop-color=currentcolor /></linearGradient><rect width=100 height=100 fill='url(#g)' />";
    assert_eq!(flat(current), [green, green]);
    // Un `gradientTransform` vacio no tapa el de la plantilla; el id puede venir codificado.
    let template = "<linearGradient id=base gradientTransform='translate(1,0)'><stop stop-color=green /><stop offset=1 stop-color=red /></linearGradient>\
                    <linearGradient id=g href='#base' gradientTransform='' /><rect width=100 height=100 fill='url(#%67)' />";
    assert_eq!(flat(template), [green, green]);
    // Dos circulos iguales: queda la ultima parada.
    let same = "<radialGradient id=g r=100 fr=100><stop stop-color=red /><stop offset=1 stop-color=green /></radialGradient>\
                <rect width=100 height=100 fill='url(#g)' />";
    assert_eq!(flat(same), [green, green]);
    // A mitad de camino de negro a blanco: 128 en sRGB y 188 en RGB lineal.
    let ramp = |mode: &str| {
        let content = format!(
            "<linearGradient id=g color-interpolation='{mode}'><stop stop-color=black /><stop offset=1 stop-color=white /></linearGradient>\
             <rect width=200 height=100 fill='url(#g)' />"
        );
        paint(&content, [(100, 50)])[0].0
    };
    assert!(ramp("sRGB").abs_diff(128) <= 2 && ramp("linearRGB").abs_diff(188) <= 2, "{} {}", ramp("sRGB"), ramp("linearRGB"));
}

#[test]
fn preserve_aspect_ratio_reads_and_writes_its_attribute() {
    let out = run(r#"(() => {
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        const par = svg.preserveAspectRatio, v = par.baseVal, out = [];
        const show = () => out.push(v.align + ',' + v.meetOrSlice + ',' + svg.getAttribute('preserveAspectRatio'));
        show();
        svg.setAttribute('preserveAspectRatio', 'xMinYMax slice'); show();
        svg.setAttribute('preserveAspectRatio', 'none'); show();
        svg.setAttribute('preserveAspectRatio', 'junk'); show();
        v.align = SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMINYMIN; show();
        v.meetOrSlice = SVGPreserveAspectRatio.SVG_MEETORSLICE_SLICE; show();
        for (const f of [() => v.align = 0, () => v.meetOrSlice = 3, () => par.animVal.align = 2]) {
            try { f(); out.push('set'); } catch (e) { out.push(e.name); }
        }
        out.push(par === svg.preserveAspectRatio, v === par.baseVal, String(v));
        return out.join('|');
    })()"#);
    assert_eq!(
        out,
        "6,1,null|8,2,xMinYMax slice|1,1,none|6,1,junk|2,1,xMinYMin meet|2,2,xMinYMin slice|NotSupportedError|NotSupportedError|NoModificationAllowedError|true|true|[object SVGPreserveAspectRatio]"
    );
}
