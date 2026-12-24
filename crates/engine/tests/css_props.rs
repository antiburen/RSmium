//! El efecto de las propiedades CSS en la disposicion, la pintura y el desplazamiento. Las
//! posiciones esperadas de `scroll-snap` y la contencion estan medidas en Chrome 159.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::{InputEvent, Key};

fn page(html: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body style='margin:0'>{html}"));
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t
}

/// Cuatro paginas de 300 px en un contenedor de 300 px, con `scroll-snap-type: y mandatory`.
const PAGES: &str = "<style>#m{width:300px;height:300px;overflow:auto;scroll-snap-type:y mandatory} #m>div{height:300px;scroll-snap-align:start}</style>
    <div id=m><div></div><div></div><div></div><div></div></div><script>var m = document.getElementById('m')</script>";

#[test]
fn script_scrolls_snap_to_the_nearest_position_or_to_the_next_one() {
    let mut t = page(PAGES);
    let mut to = |y: u32| t.js(&format!("m.scrollTop = 300; m.scrollTo(0, {y}); m.scrollTop"));
    assert_eq!([to(1), to(149), to(151), to(449), to(451)], ["0", "0", "300", "300", "600"]);
    // `scrollBy` tiene sentido: pasa a la siguiente posicion aunque el paso sea corto.
    let mut by = |y: i32| t.js(&format!("m.scrollTop = 300; m.scrollBy(0, {y}); m.scrollTop"));
    assert_eq!([by(1), by(40), by(151), by(-1)], ["600", "600", "600", "0"]);
    t.js("m.scrollTop = 0; m.children[2].scrollIntoView({ block: 'center' })");
    assert_eq!(t.tick(0).js("m.scrollTop"), "600");
}

#[test]
fn areas_larger_than_the_port_and_proximity() {
    let mut t = page(
        "<style>.s{width:300px;height:300px;overflow:auto;scroll-snap-type:y proximity} .s>div{height:400px;scroll-snap-align:start} #m{scroll-snap-type:y mandatory}</style>
         <div class=s id=p><div></div><div></div><div></div></div><div class=s id=m><div></div><div></div><div></div></div>",
    );
    let mut to = |id: &str, y: u32| t.js(&format!("var e = document.getElementById('{id}'); e.scrollTop = {y}; e.scrollTop"));
    // Mientras el area cubre el puerto, cualquier posicion vale; `proximity` llega a un tercio.
    assert_eq!([to("p", 50), to("p", 99), to("p", 150), to("p", 199), to("p", 201), to("p", 300)], ["50", "99", "100", "100", "201", "400"]);
    assert_eq!([to("m", 10), to("m", 201), to("m", 250), to("m", 301)], ["10", "100", "100", "400"]);
}

#[test]
fn center_end_padding_and_margin() {
    let mut t = page(
        "<style>.s{width:300px;height:300px;overflow:auto;scroll-snap-type:y mandatory} .s>div{height:100px}</style>
         <div class=s id=c style='scroll-padding-top:20px'><div></div><div></div><div></div><div></div><div></div><div></div></div>
         <div class=s id=e><div style='scroll-snap-align:end;scroll-margin-bottom:10px'></div><div></div><div></div><div style='height:500px'></div></div>
         <script>for (const d of document.getElementById('c').children) d.style.scrollSnapAlign = 'center'</script>",
    );
    let mut to = |id: &str, y: u32| t.js(&format!("var e = document.getElementById('{id}'); e.scrollTop = {y}; e.scrollTop"));
    assert_eq!([to("c", 0), to("c", 60), to("c", 200), to("c", 260), to("c", 300)], ["0", "90", "190", "290", "300"]);
    assert_eq!([to("e", 300)], ["0"]);
}

#[test]
fn horizontal_rtl_block_axis_and_stop_always() {
    let mut t = page(
        "<style>.s{width:300px;height:100px;overflow:auto;display:flex;scroll-snap-type:x mandatory} .s>div{flex:0 0 300px;scroll-snap-align:start}</style>
         <div class=s id=h><div></div><div></div><div></div></div><div class=s id=st><div></div><div style='scroll-snap-stop:always'></div><div></div></div>
         <div class=s id=r dir=rtl><div></div><div></div><div></div></div>
         <div class=s id=b style='scroll-snap-type: block mandatory'><div></div><div></div></div>",
    );
    let mut run = |id: &str, code: &str| t.js(&format!("var e = document.getElementById('{id}'); {code}; e.scrollLeft"));
    assert_eq!(run("h", "e.scrollLeft = 200"), "300");
    assert_eq!(run("h", "e.scrollLeft = 0; e.scrollBy(900, 0)"), "600");
    assert_eq!(run("st", "e.scrollBy(900, 0)"), "300");
    assert_eq!(run("r", "e.scrollLeft = -200"), "-300");
    // El eje de bloque de un documento horizontal es el vertical: en horizontal no ajusta.
    assert_eq!(run("b", "e.scrollLeft = 100"), "100");
}

