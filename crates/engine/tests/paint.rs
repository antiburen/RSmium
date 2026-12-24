//! Pintado: se rasteriza la lista y se comprueban pixeles.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn shot(html: &str) -> (Test, Vec<u8>) {
    let mut t = Test::sized(300, 200, 1.0);
    t.load(&format!("<!DOCTYPE html><body style='margin:0'>{html}"));
    let list = t.paint();
    let px = raster(&list, 300, 200);
    (t, px)
}

fn near(a: (u8, u8, u8), b: (u8, u8, u8)) -> bool {
    a.0.abs_diff(b.0) <= 6 && a.1.abs_diff(b.1) <= 6 && a.2.abs_diff(b.2) <= 6
}

macro_rules! px {
    ($px:expr, $x:expr, $y:expr, $c:expr) => {
        let got = pixel(&$px, 300, $x, $y);
        assert!(near(got, $c), "({}, {}) = {:?}, se esperaba {:?}", $x, $y, got, $c);
    };
}

const WHITE: (u8, u8, u8) = (255, 255, 255);
const RED: (u8, u8, u8) = (255, 0, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const GREEN: (u8, u8, u8) = (0, 128, 0);

#[test]
fn backgrounds_borders_and_radius() {
    let (_, p) =
        shot("<div style='margin:10px;width:100px;height:60px;border:10px solid blue;border-radius:30px;background:red;background-clip:padding-box'></div>");
    px!(p, 60, 50, RED);
    px!(p, 60, 15, BLUE);
    px!(p, 15, 50, BLUE);
    // La esquina redondeada deja ver el lienzo.
    px!(p, 12, 12, WHITE);
    px!(p, 200, 50, WHITE);
}

#[test]
fn canvas_background_comes_from_body() {
    let (_, p) = shot("<style>body{background:green}</style><div style='height:10px'></div>");
    px!(p, 150, 190, GREEN);
}

#[test]
fn layers_gradients_and_positioned_images() {
    let mut t = Test::sized(300, 200, 1.0);
    t.resource("https://example.test/dir/b.png", "image/png", png(20, 20, [0, 0, 255, 255]));
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div style='width:200px;height:100px;background:url(b.png) no-repeat right 10px bottom 10px, linear-gradient(to right, red 50%, green 50%)'></div>
         <div style='width:60px;height:40px;background:url(b.png) repeat-x 0 0 / 10px 10px'></div>",
    );
    let p = raster(&t.paint(), 300, 200);
    px!(p, 50, 50, RED);
    px!(p, 150, 20, GREEN);
    px!(p, 180, 80, BLUE);
    px!(p, 165, 80, GREEN);
    px!(p, 55, 105, BLUE);
    px!(p, 30, 115, WHITE);
}

#[test]
fn opacity_transform_and_clipping() {
    let (_, p) = shot(
        "<div style='width:100px;height:50px;background:red;opacity:.5'></div>
         <div style='width:40px;height:40px;background:blue;transform:translate(200px,20px)'></div>
         <div style='width:50px;height:50px;overflow:hidden;position:absolute;left:0;top:140px'><div style='width:200px;height:200px;background:green'></div></div>",
    );
    px!(p, 50, 25, (255, 128, 128));
    px!(p, 220, 90, BLUE);
    px!(p, 20, 70, WHITE);
    px!(p, 25, 160, GREEN);
    px!(p, 60, 160, WHITE);
}

#[test]
fn stacking_order_and_fixed_attachment() {
    let (_, p) = shot(
        "<div style='position:absolute;z-index:2;left:0;top:0;width:50px;height:50px;background:red'></div>
         <div style='position:absolute;z-index:1;left:25px;top:25px;width:50px;height:50px;background:blue'></div>",
    );
    px!(p, 40, 40, RED);
    px!(p, 60, 60, BLUE);
}

#[test]
fn text_is_drawn_with_its_color_and_decorations() {
    let (_, p) = shot("<p style='margin:0;font:40px Arial;color:red;text-decoration:underline'>MMMM</p>");
    let reds = (0..300 * 60).filter(|i| near(pixel(&p, 300, i % 300, i / 300), RED)).count();
    assert!(reds > 800, "{reds}");
    // El subrayado llena una fila entera bajo las letras.
    assert!((36..48).any(|y| (5..120).all(|x| near(pixel(&p, 300, x, y), RED))));
}

#[test]
fn object_fit_and_broken_images() {
    let mut t = Test::sized(300, 200, 1.0);
    t.resource("https://example.test/dir/w.png", "image/png", png(40, 20, [255, 0, 0, 255]));
    t.load("<!DOCTYPE html><body style='margin:0'><img src=w.png style='width:100px;height:100px;object-fit:contain;background:blue;display:block'><img id=r src=rota.png alt='no hay imagen'>");
    let p = raster(&t.paint(), 300, 200);
    px!(p, 50, 50, RED);
    px!(p, 50, 10, BLUE);
    px!(p, 50, 90, BLUE);
    assert!(t.rect("r")[2] > 50.0, "el texto alternativo ocupa sitio");
}

#[test]
fn visited_links_only_change_paint() {
    let mut t = Test::sized(300, 200, 1.0);
    t.load("<!DOCTYPE html><style>a:link{color:blue} a:visited{color:red;font-size:50px}</style><body style='margin:0'><a id=a href='#x' style='font:40px Arial'>MMMM</a><p id=x>");
    t.click_on("a");
    // Para los estilos (y los scripts) el enlace sigue sin visitar; solo cambia el color pintado.
    assert_eq!(t.style("a", "color"), "rgb(0, 0, 255)");
    assert_eq!(t.style("a", "font-size"), "40px");
    let p = raster(&t.paint(), 300, 200);
    let reds = (0..300 * 50).filter(|i| near(pixel(&p, 300, i % 300, i / 300), RED)).count();
    assert!(reds > 500, "{reds}");
}

#[test]
fn a_visited_link_under_a_filter_is_painted_as_unvisited() {
    let mut t = Test::sized(300, 300, 1.0);
    // Cada franja de 50 px con un enlace al mismo sitio: la primera sin filtro, las demas con uno
    // en el enlace o en un antecesor.
    t.load(
        "<!DOCTYPE html><style>a{font:40px Arial;text-decoration:none} a:link{color:blue} a:visited{color:red}
         div,svg{display:block;height:50px}</style><body style='margin:0'>
         <svg width=0 height=0 style='position:absolute'><filter id=f color-interpolation-filters=sRGB><feOffset /></filter></svg>
         <div><a id=a href='#x'>MMMM</a></div>
         <div style='filter:opacity(1)'><a href='#x'>MMMM</a></div>
         <div style='filter:url(#f)'><p style='margin:0'><a href='#x' style='position:relative'>MMMM</a></p></div>
         <div style='backdrop-filter:opacity(1)'><a href='#x'>MMMM</a></div>
         <div><a href='#x' style='filter:opacity(1)'>MMMM</a></div>
         <svg width=300 height=50 style='filter:opacity(1)'><a href='#x'><text y=40 fill=currentColor style='font:40px Arial'>MMMM</text></a></svg>",
    );
    t.click_on("a");
    let p = raster(&t.paint(), 300, 300);
    let count = |band: u32, color| (band * 50 * 300..(band + 1) * 50 * 300).filter(|i| near(pixel(&p, 300, i % 300, i / 300), color)).count();
    assert!(count(0, RED) > 500, "{}", count(0, RED));
    for band in 1..6 {
        assert_eq!(count(band, RED), 0, "franja {band}");
    }
    for band in 1..5 {
        assert!(count(band, BLUE) > 500, "franja {band}: {}", count(band, BLUE));
    }
}

#[test]
fn inline_svg_and_svg_images() {
    let mut t = Test::sized(300, 200, 1.0);
    t.resource(
        "https://example.test/dir/i.svg",
        "image/svg+xml",
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><rect width='10' height='10' fill='blue'/></svg>",
    );
    t.load(
        "<!DOCTYPE html><style>.c{fill:green}</style><body style='margin:0'>
         <svg width=100 height=100 viewBox='0 0 10 10' style='display:block'><rect width=5 height=10 fill=red /><circle class=c cx=7.5 cy=5 r=2 /></svg>
         <img src=i.svg width=60 height=60>",
    );
    let p = raster(&t.paint(), 300, 200);
    px!(p, 20, 50, RED);
    px!(p, 75, 50, GREEN);
    px!(p, 75, 10, WHITE);
    px!(p, 30, 130, BLUE);
}