#[test]
fn a_snapped_container_follows_its_element_through_layout_changes() {
    let mut t = page(PAGES);
    assert_eq!(t.js("m.scrollTop = 600; m.children[0].style.height = '500px'; m.scrollTop"), "800");
    // Y uno `mandatory` esta ajustado desde el principio.
    let mut t = page(
        "<style>#m{width:100px;height:300px;overflow:auto;scroll-snap-type:y mandatory} #m>div{height:100px}</style>
         <div id=m><div></div><div></div><div style='scroll-snap-align:start'></div><div></div><div></div><div></div></div>",
    );
    assert_eq!(t.js("document.getElementById('m').scrollTop"), "200");
}

#[test]
fn the_document_snaps() {
    let mut t = page("<style>html{scroll-snap-type:y mandatory} div{height:100vh;scroll-snap-align:start}</style><div></div><div></div><div></div>");
    let page_height: f32 = t.js("innerHeight").parse().unwrap_or(0.0);
    let pages = |n: f32| (n * page_height).to_string();
    assert_eq!(t.js("scrollTo(0, innerHeight * 0.6); scrollY"), pages(1.0));
    assert_eq!(t.js("scrollBy(0, 1); scrollY"), pages(2.0));
    t.js("scrollTo(0, 0); 0");
    t.key(Key::PageDown).tick(1000);
    assert_eq!(t.js("scrollY"), pages(1.0));
}

#[test]
fn wheel_and_keys_move_one_position_at_a_time() {
    let mut t = page(PAGES);
    let wheel = |dy: f32, precise: bool| InputEvent::Wheel { x: 100, y: 100, dx: 0.0, dy, precise, mods: Default::default() };
    t.paint();
    t.input(wheel(-1.0, false)).tick(1000);
    assert_eq!(t.js("m.scrollTop"), "300");
    t.input(wheel(1.0, false)).tick(1000);
    assert_eq!(t.js("m.scrollTop"), "0");
    // Un gesto preciso desplaza lo que dice y se ajusta al parar.
    t.input(wheel(-0.2, true));
    let during: f32 = t.js("m.scrollTop").parse().unwrap_or(0.0);
    assert!(during > 0.0 && during < 100.0, "{during}");
    t.tick(200).tick(1000);
    assert_eq!(t.js("m.scrollTop"), "300");
}

#[test]
fn contain_sizes_clips_and_isolates_like_chrome() {
    let mut t = page(
        "<div id=a style='contain:size;contain-intrinsic-size:100px 50px;display:inline-block;padding:5px'><div style='width:300px;height:200px'></div></div>
         <div id=b style='contain:size'><div style='height:200px'></div></div>
         <div id=c style='contain:size;contain-intrinsic-height:30px;display:flex;flex-direction:column'><div style='height:200px'></div></div>
         <div id=d style='contain:size;contain-intrinsic-height:30px;display:grid'><div style='height:200px'></div></div>
         <div id=e style='content-visibility:hidden;contain-intrinsic-height:25px;padding:2px'><div style='height:200px'></div></div>
         <div id=f style='contain:layout;height:20px;margin-left:40px'><div id=ff style='position:fixed;top:3px;left:4px;width:5px;height:5px'></div></div>
         <div id=g style='contain:paint;height:20px;width:30px'><div id=gg style='margin-top:10px;height:50px;width:100px;background:red'></div></div>
         <img id=h style='contain:size;contain-intrinsic-size:12px 14px;display:block' src='data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"90\" height=\"80\"/>'>
         <div id=i style='display:inline-block;contain:inline-size;contain-intrinsic-width:70px'><div style='width:300px;height:10px'></div></div>",
    );
    t.settle();
    // `#a` va en una linea, de 64 px con su linea base; debajo, los bloques se apilan.
    let mut y = 64.0;
    let mut next = |id: &str| {
        let r = t.rect(id);
        assert_eq!(r[1], y, "#{id}");
        y += r[3];
        (r[2], r[3])
    };
    assert_eq!(next("b"), (800.0, 0.0));
    assert_eq!(next("c"), (800.0, 30.0));
    assert_eq!(next("d"), (800.0, 30.0));
    assert_eq!(next("e"), (800.0, 29.0));
    assert_eq!(&t.rect("a")[2..], [110.0, 60.0]);
    assert_eq!(t.rect("ff"), [44.0, t.rect("f")[1] + 3.0, 5.0, 5.0]);
    assert_eq!(t.rect("gg")[1], t.rect("g")[1] + 10.0, "contexto de formato propio");
    assert_eq!(t.js("var g = document.getElementById('g'); g.scrollHeight + ' ' + document.documentElement.scrollWidth"), "60 800");
    assert_eq!(t.js("(document.elementFromPoint(50, g.getBoundingClientRect().y + 15) || {}).id || 'fuera'"), "fuera");
    assert_eq!(&t.rect("h")[2..], [12.0, 14.0]);
    assert_eq!(&t.rect("i")[2..], [70.0, 10.0]);
    assert_eq!(
        t.js("[getComputedStyle(a).contain, getComputedStyle(a).containIntrinsicSize, getComputedStyle(e).containIntrinsicHeight].join('|')"),
        "size|100px 50px|25px"
    );
}