#[test]
fn svg_fills_follow_the_color_scheme() {
    let mut t = Test::sized(300, 200, 1.0);
    t.load(
        "<!DOCTYPE html><style>.d{color-scheme:dark} .f{fill:light-dark(rgb(255,0,0),rgb(0,0,255))} .s{stroke:light-dark(red,color-mix(in srgb,LIGHT-DARK(red,rgb(0,128,0)),rgb(0,128,0)))}</style><body style='margin:0'>
         <svg width=40 height=40 style='display:block'><rect class=f width=40 height=40 /></svg>
         <div class=d><svg width=40 height=40 style='display:block'><rect class=f width=40 height=40 /></svg>
         <svg width=40 height=40 style='display:block'><rect class=s x=10 y=10 width=20 height=20 fill=none stroke-width=10 /></svg></div>",
    );
    let p = raster(&t.paint(), 300, 200);
    px!(p, 20, 20, RED);
    px!(p, 20, 60, BLUE);
    px!(p, 10, 100, GREEN);
}

#[test]
fn device_scale_draws_sharper_not_bigger_layout() {
    let mut t = Test::sized(600, 400, 2.0);
    t.load("<!DOCTYPE html><body style='margin:0'><div id=d style='width:100px;height:50px;background:red'></div>");
    assert_eq!(t.rect("d")[2], 100.0);
    let p = raster(&t.paint(), 600, 400);
    assert!(near(pixel(&p, 600, 190, 90), RED) && near(pixel(&p, 600, 210, 90), WHITE));
}

#[test]
fn transitions_animate_and_request_frames() {
    let mut t = Test::sized(300, 200, 1.0);
    t.load("<!DOCTYPE html><style>#d{width:100px;height:100px;background:red;opacity:1;transition:opacity 1s linear} #d:hover{opacity:0}</style><body style='margin:0'><div id=d></div>");
    t.paint();
    let frames = t.host.frames;
    t.move_to(50, 50);
    assert!(t.host.frames > frames, "la transicion pide fotogramas");
    t.tick(500);
    let o: f32 = t.style("d", "opacity").parse().unwrap();
    assert!(o > 0.3 && o < 0.7, "{o}");
    // Solo se dana la caja animada.
    assert!(t.host.damage.iter().all(|d| d.is_some_and(|r| r.w <= 102 && r.h <= 102)), "{:?}", t.host.damage);
    t.tick(600);
    assert_eq!(t.style("d", "opacity"), "0");
    let frames = t.host.frames;
    t.tick(100).tick(100);
    assert_eq!(t.host.frames, frames, "terminada, no pide mas");
}

#[test]
fn keyframe_animations_stop_while_hidden() {
    let mut t = Test::sized(300, 200, 1.0);
    t.load("<!DOCTYPE html><style>@keyframes k{from{margin-left:0}to{margin-left:100px}} #d{width:10px;height:10px;animation:k 1s linear infinite}</style><body style='margin:0'><div id=d></div>");
    t.tick(250);
    let x = t.rect("d")[0];
    assert!(x > 5.0 && x < 60.0, "{x}");
    t.page.set_visible(&mut t.host, false);
    let frames = t.host.frames;
    t.tick(300).tick(300);
    assert_eq!(t.host.frames, frames, "oculta, no pide fotogramas");
    t.page.set_visible(&mut t.host, true);
    assert_eq!(t.host.damage.last(), Some(&None));
}

#[test]
fn mask_icons_are_used_instead_of_their_fallback() {
    let mut t = Test::new();
    let icon = "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20'/></svg>\")";
    t.load(&format!(
        "<!DOCTYPE html><style>body{{margin:0;background:black}} i{{display:block;width:20px;height:20px}}
         @supports not ((-webkit-mask-image:none) or (mask-image:none)){{i{{background-image:{icon}}}}}
         @supports (-webkit-mask-image:none) or (mask-image:none){{i{{-webkit-mask-image:{icon};mask-image:{icon};background-color:white}}}}</style><i></i>"
    ));
    let p = raster(&t.paint(), 40, 40);
    assert_eq!(pixel(&p, 40, 10, 10), (255, 255, 255));
}