#[test]
fn style_containment_scopes_counters() {
    let mut t = page(
        "<style>body{font:20px/20px monospace;counter-reset:x 100} #k::before{content:counter(x)} #l{counter-increment:x} #l::before{content:counter(x)}
          #m{counter-increment:x} #m::before{content:counter(x)}</style>
         <div><span id=k style='display:inline-block'></span><div style='contain:style'><b id=l></b></div><b id=m></b></div>",
    );
    t.settle();
    // Dentro se crea otro contador (vale 1, una cifra); fuera sigue 101, con tres.
    let digit = t.rect("l")[2];
    for id in ["k", "m"] {
        assert!((t.rect(id)[2] - 3.0 * digit).abs() < 0.1, "#{id}: {} y una cifra mide {digit}", t.rect(id)[2]);
    }
}

#[test]
fn text_security_masks_every_character() {
    let mut t = page(
        "<div style='font:40px Arial'><span id=a style='-webkit-text-security:disc'>ab cd</span></div><div style='font:40px Arial'><span id=b>&bull;&bull;&bull;&bull;&bull;</span></div><span id=c>ab cd</span>",
    );
    t.settle();
    assert_eq!(t.rect("a")[2], t.rect("b")[2]);
    assert_eq!(t.js("a.textContent + '|' + getComputedStyle(a).webkitTextSecurity"), "ab cd|disc");
}

#[test]
fn emphasis_marks_take_room_in_the_line() {
    let mut t = page(
        "<style>body{font:40px Arial} div{text-emphasis:filled dot}</style>
         <div id=a style='text-emphasis:none'>abcd</div><div id=b>abcd</div><div id=c style='text-emphasis-position:under right'>abcd</div>
         <div id=d style='line-height:1'>abcd</div><div id=e style='line-height:3'>abcd</div>",
    );
    t.settle();
    let mut h = |id: &str| t.rect(id)[3];
    // Chrome 159: 45, 60, 64, 58 y 120.
    for (id, want) in [("a", 45.0), ("b", 60.0), ("c", 64.0), ("d", 58.0), ("e", 120.0)] {
        assert!((h(id) - want).abs() <= 1.0, "#{id}: {} y en Chrome {want}", h(id));
    }
    assert_eq!(t.js("getComputedStyle(b).textEmphasis"), "dot rgb(0, 0, 0)");
}

/// Pixeles de la pagina cuyo color cumple `is`.
fn painted(t: &mut Test, is: impl Fn(u8, u8, u8) -> bool) -> usize {
    let list = t.paint();
    raster(&list, W, H).chunks(4).filter(|p| is(p[2], p[1], p[0])).count()
}

#[test]
fn text_stroke_and_emphasis_are_painted() {
    let red = |r: u8, g: u8, b: u8| r > 200 && g < 60 && b < 60;
    let green = |r: u8, g: u8, b: u8| g > 100 && r < 60 && b < 60;
    let mut t = page("<div id=a style='font:60px Arial;color:blue;text-emphasis:circle green'>OMg</div>");
    t.settle();
    assert_eq!(painted(&mut t, red), 0);
    assert!(painted(&mut t, green) > 100, "las marcas");
    t.js("a.style.webkitTextStroke = '3px red'");
    assert!(painted(&mut t, red) > 200, "el trazo");
}