/// Una mascara opaca en toda su caja (el truco de Safari para forzar una capa, como el video de
/// la portada de apple.com) es solo un recorte: sin capa, un video dentro puede componerse debajo
/// de la pagina. Lo que sobresale de la caja sigue recortado, con sus esquinas.
#[test]
fn an_opaque_mask_is_a_clip_without_a_layer() {
    let mut t = Test::new();
    let page = |mask: &str| {
        format!(
            "<!DOCTYPE html><style>body{{margin:0;background:black}} div{{position:absolute;left:10px;top:10px;width:20px;height:20px;border-radius:10px;background:white;mask-image:{mask}}}
             b{{position:absolute;left:15px;top:0;width:20px;height:20px;background:white}}</style><div><b></b></div>"
        )
    };
    t.load(&page("radial-gradient(white,black)"));
    let list = t.paint();
    assert!(!list.items.iter().any(|i| matches!(i, rsm_gfx::Item::PushLayer { .. })), "sin capa: {:?}", list.items);
    let p = raster(&list, 60, 40);
    let on = |x, y| pixel(&p, 60, x, y).0 > 200;
    assert!(on(20, 20) && on(26, 20), "dentro de la caja se ve");
    assert!(!on(35, 15) && !on(11, 11), "fuera de la caja y en la esquina, recortado");
    // Con transparencia sigue siendo una mascara de verdad.
    t.load(&page("linear-gradient(to right,transparent 50%,#000 50%)"));
    let list = t.paint();
    assert!(list.items.iter().any(|i| matches!(i, rsm_gfx::Item::PushLayer { .. })));
    let p = raster(&list, 60, 40);
    assert!(pixel(&p, 60, 14, 20).0 < 50 && pixel(&p, 60, 26, 20).0 > 200);
}

/// `isolation: isolate` sin mezclas dentro no abre capa (las tarjetas con video de apple.com);
/// con un hijo que se mezcla, si, y la mezcla se queda dentro del grupo.
#[test]
fn isolation_only_groups_when_something_blends_inside() {
    let mut t = Test::new();
    let page = |blend: &str| {
        format!(
            "<!DOCTYPE html><style>body{{margin:0;background:red}} div{{isolation:isolate;width:20px;height:20px;background:white}}
             b{{display:block;position:relative;width:20px;height:20px;background:white;mix-blend-mode:{blend}}}</style><div><b></b></div>"
        )
    };
    let layers = |l: &rsm_gfx::DisplayList| l.items.iter().filter(|i| matches!(i, rsm_gfx::Item::PushLayer { .. })).count();
    t.load(&page("normal"));
    assert_eq!(layers(&t.paint()), 0);
    t.load(&page("difference"));
    let list = t.paint();
    assert_eq!(layers(&list), 2, "el grupo aislado y el hijo que se mezcla");
    // Blanco menos blanco dentro del grupo: negro, sin tocar el rojo de detras.
    let p = raster(&list, 40, 40);
    assert_eq!(pixel(&p, 40, 10, 10), (0, 0, 0));
}