#[test]
fn svg_properties_are_css_properties() {
    let mut t = page(
        "<style>.sheet{fill:var(--c);stroke-width:3} g{stroke:blue}</style>
         <div style='--c:rgb(1,2,3);fill:green;color:rgb(9,9,9)'><svg width=10 height=10><g>
         <rect id=r class=sheet width=5 height=5 /><circle id=c r=2 fill=currentColor stroke-width=2 cx=50% /></g></svg></div>",
    );
    assert_eq!(
        t.js("const s = id => getComputedStyle(document.getElementById(id)); [s('r').fill, s('r').strokeWidth, s('r').stroke, s('c').fill, s('c').strokeWidth, s('c').cx, s('c').r, s('c').cy].join(',')"),
        "rgb(1, 2, 3),3px,rgb(0, 0, 255),rgb(9, 9, 9),2px,50%,2px,0px"
    );
    t.js("c.setAttribute('fill', 'red')");
    assert_eq!(t.js("getComputedStyle(c).fill"), "rgb(255, 0, 0)");
    let got = t.js("[CSS.supports('fill','url(#a) none'), CSS.supports('fill','bogus'), CSS.supports('cx','1px'), CSS.supports('stroke-width','-1'),
          CSS.supports('paint-order','stroke'), CSS.supports('d','path(\"M0 0h1\")'), CSS.supports('marker-start','none'),
          (r.style.paintOrder = 'markers stroke fill', r.style.paintOrder), (r.style.strokeDasharray = '4 2', r.style.strokeDasharray),
          (r.style.d = 'path(\"M1 1h2z\")', getComputedStyle(r).d), r.style.cssText].join(';')");
    assert_eq!(
        got,
        "true;false;true;false;true;true;true;markers stroke;4, 2;path(\"M 1 1 H 3 Z\");paint-order: markers stroke; stroke-dasharray: 4, 2; d: path(\"M 1 1 h 2 Z\");"
    );
}

#[test]
fn svg_properties_are_painted() {
    let mut t = page(
        "<style>body{margin:0} circle{r:20px;cx:30px;cy:30px;fill:red} path{d:path('M60 10h40v40h-40z');fill:inherit}
          .o{stroke:blue;stroke-width:10px;paint-order:stroke}</style>
         <svg width=200 height=100><symbol id=s><rect x=110 y=10 width=40 height=40 fill=currentColor /></symbol>
         <circle id=c /><g fill=red><path d='M0 0'/></g><g style='color:red'><use href=#s /></g>
         <rect id=o x=160 y=10 width=30 height=30 fill=red /></svg>",
    );
    t.settle();
    let px = raster(&t.paint(), W, H);
    let at = |x, y| pixel(&px, W, x, y);
    // El circulo por las hojas, el trazado por `d`, y el `use` con el color de quien lo usa.
    for (x, y) in [(30, 30), (80, 30), (130, 30), (175, 25)] {
        assert_eq!(at(x, y), (255, 0, 0), "{x},{y}");
    }
    assert_eq!(at(158, 25), (255, 255, 255));
    t.js("o.setAttribute('class', 'o')");
    t.settle();
    let px = raster(&t.paint(), W, H);
    // El trazo va debajo: fuera se ve, dentro lo tapa el relleno.
    assert_eq!(pixel(&px, W, 157, 25), (0, 0, 255));
    assert_eq!(pixel(&px, W, 162, 25), (255, 0, 0));
}

#[test]
fn a_size_contained_grid_keeps_its_explicit_tracks() {
    let mut t = page(
        "<div id=a style='display:inline-grid;contain:size;grid:50px / 100px'><div style='width:300px;height:300px'></div></div>
         <div id=b style='display:inline-grid;contain:size;grid:auto / auto'><div style='width:30px;height:30px'></div></div>
         <div id=c style='display:inline-grid;contain:size;contain-intrinsic-size:20px 10px;grid:50px / 100px'></div>",
    );
    t.settle();
    let size = |t: &mut Test, id: &str| (t.rect(id)[2], t.rect(id)[3]);
    assert_eq!(size(&mut t, "a"), (100.0, 50.0));
    assert_eq!(size(&mut t, "b"), (0.0, 0.0));
    assert_eq!(size(&mut t, "c"), (20.0, 10.0));
}