#[test]
fn masks_keep_only_what_their_images_cover() {
    let mut t = Test::new();
    let square = "linear-gradient(#000,#000)";
    t.load(&format!(
        "<!DOCTYPE html><style>body{{margin:0;background:black}} div{{position:absolute;left:0;width:20px;height:20px;background:white}}</style>
         <div style='top:0;mask-image:linear-gradient(to right,transparent 50%,#000 50%)'></div>
         <div style='top:20px;-webkit-mask:{square} 0 0/10px 10px no-repeat'><b style='position:absolute;inset:0;background:white'></b></div>
         <div style='top:40px;mask:{square} 5px 5px/10px 10px no-repeat exclude,{square}'></div>
         <div style='top:60px;-webkit-mask:{square} 0 0/10px 20px no-repeat,{square};-webkit-mask-composite:source-in'></div>
         <div style='top:80px;mask:{square} 5px 5px/10px 10px no-repeat;mask-composite:subtract'></div>
         <div style='top:100px;mask-image:none'></div>"
    ));
    let p = raster(&t.paint(), 40, 120);
    let on = |x, y| pixel(&p, 40, x, y).0 > 200;
    // Degradado: solo la mitad derecha.
    assert!(!on(4, 10) && on(15, 10));
    // Tamano y repeticion; la mascara alcanza tambien a los descendientes.
    assert!(on(4, 24) && !on(15, 24) && !on(4, 35));
    // Marco: la primera imagen quita el centro de la segunda.
    assert!(on(2, 50) && !on(10, 50));
    // Interseccion con el nombre antiguo.
    assert!(on(4, 70) && !on(15, 70));
    // Con una sola imagen la combinacion no cuenta.
    assert!(on(10, 90) && !on(2, 90));
    assert!(on(10, 110));
}

/// Las referencias de un `<svg>` (`<use>`, `url(#...)`) se buscan en el indice de ids del
/// documento, no recorriendolo entero en cada pintado; un elemento HTML anterior con el mismo id
/// no tapa al SVG.
#[test]
fn svg_references_use_the_id_index() {
    let (_, p) = shot(
        "<div id=icono style='height:20px'></div>
         <svg width=0 height=0 style='position:absolute'><defs><symbol id=icono viewBox='0 0 10 10'><rect width=10 height=10 fill=red /></symbol>
         <linearGradient id=azul><stop offset=0 stop-color=blue /><stop offset=1 stop-color=blue /></linearGradient></defs></svg>
         <svg width=40 height=40 style='display:block'><use href='#icono' /></svg>
         <svg width=40 height=40 style='display:block'><rect width=40 height=40 fill='url(#azul)' /></svg>",
    );
    px!(p, 20, 40, RED);
    px!(p, 20, 80, BLUE);
}

/// Imagen de 30 x 30 con nueve cuadros: rojo, verde y azul arriba; negro en el centro de la fila
/// de en medio; el resto, de otros tonos.
fn nine_squares() -> String {
    let cells = ["#f00", "#008000", "#00f", "#ff0", "#000", "#0ff", "#f0f", "#808080", "#800000"];
    let rects: String =
        cells.iter().enumerate().map(|(k, c)| format!("<rect x='{}' y='{}' width='10' height='10' fill='{c}'/>", k % 3 * 10, k / 3 * 10)).collect();
    format!("<svg xmlns='http://www.w3.org/2000/svg' width='30' height='30'>{rects}</svg>")
}

#[test]
fn border_images_replace_the_borders() {
    let mut t = Test::sized(300, 200, 1.0);
    t.resource("https://example.test/dir/n.svg", "image/svg+xml", nine_squares());
    t.load(
        "<!DOCTYPE html><style>body{margin:0;background:white} div{position:absolute;width:80px;height:60px;border:10px solid gray;border-radius:20px}</style>
         <div style='left:0;top:0;border-image:url(n.svg) 10'></div>
         <div style='left:110px;top:0;border-image:url(n.svg) 10 fill / 10px / 5px'></div>
         <div style='left:0;top:100px;border-image:url(falta.png) 10;border-radius:0'></div>
         <div style='left:100px;top:100px;width:40px;height:20px;border:0;border-image:linear-gradient(blue,blue) fill 0 / / 0 30px;border-radius:0'></div>
         <div style='left:250px;top:150px;width:0;height:0;border:0;border-image:linear-gradient(blue,blue) fill 0 / / 20px'></div>",
    );
    t.settle();
    let p = raster(&t.paint(), 300, 200);
    // Esquinas y lados, sin que las esquinas redondeadas los recorten; el centro queda vacio.
    px!(p, 1, 1, RED);
    px!(p, 50, 5, GREEN);
    px!(p, 95, 5, BLUE);
    px!(p, 5, 40, (255, 255, 0));
    px!(p, 50, 40, WHITE);
    // Con `fill` el centro se pinta, y `outset` saca la imagen de la caja.
    px!(p, 160, 40, (0, 0, 0));
    px!(p, 207, 40, (0, 255, 255));
    px!(p, 213, 40, (0, 255, 255));
    px!(p, 217, 40, WHITE);
    // Sin imagen, los bordes de siempre.
    px!(p, 5, 130, (128, 128, 128));
    // Un degradado con `outset` rellena tambien a los lados de la caja.
    px!(p, 75, 110, BLUE);
    px!(p, 165, 110, BLUE);
    px!(p, 175, 110, WHITE);
    // Una caja sin tamano tambien la pinta, hacia fuera.
    px!(p, 265, 165, BLUE);
    px!(p, 275, 150, WHITE);
}