#[test]
fn inherited_svg_properties_follow_the_parent() {
    let mut t = page("<div id=d style='fill:red'><p><svg width=10 height=10><rect id=r width=5 height=5 /></svg></p></div>");
    assert_eq!(t.js("getComputedStyle(r).fill"), "rgb(255, 0, 0)");
    t.js("d.style.fill = 'blue'; d.style.webkitTextStroke = '2px red'");
    assert_eq!(t.js("getComputedStyle(r).fill + ' ' + getComputedStyle(r).webkitTextStrokeWidth"), "rgb(0, 0, 255) 2px");
}

#[test]
fn containment_does_not_apply_without_a_box_or_to_table_parts() {
    let mut t = page(
        "<table><tbody><tr id=r style='contain:paint'><td id=c style='contain:size'>PASS</td></tr></tbody></table>\
         <div id=d style='display:contents;contain:size'><span>x</span></div>\
         <div id=b style='contain:paint;width:50px;height:50px'><div style='width:200px;height:10px'></div></div>",
    );
    assert_eq!(t.js("c.offsetWidth > 20 && c.offsetHeight > 10"), "true");
    assert_eq!(t.js("document.elementFromPoint(100, b.offsetTop + 5) === document.body"), "true");
    t.js("b.style.contain = 'none'");
    assert_eq!(t.js("document.elementFromPoint(100, b.offsetTop + 5) === b.firstChild"), "true");
}

#[test]
fn specified_values_keep_colour_keywords_and_functions() {
    let mut t = page("<div id=d></div><style>a{color:RED;border-top:1px solid blue}</style>");
    // (declarado, especificado, calculado), como Chrome 159.
    let cases = [
        ("red", "red", "rgb(255, 0, 0)"),
        ("RED", "red", "rgb(255, 0, 0)"),
        ("Transparent", "transparent", "rgba(0, 0, 0, 0)"),
        ("currentColor", "currentcolor", "rgb(0, 0, 0)"),
        ("CanvasText", "canvastext", "rgb(0, 0, 0)"),
        ("grey", "grey", "rgb(128, 128, 128)"),
        ("#F00", "rgb(255, 0, 0)", "rgb(255, 0, 0)"),
        ("rgb(from red r g b)", "rgb(from red r g b)", "color(srgb 1 0 0)"),
        ("RGB( FROM  Red   r g b )", "rgb(from red r g b)", "color(srgb 1 0 0)"),
        ("rgb(from #ff0000 r g b / 50%)", "rgb(from rgb(255, 0, 0) r g b / 50%)", "color(srgb 1 0 0 / 0.5)"),
        ("color-mix(in srgb, red, blue)", "color-mix(in srgb, red, blue)", "color(srgb 0.5 0 0.5)"),
        ("light-dark(red, blue)", "light-dark(red, blue)", "rgb(255, 0, 0)"),
    ];
    for (declared, specified, computed) in cases {
        let read = t.js(&format!("d.style.color = '{declared}'; d.style.color + ' | ' + getComputedStyle(d).color"));
        assert_eq!(read, format!("{specified} | {computed}"), "{declared}");
    }
    t.js("d.style.cssText = 'box-shadow: 1px 1px red; background-image: linear-gradient(red, transparent); fill: red'");
    assert_eq!(t.js("d.getAttribute('style')"), "box-shadow: red 1px 1px 0px; background-image: linear-gradient(red, transparent); fill: red;");
    assert_eq!(
        t.js("var c = getComputedStyle(d); c.backgroundImage + ' | ' + c.boxShadow"),
        "linear-gradient(rgb(255, 0, 0), rgba(0, 0, 0, 0)) | rgb(255, 0, 0) 1px 1px 0px"
    );
    assert_eq!(t.js("document.styleSheets[0].cssRules[0].cssText"), "a { color: red; border-top: 1px solid blue; }");
}

#[test]
fn the_first_container_rule_of_a_laid_out_page_applies_at_once() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body>").settle();
    // La pagina ya esta maquetada cuando llegan la primera regla `@container` y su contenedor.
    let script = "document.head.appendChild(document.createElement('style')).textContent = \
        '#c { width: 100px; container-type: inline-size } @container (width > 50px) { p { z-index: 3 } }'; \
        document.body.innerHTML = '<div id=c><p id=p></p></div>'; getComputedStyle(document.getElementById('p')).zIndex";
    assert_eq!(t.js(script), "3");
}

#[test]
fn relative_units_in_container_conditions_are_the_containers() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>:root { font-size: 10px } main { font-size: 10px } main.big { font-size: 20px } #c { container-type: inline-size; width: 100px } \
         #c > div { font-size: 16px } p { position: relative } @container (width: 5em) { p { z-index: 1 } } @container (width: 10rem) { p { z-index: 2 } }</style>\
         <main><div id=c><div><p id=p></p></div></div></main>",
    )
    .settle();
    // 5em del contenedor (10px) son 50px; 10rem, 100px.
    let z = "getComputedStyle(document.getElementById('p')).zIndex";
    assert_eq!(t.js(z), "2");
    // Al crecer la fuente del contenedor, que sus descendientes no heredan, 5em son 100px.
    assert_eq!(t.js(&format!("document.documentElement.style.fontSize = '12px'; document.querySelector('main').className = 'big'; {z}")), "1");
}

#[test]
fn a_table_is_not_a_size_container() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>#c { width: 200px; container-type: inline-size } p { position: relative; z-index: 1 } \
         @container (min-width: 1px) { p { z-index: 2 } }</style><div id=c><p id=p></p></div>",
    )
    .settle();
    let z = "getComputedStyle(document.getElementById('p')).zIndex";
    assert_eq!(t.js(z), "2");
    assert_eq!(t.js(&format!("document.getElementById('c').style.display = 'table'; {z}")), "1");
    assert_eq!(t.js(&format!("document.getElementById('c').style.display = ''; {z}")), "2");
}

#[test]
fn computed_style_lays_out_only_under_a_query_container() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>#c { width: 200px; container-type: inline-size } @container (min-width: 100px) { p { position: relative; z-index: 2 } } \
     </style><div id=c><p id=p></p></div><div id=o></div>",
    )
    .settle();
    let read = "[getComputedStyle(document.getElementById('p')).zIndex, getComputedStyle(document.getElementById('o')).zIndex].join(' ')";
    assert_eq!(t.js(read), "2 auto");
    // Estrechar el contenedor cambia lo de dentro al momento, aunque antes se lea lo de fuera.
    let narrow = format!("document.getElementById('c').style.width = '50px'; document.getElementById('o').style.zIndex = 1; {read}");
    assert_eq!(t.js(&narrow), "auto 1");
}

#[test]
fn transitions_of_an_element_without_style_start_from_starting_style() {
    let mut t = Test::scripted();
    // Con `steps(2, start)` el valor salta a la mitad del camino en cuanto empieza.
    t.load(
        "<!DOCTYPE html><style>.d { position: relative; z-index: 6 } .a { position: relative; z-index: 10; transition: z-index 100s steps(2, start) } \
         @starting-style { .a { z-index: 0 } #s .a { z-index: 4 } } .b .c { z-index: inherit; position: relative } \
         .i { z-index: 8; position: relative; transition: z-index 100s steps(2, start); @starting-style { z-index: 2 } }</style>\
         <div id=p class=a></div><div id=q class='a' hidden></div><div id=s></div><div id=n class=i></div><div id=m class=d></div>",
    )
    .settle();
    // Cambia la pagina, deja pasar un fotograma y lee los `z-index`.
    let mut z = |change: &str, ids: &str| {
        t.js(&format!("var $ = id => document.getElementById(id); {change}"));
        t.tick(100);
        t.js(&format!("'{ids}'.split(' ').map(id => getComputedStyle($(id)).zIndex).join(' ')"))
    };
    // Al cargar la pagina, con sus reglas anidadas; lo que no alcanza ninguna regla, sin ella.
    assert_eq!(z("", "p n m"), "5 5 6");
    // Al mostrarse lo que no se mostraba.
    assert_eq!(z("$('q').hidden = false; $('q').offsetWidth", "q"), "5");
    // Al insertarse; por especificidad manda otra regla de partida.
    assert_eq!(z("var e = document.createElement('div'); e.className = 'a'; e.id = 'e'; $('s').appendChild(e); e.offsetWidth", "e"), "7");
    // Quitado y puesto de nuevo tras una pasada de estilos, vuelve a no tener estilo anterior.
    assert_eq!(z("var p = $('p'); p.remove(); $('q').offsetWidth; document.body.appendChild(p)", "p"), "5");
    // Un cambio posterior parte del estilo que habia, no del de partida.
    assert_eq!(z("$('m').className = 'a'; $('m').offsetWidth", "m"), "8");
    // Lo que se oculta no transiciona: su estilo es ya el final.
    t.js("var e = document.getElementById('m'); e.hidden = true; e.style.zIndex = 3");
    t.tick(100);
    assert_eq!(t.js("getComputedStyle(document.getElementById('m')).zIndex"), "3");
    let rule = "var r = [...document.styleSheets[0].cssRules].find(r => r instanceof CSSStartingStyleRule); \
        [r instanceof CSSGroupingRule, r.cssRules.length, r.cssText.split('\\n')[0]].join(';')";
    assert_eq!(t.js(rule), "true;2;@starting-style {");
}