/// `backface-visibility: hidden` mira la cara segun las transformaciones del contexto 3D: la
/// propia y, con `preserve-3d`, las de los ancestros.
#[test]
fn hidden_back_faces_are_not_painted() {
    let mut t = Test::sized(300, 200, 1.0);
    t.load(
        "<!DOCTYPE html><style>body{margin:0;background:white} .c{position:absolute;width:40px;height:40px;top:0}
         .c>div{position:absolute;inset:10px} .h{backface-visibility:hidden} .y{transform:rotateY(180deg)} .p{transform-style:preserve-3d}</style>
         <div class='c h y' style='left:0;background:red'></div>
         <div class='c y' style='left:50px;background:gray'><div class=h style='background:green'></div></div>
         <div class='c y p' style='left:100px;background:gray'><div class=h style='background:green'></div></div>
         <div class='c p y' style='left:150px;background:gray'><div class=h style='background:green'></div><div class='h y' style='background:blue'></div></div>
         <div class='c p' style='left:200px;background:gray'><div class=h style='background:green'></div><div class='h' style='background:blue;transform:rotate3d(1,0,0,180deg)'></div></div>
         <div class='c y p' style='left:250px;background:gray;opacity:.99'><div class=h style='background:green'></div></div>
         <div class='c h' style='left:0;top:50px;background:red;transform:scaleX(-1)'></div>
         <div class='c h' style='left:50px;top:50px;background:red;transform:rotateX(180deg) rotateY(180deg)'></div>
         <div class='c h y p' style='left:100px;top:50px;background:red'><div style='background:green'></div></div>
         <div class='c h y p' style='left:150px;top:50px;background:red'><div class=y style='background:green'></div></div>",
    );
    let p = raster(&t.paint(), 300, 200);
    let at = |x: u32, y: u32| pixel(&p, 300, x, y);
    assert_eq!(at(5, 5), WHITE, "girada y oculta");
    assert_eq!(at(70, 20), GREEN, "padre plano: cuenta solo la propia");
    assert!(near(at(120, 20), (128, 128, 128)), "en 3D hereda el giro del padre");
    assert_eq!(at(170, 20), BLUE, "dos giros dejan la cara de delante");
    assert_eq!(at(220, 20), GREEN);
    assert!(near(at(270, 20), GREEN), "la opacidad aplana");
    assert_eq!(at(20, 70), RED, "reflejar en 2D no vuelve la cara");
    assert_eq!(at(70, 70), RED);
    assert_eq!(at(120, 70), WHITE, "sin transformacion propia se oculta con su padre");
    assert_eq!(at(170, 70), GREEN, "con ella decide su cara");
}