/// Caja de borde de `#id`, redondeada, como `x,y,ancho,alto`.
const BOX: &str =
    "var box = id => { const r = document.getElementById(id).getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join() };";

#[test]
fn offset_path_places_the_box_inside_scrolled_and_transformed_containers() {
    let mut t = page(&format!(
        "<script>{BOX}</script>\
         <style>#c{{position:relative;width:200px;height:200px;overflow:auto;transform:translate(50px,30px)}} #s{{height:600px}} \
         #b{{position:absolute;left:0;top:0;width:40px;height:10px;offset-path:path('M 100 100 L 100 300');offset-distance:50px}}</style>\
         <div id=c><div id=s></div><div id=b></div></div>"
    ));
    // El ancla (el centro) cae en (100, 150) del contenedor y la caja gira con el camino.
    assert_eq!(t.js("box('b')"), "145,160,10,40");
    assert_eq!(t.js("c.scrollTop = 40; box('b')"), "145,120,10,40");
    assert_eq!(
        t.js("[document.elementFromPoint(150, 140).id, document.elementFromPoint(150, 125).id, document.elementFromPoint(130, 140).id].join()"),
        "b,b,s"
    );
    // Sin giro y con el ancla en una esquina.
    assert_eq!(t.js("b.style.offsetRotate = '0deg'; b.style.offsetAnchor = '0 0'; box('b')"), "150,140,40,10");
    assert_eq!(t.js("b.style.offsetPath = 'none'; box('b')"), "50,-10,40,10");
}

#[test]
fn offset_distance_wraps_closed_paths_and_stops_at_the_ends_of_open_ones() {
    let mut t = page(&format!(
        "<script>{BOX}</script>\
         <style>#b{{position:absolute;left:0;top:0;width:20px;height:10px;offset-path:path('M 100 100 H 200 V 200 H 100 Z')}}</style><div id=b></div>"
    ));
    let mut at = |d: &str| t.js(&format!("b.style.offsetDistance = '{d}'; box('b')"));
    // La costura: al 0 % y al 100 % es el mismo punto, con la direccion del primer tramo.
    assert_eq!([at("0%"), at("100%"), at("200%")], ["90,95,20,10", "90,95,20,10", "90,95,20,10"]);
    // Negativas: dan la vuelta, hasta el tramo de vuelta a la izquierda.
    assert_eq!([at("-25%"), at("-12.5%")], ["90,195,20,10", "95,140,10,20"]);
    assert_eq!([at("150%"), at("250px")], ["195,190,10,20", "140,195,20,10"]);
    t.js("b.style.offsetPath = \"path('M 100 100 H 200')\"");
    let mut at = |d: &str| t.js(&format!("b.style.offsetDistance = '{d}'; box('b')"));
    assert_eq!([at("-30px"), at("150%"), at("1000px")], ["90,95,20,10", "190,95,20,10", "190,95,20,10"]);
    // Sin longitud: el punto, sin giro, sea cual sea la distancia.
    t.js("b.style.offsetPath = \"path('M 50 60')\"");
    let mut at = |d: &str| t.js(&format!("b.style.offsetDistance = '{d}'; box('b')"));
    assert_eq!([at("0px"), at("80%")], ["40,55,20,10", "40,55,20,10"]);
    assert_eq!(t.js("b.style.offsetPath = \"path('M 50 60 L 50 60 Z')\"; box('b')"), "40,55,20,10");
}

#[test]
fn offset_path_urls_follow_the_shape_they_name() {
    let mut t = page(&format!(
        "<script>{BOX}</script>\
         <style>#b,#h{{position:absolute;left:0;top:0;width:20px;height:10px;offset-distance:50%;offset-rotate:0deg}} #b{{offset-path:url(#p)}}</style>\
         <div id=b></div><svg width=10 height=10><path id=p d='M 0 100 h 200'/></svg><div id=h></div>"
    ));
    assert_eq!(t.js("box('b')"), "90,95,20,10");
    // Cambiar el trazado rehace la geometria de quien lo usa, aunque su estilo no cambie.
    assert_eq!(t.tick(0).js("p.setAttribute('d', 'M 0 200 h 400'); box('b')"), "190,195,20,10");
    // Sin el nodo, el camino es el punto (0, 0).
    assert_eq!(t.js("p.remove(); box('b')"), "-10,-5,20,10");
    // Un camino de otro arbol de sombra no vale.
    t.js("const s = h.attachShadow({mode:'open'}); s.innerHTML = '<svg width=10 height=10><path id=q d=\"M 0 100 h 200\"/></svg>'");
    assert_eq!(t.js("b.style.offsetPath = 'url(#q)'; box('b')"), "-10,-5,20,10");
}

#[test]
fn offset_path_urls_pick_up_a_shape_that_appears() {
    let mut t = page(
        "<div id=b style='position:absolute;width:20px;height:10px;offset-distance:50%;offset-path:url(#r)'></div>\
         <svg width=10 height=10><rect id=r width=0 height=5 /></svg>",
    );
    assert_eq!(t.js("Math.round(b.getBoundingClientRect().x)"), "-10");
    assert_eq!(t.js("r.setAttribute('width', '100'); Math.round(b.getBoundingClientRect().x) > 0"), "true");
}

#[test]
fn offset_path_is_a_containing_block_and_counts_as_scrollable_overflow() {
    let mut t = page(&format!(
        "<script>{BOX}</script>\
         <div id=c style='width:200px;height:200px;overflow:auto'>\
         <div id=b style='width:20px;height:10px;offset-path:path(\"M 0 0 H 500\");offset-distance:100%;offset-rotate:0deg'>\
         <div id=f style='position:fixed;left:2px;top:3px;width:4px;height:4px'></div></div></div>"
    ));
    assert_eq!(t.js("[box('b'), box('f'), c.scrollWidth].join(' ')"), "490,-5,20,10 492,-2,4,4 510");
    assert_eq!(
        t.js("['offsetPath','offsetDistance','offsetRotate','offsetAnchor','offsetPosition'].map(p => getComputedStyle(b)[p]).join('|')"),
        "path(\"M 0 0 H 500\")|100%|0deg|auto|normal"
    );
    assert_eq!(
        t.js("b.style.offset = 'path(\"M 0 0 H 2\") reverse 50%'; [b.style.offset, getComputedStyle(b).offsetRotate].join('|')"),
        "path(\"M 0 0 H 2\") 50% reverse|auto 180deg"
    );
}

#[test]
fn registered_custom_properties_compose_and_keep_their_functions() {
    let mut t = page("<div id=d></div>");
    t.js("CSS.registerProperty({ name: '--n', syntax: '<number>+', inherits: false, initialValue: '1 2' })");
    t.js("CSS.registerProperty({ name: '--t', syntax: '<transform-list>', inherits: false, initialValue: 'translateX(100px) scale(2)' })");
    let value = |name: &str| format!("getComputedStyle(d).getPropertyValue('{name}')");
    // El valor computado conserva las funciones como se escribieron, con las longitudes en px.
    t.js("d.style.setProperty('--t', 'translateX(10em) skewX(5deg)')");
    assert_eq!(t.js(&value("--t")), "translateX(160px) skewX(5deg)");
    t.js("d.style.removeProperty('--t')");
    let half = |t: &mut Test, frames: &str| {
        t.js(&format!("var a = d.animate({frames}, {{ duration: 1000, composite: 'add' }}); a.pause(); a.currentTime = 500"));
    };
    half(&mut t, "{ '--n': ['10 20', '30 40'] }");
    assert_eq!(t.js(&value("--n")), "21 32");
    t.js("a.cancel()");
    // El fotograma que falta es lo de debajo, sin sumarlo otra vez.
    half(&mut t, "{ '--n': '30 40' }");
    assert_eq!(t.js(&value("--n")), "16 22");
    t.js("a.cancel()");
    half(&mut t, "{ '--t': ['translateX(200px) scale(3)', 'translateX(300px) scale(4)'] }");
    assert_eq!(t.js(&value("--t")), "translateX(100px) scale(2) translateX(250px) scale(3.5)");
}

#[test]
fn an_animation_at_its_very_end_is_still_interpolated() {
    let mut t = page("<div id=d></div>");
    t.js("var a = d.animate({ strokeDasharray: ['5px 10px 15px', '1px 2px'] }, { duration: 1000, fill: 'forwards' }); a.pause(); a.currentTime = 1000");
    // Las dos listas repetidas, como a mitad de camino.
    assert_eq!(t.js("getComputedStyle(d).strokeDasharray"), "1px, 2px, 1px, 2px, 1px, 2px");
}