/// `clip` deja ver solo su rectangulo de una caja posicionada (lo usan para ocultar a la vista los
/// enlaces de «saltar al contenido»), tampoco recibe clics fuera de el, y a las demas no les hace
/// nada.
#[test]
fn clip_shows_only_its_rectangle_of_a_positioned_box() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><style>div{width:40px;height:40px;background:red}</style>
         <div id=hidden style='position:absolute;left:0;top:0;background:blue;clip:rect(0, 0, 0, 0)'></div>
         <div id=part style='position:absolute;left:100px;top:0;clip:rect(10px 30px auto auto)'><div style='background:blue;height:20px'></div></div>
         <div id=flow style='clip:rect(0, 0, 0, 0)'></div>",
    );
    let at = |t: &mut Test, x: u32, y: u32| t.js(&format!("var e = document.elementFromPoint({x}, {y}); e.id || e.parentNode.id || e.nodeName"));
    assert_eq!(at(&mut t, 20, 20), "flow");
    assert_eq!(at(&mut t, 105, 30), "part");
    assert_eq!(at(&mut t, 135, 30), "BODY");
    let computed = t.js("[getComputedStyle(part).clip, getComputedStyle(flow).clip, getComputedStyle(document.body).clip].join('|')");
    assert_eq!(computed, "rect(10px, 30px, auto, auto)|rect(0px, 0px, 0px, 0px)|auto");
    let list = t.paint();
    let p = raster(&list, 800, 600);
    let px = |x: u32, y: u32| pixel(&p, 800, x, y);
    // El que esta en el flujo (debajo del oculto, en el mismo sitio) se ve entero.
    assert!(near(px(20, 20), RED), "{:?}", px(20, 20));
    assert!(near(px(105, 15), BLUE), "{:?}", px(105, 15));
    assert!(near(px(105, 30), RED), "{:?}", px(105, 30));
    assert!(near(px(105, 5), WHITE), "{:?}", px(105, 5));
    assert!(near(px(135, 15), WHITE), "{:?}", px(135, 15));
}

/// `mask-mode` y los `<mask>` del documento: con luminancia, lo negro de una mascara opaca oculta.
#[test]
fn masks_by_luminance_and_by_mask_elements() {
    let (_, p) = shot(
        "<style>div{position:absolute;left:0;width:40px;height:20px;background:blue} .half{mask-image:linear-gradient(to right,black 50%,white 50%)}</style>
         <div class=half style='top:0'></div>
         <div class=half style='top:20px;mask-mode:luminance'></div>
         <div style='top:40px;mask-image:url(#light)'></div>
         <div style='top:60px;mask-image:url(#solid)'></div>
         <div style='top:80px;mask-image:url(#solid);mask-mode:luminance'></div>
         <div style='top:100px;mask:url(#light) alpha'></div>
         <div style='top:120px;mask-image:url(#nada)'></div>
         <svg width=0 height=0 style='position:absolute'>
           <mask id=light><rect x=0 y=0 width=20 height=20 fill=white /><rect x=20 y=0 width=20 height=20 fill=black /></mask>
           <mask id=solid style='mask-type:alpha'><rect x=0 y=0 width=20 height=20 fill=black /></mask>
         </svg>",
    );
    // Sin `mask-mode`, una imagen cuenta por su alfa.
    px!(p, 10, 10, BLUE);
    px!(p, 30, 10, BLUE);
    px!(p, 10, 30, WHITE);
    px!(p, 30, 30, BLUE);
    // Un `<mask>` cuenta por su luminancia, o por su alfa con `mask-type: alpha`.
    px!(p, 10, 50, BLUE);
    px!(p, 30, 50, WHITE);
    px!(p, 10, 70, BLUE);
    px!(p, 30, 70, WHITE);
    // `mask-mode` manda sobre `mask-type`.
    px!(p, 10, 90, WHITE);
    px!(p, 10, 110, BLUE);
    px!(p, 30, 110, BLUE);
    // Lo que no nombra un `<mask>` no deja ver nada.
    px!(p, 10, 130, WHITE);
}

/// `background-blend-mode`: las capas del fondo se mezclan entre si y con su color, no con lo que
/// hay detras de la caja.
#[test]
fn background_layers_blend_among_themselves() {
    let (_, p) = shot(
        "<style>body{background:green} div{position:absolute;left:0;width:20px;height:20px;background:linear-gradient(blue,blue),red}</style>
         <div style='top:0'></div>
         <div style='top:20px;background-blend-mode:multiply'></div>
         <div style='top:40px;background-blend-mode:screen'></div>
         <div style='top:60px;background-color:transparent;background-blend-mode:difference'></div>
         <div style='top:80px;background-image:linear-gradient(white,white),linear-gradient(blue,blue);background-blend-mode:difference,normal'></div>",
    );
    px!(p, 10, 10, BLUE);
    px!(p, 10, 30, (0, 0, 0));
    px!(p, 10, 50, (255, 0, 255));
    px!(p, 10, 70, BLUE);
    px!(p, 10, 90, (255, 255, 0));
    px!(p, 30, 10, GREEN);
}
