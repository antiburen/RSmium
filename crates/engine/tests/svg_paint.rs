//! Lo que pinta el SVG de una pagina, mirando los pixeles.

#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_gfx::{RenderOptions, Renderer};

struct Picture {
    bytes: Vec<u8>,
    width: usize,
}

impl Picture {
    fn of(body: &str) -> Picture {
        let mut t = Test::new();
        t.load(&format!("<!DOCTYPE html><style>body {{ margin: 0; background: white }} svg {{ display: block }}</style><body>{body}"));
        let list = t.paint();
        let r = Renderer::new(RenderOptions { threads: 1, ..Default::default() }, 4 << 20, 1 << 20);
        let mut bytes = vec![0u8; (W * H * 4) as usize];
        r.render(&list, &mut bytes, W, H, W as usize * 4, &[]);
        Picture { bytes, width: W as usize }
    }

    /// Rojo, verde y azul del pixel.
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let o = (y * self.width + x) * 4;
        [self.bytes[o + 2], self.bytes[o + 1], self.bytes[o]]
    }
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const LIME: [u8; 3] = [0, 255, 0];
const WHITE: [u8; 3] = [255, 255, 255];

#[test]
fn references_inside_a_shadow_tree_are_looked_up_there() {
    // Como los iconos de los componentes web: una mascara y un `<use>` dentro de su sombra, y un
    // id igual fuera que no les toca.
    let p = Picture::of(
        "<svg width=40 height=20><defs><mask id=m><rect width=40 height=20 fill=white /></mask><rect id=r width=40 height=20 /></defs></svg>\
         <div><template shadowrootmode=open><style>svg { display: block }</style>\
           <svg width=40 height=20><mask id=m><rect width=20 height=20 fill=white /></mask><rect width=40 height=20 fill=red mask='url(#m' /></svg>\
           <svg width=40 height=20><defs><rect id=r width=10 height=20 fill=blue /></defs><use href='#r' /></svg>\
         </template></div>",
    );
    assert_eq!(p.at(10, 30), RED);
    assert_eq!(p.at(30, 30), WHITE);
    assert_eq!(p.at(5, 50), BLUE);
    assert_eq!(p.at(15, 50), WHITE);
}

#[test]
fn sheet_rules_on_a_hidden_target_reach_the_use() {
    // Un sprite oculto cuyo simbolo, o `<svg>`, lleva el color en una clase.
    let p = Picture::of(
        "<style>.h { display: none } .a { fill: red } .b { fill: blue }</style>\
         <div class=h><svg id=i class=a width=40 height=20><path d='M0 0h40v20H0z'/></svg>\
           <svg><symbol id=j class=b viewBox='0 0 40 20'><path d='M0 0h40v20H0z'/></symbol></svg></div>\
         <svg width=40 height=20><use href='#i'/></svg><svg width=40 height=20><use href='#j'/></svg>",
    );
    assert_eq!(p.at(10, 10), RED);
    assert_eq!(p.at(10, 30), BLUE);
}

#[test]
fn markers_go_at_the_vertices() {
    let p = Picture::of(
        "<svg width=200 height=100>
           <defs><marker id=m markerWidth=10 markerHeight=10 refX=5 refY=5 markerUnits=userSpaceOnUse><rect width=10 height=10 fill=red /></marker></defs>
           <polyline points='20,20 100,20 100,80' fill=none marker-start='url(#m)' marker-mid='url(#m)' marker-end='url(#m)' />
         </svg>",
    );
    for (x, y) in [(17, 17), (23, 23), (100, 20), (100, 80)] {
        assert_eq!(p.at(x, y), RED, "{x},{y}");
    }
    assert_eq!(p.at(60, 20), WHITE);
    assert_eq!(p.at(60, 50), WHITE);
}

#[test]
fn marker_arrows_turn_with_the_line_and_scale_with_the_stroke() {
    // Una punta que mira a +x, con la base en el vertice; a lo largo de una linea hacia abajo.
    let p = Picture::of(
        "<style>.l { stroke: blue; stroke-width: 4; marker-end: url(#a) } #a path { fill: context-stroke }</style>
         <svg width=200 height=100>
           <marker id=a viewBox='0 0 10 10' refX=0 refY=5 markerWidth=5 markerHeight=5 orient=auto><path d='M0 0L10 5L0 10z'/></marker>
           <line class=l x1=50 y1=10 x2=50 y2=40 />
         </svg>",
    );
    // 5 x 5 por un trazo de 4: la punta baja 20 px desde y=40 y mide 20 px de ancho.
    assert_eq!(p.at(50, 55), BLUE);
    assert_eq!(p.at(43, 42), BLUE);
    assert_eq!(p.at(57, 42), BLUE);
    assert_eq!(p.at(43, 55), WHITE);
    assert_eq!(p.at(65, 40), WHITE);
}

#[test]
fn marker_shorthand_overflow_and_paint_order() {
    let p = Picture::of(
        "<svg width=200 height=100>
           <marker id=m markerWidth=4 markerHeight=4 markerUnits=userSpaceOnUse><rect width=20 height=20 fill=red /></marker>
           <marker id=o markerWidth=4 markerHeight=4 markerUnits=userSpaceOnUse overflow=visible><rect width=20 height=20 fill=red /></marker>
           <path d='M10 10h50' style='marker: url(#m)' />
           <path d='M10 60h50' marker-start='url(#o)' />
           <path d='M100 10h60v60h-60z' fill=lime marker-start='url(#o)' style='paint-order: markers fill' />
         </svg>",
    );
    // El contenido se recorta a la caja del marcador, salvo con `overflow: visible`.
    assert_eq!(p.at(11, 11), RED);
    assert_eq!(p.at(20, 20), WHITE);
    assert_eq!(p.at(61, 11), RED);
    assert_eq!(p.at(20, 70), RED);
    // Con `paint-order: markers fill`, el relleno tapa el marcador.
    assert_eq!(p.at(110, 20), LIME);
}

#[test]
fn preserve_aspect_ratio_places_the_view_box() {
    let p = Picture::of(
        "<div style='display: flex'>
           <svg width=100 height=50 viewBox='0 0 10 10'><rect width=10 height=10 fill=red /></svg>
           <svg width=100 height=50 viewBox='0 0 10 10' preserveAspectRatio=xMinYMin><rect width=10 height=10 fill=red /></svg>
           <svg width=100 height=50 viewBox='0 0 10 10' preserveAspectRatio=none><rect width=10 height=10 fill=red /></svg>
           <svg width=100 height=50 viewBox='0 0 10 10' preserveAspectRatio='xMidYMax slice'><rect width=10 height=5 fill=red /><rect y=5 width=10 height=5 fill=blue /></svg>
           <svg width=100 height=50 viewBox='0 0 0 10'><rect width=10 height=10 fill=red /></svg>
         </div>",
    );
    // Centrado y entero.
    assert_eq!(p.at(10, 25), WHITE);
    assert_eq!(p.at(50, 25), RED);
    // Arrimado a la izquierda.
    assert_eq!(p.at(110, 25), RED);
    assert_eq!(p.at(190, 25), WHITE);
    // Estirado.
    assert_eq!(p.at(202, 25), RED);
    assert_eq!(p.at(298, 25), RED);
    // Llena el hueco y se ve la parte de abajo.
    assert_eq!(p.at(305, 5), BLUE);
    assert_eq!(p.at(395, 45), BLUE);
    // Sin ancho no se dibuja.
    assert_eq!(p.at(405, 25), WHITE);
}

#[test]
fn masks_keep_what_their_luminance_covers() {
    let p = Picture::of(
        "<style>.s { mask: url(#half) }</style>
         <svg width=300 height=100>
           <mask id=half maskContentUnits=objectBoundingBox><rect width=0.5 height=1 fill=white /><rect x=0.5 width=0.5 height=1 fill=black /></mask>
           <mask id=alpha mask-type=alpha maskUnits=userSpaceOnUse x=0 y=0 width=300 height=100><rect x=200 width=50 height=100 fill=black /></mask>
           <mask id=empty></mask>
           <rect x=10 y=10 width=80 height=80 fill=red mask='url(#half)' />
           <rect x=110 y=10 width=80 height=80 fill=blue class=s />
           <g mask='url(#alpha)'><rect x=200 y=10 width=80 height=80 fill=red /></g>
           <rect x=10 y=92 width=80 height=8 fill=red mask='url(#empty)' />
         </svg>",
    );
    assert_eq!(p.at(30, 50), RED);
    assert_eq!(p.at(70, 50), WHITE);
    assert_eq!(p.at(130, 50), BLUE);
    assert_eq!(p.at(170, 50), WHITE);
    assert_eq!(p.at(225, 50), RED);
    assert_eq!(p.at(265, 50), WHITE);
    assert_eq!(p.at(30, 96), WHITE);
}

#[test]
fn mask_type_comes_from_sheets_too() {
    let p = Picture::of(
        "<style>#m { mask-type: alpha } g { marker-end: url(#dot) }</style>
         <svg width=100 height=100>
           <mask id=m><rect width=50 height=100 fill=black /></mask>
           <rect width=100 height=100 fill=red mask='url(#m)' />
           <marker id=dot markerWidth=10 markerHeight=10 markerUnits=userSpaceOnUse><rect width=10 height=10 fill=blue /></marker>
           <g><path d='M0 0H70' /></g>
         </svg>",
    );
    assert_eq!(p.at(20, 50), RED);
    assert_eq!(p.at(75, 50), WHITE);
    // Los marcadores se heredan.
    assert_eq!(p.at(75, 5), BLUE);
}

#[test]
fn gray_in_a_mask_is_half_transparent() {
    let p = Picture::of(
        "<svg width=100 height=100>
           <mask id=g><rect width=100 height=100 fill='rgb(128,128,128)' /></mask>
           <rect width=100 height=100 fill=black mask='url(#g)' />
         </svg>",
    );
    let [r, g, b] = p.at(50, 50);
    assert!((125..=129).contains(&r) && r == g && g == b, "{r} {g} {b}");
}

#[test]
fn an_unclosed_url_reaches_the_end_of_the_value() {
    let p = Picture::of(
        "<svg width=100 height=100>
           <mask id='cut-a:b'><rect width=50 height=100 fill=white /></mask>
           <clipPath id=half><rect width=100 height=50 /></clipPath>
           <linearGradient id=g><stop stop-color=red /></linearGradient>
           <g clip-path='url(#half'><rect width=100 height=100 fill='url(#g' mask='url(#cut-a:b' /></g>
         </svg>",
    );
    assert_eq!(p.at(10, 10), RED);
    assert_eq!(p.at(70, 10), WHITE);
    assert_eq!(p.at(10, 70), WHITE);
}

/// Pinta `body` cuando las imagenes que sirven `resources` ya estan decodificadas.
fn with_images(body: &str, resources: &[(&str, &str, Vec<u8>)]) -> Picture {
    let mut t = Test::new();
    for (url, kind, bytes) in resources {
        t.resource(url, kind, bytes);
    }
    t.load(&format!("<!DOCTYPE html><style>body {{ margin: 0; background: white }} svg {{ display: block }}</style><body>{body}"));
    t.settle();
    let list = t.paint();
    let r = Renderer::new(RenderOptions { threads: 1, ..Default::default() }, 4 << 20, 1 << 20);
    let mut bytes = vec![0u8; (W * H * 4) as usize];
    r.render(&list, &mut bytes, W, H, W as usize * 4, &[]);
    Picture { bytes, width: W as usize }
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[test]
fn images_fit_their_box() {
    let wide = png(40, 20, [255, 0, 0, 255]);
    let p = with_images(
        "<svg width=400 height=300>
           <image href=a.png x=0 y=0 width=100 height=100 />
           <image href=a.png x=100 y=0 width=100 height=100 preserveAspectRatio='xMinYMax meet' />
           <image href=a.png x=200 y=0 width=40 height=40 preserveAspectRatio='xMidYMid slice' />
           <image href=a.png x=300 y=0 width=40 height=40 preserveAspectRatio=none />
           <image xlink:href=a.png x=0 y=120 />
           <image href=a.png x=100 y=120 width=80 />
           <image href=missing.png x=200 y=120 width=40 height=40 />
           <image href=a.png x=300 y=120 style='width:60px;height:30px' />
         </svg>",
        &[("https://example.test/dir/a.png", "image/png", wide)],
    );
    // `meet` deja hueco arriba y abajo.
    assert_eq!([p.at(50, 50), p.at(50, 10), p.at(50, 90)], [RED, WHITE, WHITE]);
    assert_eq!([p.at(150, 10), p.at(150, 90)], [WHITE, RED]);
    // `slice` llena su caja sin salirse; `none`, la deforma.
    assert_eq!([p.at(220, 5), p.at(220, 35), p.at(245, 20)], [RED, RED, WHITE]);
    assert_eq!([p.at(320, 5), p.at(320, 35)], [RED, RED]);
    // Sin medidas, las suyas; con una, la otra sale de la proporcion.
    assert_eq!([p.at(38, 138), p.at(42, 130), p.at(30, 142)], [RED, WHITE, WHITE]);
    assert_eq!([p.at(178, 158), p.at(178, 162)], [RED, WHITE]);
    assert_eq!(p.at(220, 140), WHITE);
    assert_eq!([p.at(358, 148), p.at(362, 135)], [RED, WHITE]);
}

#[test]
fn images_inside_references_patterns_and_masks() {
    let red = png(8, 8, [255, 0, 0, 255]);
    let p = with_images(
        "<svg width=400 height=100>
           <defs>
             <image id=i href=a.png width=40 height=40 />
             <pattern id=p width=1 height=1 patternContentUnits=objectBoundingBox><image href=a.png width=1 height=1 preserveAspectRatio=none /></pattern>
             <mask id=m mask-type=alpha maskUnits=userSpaceOnUse x=0 y=0 width=400 height=100><image href=a.png x=200 y=0 width=20 height=40 preserveAspectRatio=none /></mask>
           </defs>
           <use href=#i x=10 y=10 />
           <rect x=100 y=10 width=40 height=40 fill=url(#p) />
           <rect x=200 y=0 width=40 height=40 fill=blue mask=url(#m) />
         </svg>",
        &[("https://example.test/dir/a.png", "image/png", red)],
    );
    assert_eq!([p.at(30, 30), p.at(5, 5)], [RED, WHITE]);
    assert_eq!([p.at(102, 12), p.at(138, 48), p.at(145, 30)], [RED, RED, WHITE]);
    assert_eq!([p.at(210, 20), p.at(230, 20)], [BLUE, WHITE]);
}

#[test]
fn an_svg_file_only_shows_the_images_it_carries() {
    let data = format!("data:image/png;base64,{}", base64(&png(4, 4, [255, 0, 0, 255])));
    let inner = "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4' fill='blue'/></svg>";
    let inner = format!("data:image/svg+xml;base64,{}", base64(inner.as_bytes()));
    let file = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='120' height='40'>\
           <image xlink:href='{data}' width='40' height='40'/><image href='{inner}' x='40' width='40' height='40'/>\
           <image href='other.png' x='80' width='40' height='40'/></svg>"
    );
    let p = with_images("<img src=f.svg style='display:block'>", &[("https://example.test/dir/f.svg", "image/svg+xml", file.into_bytes())]);
    assert_eq!([p.at(20, 20), p.at(60, 20), p.at(100, 20)], [RED, BLUE, WHITE]);
}

/// `calc()` y compania en el ancho y el alto de un `<rect>`, por hoja, por `style` o por atributo,
/// y en su posicion.
#[test]
fn rect_sizes_accept_calc() {
    let p = Picture::of(
        "<style>.a { width: calc(50% - 10px); height: calc(2em + 8px); font-size: 16px }</style>
         <svg width=200 height=200>
           <rect class=a fill=red />
           <rect y=50 style='width:min(80px, 100%);height:calc(10px * 3)' fill=blue />
           <rect x='calc(100% - 20px)' y=100 width='max(10px, 5%)' height='calc(5% + 10px)' fill=lime />
         </svg>",
    );
    assert_eq!(p.at(88, 38), RED);
    assert_eq!(p.at(92, 10), WHITE);
    assert_eq!(p.at(10, 42), WHITE);
    assert_eq!(p.at(78, 78), BLUE);
    assert_eq!(p.at(82, 60), WHITE);
    assert_eq!(p.at(185, 118), LIME);
    assert_eq!(p.at(192, 110), WHITE);
    assert_eq!(p.at(185, 122), WHITE);
}

#[test]
fn a_filter_referenced_from_another_svg_casts_a_shadow() {
    // La sombra de siempre: el alfa desplazado, debajo de la figura. Por atributo y por hoja.
    let p = Picture::of(
        "<style>.s { filter: url(#shadow) }</style>\
         <svg width=0 height=0><filter id=shadow x=0 y=0 width=200% height=200%>\
           <feOffset in=SourceAlpha dx=10 dy=0 result=o /><feMerge><feMergeNode in=o /><feMergeNode in=SourceGraphic /></feMerge>\
         </filter></svg>\
         <svg width=40 height=20><rect width=20 height=20 fill=red filter='url(#shadow)' /></svg>\
         <svg width=40 height=20><rect class=s width=20 height=20 fill=blue /></svg>",
    );
    assert_eq!(p.at(5, 5), RED);
    assert_eq!(p.at(25, 5), [0, 0, 0]);
    assert_eq!(p.at(35, 5), WHITE);
    assert_eq!(p.at(5, 25), BLUE);
    assert_eq!(p.at(25, 25), [0, 0, 0]);
}

#[test]
fn flood_composite_and_the_filter_region() {
    // Como en la prueba de las entradas desconocidas de WPT: el relleno, encima de la figura,
    // cubre toda la region del filtro.
    let p = Picture::of(
        "<style>.f { flood-color: lime; color-interpolation-filters: sRGB }</style>\
         <svg width=100 height=100><filter id=f x=0 y=0 width=100 height=100 filterUnits=userSpaceOnUse>\
           <feComposite in=unknown in2=SourceGraphic result=a /><feFlood class=f result=b /><feComposite in=b in2=a />\
         </filter><rect x=25 y=25 width=50 height=50 fill=red filter='url(#f)' /></svg>\
         <svg width=100 height=40><filter id=g x=0 y=0 width=50 height=20 filterUnits=userSpaceOnUse>\
           <feFlood flood-color=blue />\
         </filter><rect width=1 height=1 filter='url(#g)' /></svg>",
    );
    assert_eq!(p.at(50, 50), LIME);
    assert_eq!(p.at(10, 10), LIME);
    assert_eq!(p.at(120, 10), WHITE);
    // El relleno cubre la region entera, haya figura o no.
    assert_eq!(p.at(45, 115), BLUE);
    assert_eq!(p.at(55, 115), WHITE);
}

#[test]
fn filters_that_cannot_be_applied_leave_the_element_alone_and_empty_ones_hide_it() {
    let p = Picture::of(
        "<svg width=80 height=20>\
           <filter id=empty /><filter id=noise><feTurbulence /></filter>\
           <rect width=20 height=20 fill=red filter='url(#missing)' />\
           <rect x=20 width=20 height=20 fill=red filter='url(#noise)' />\
           <rect x=40 width=20 height=20 fill=red filter='url(#empty)' />\
         </svg>\
         <svg width=80 height=20><filter id=flood filterUnits=userSpaceOnUse x=0 y=0 width=80 height=20><feFlood flood-color=blue /></filter>\
           <rect width=0 height=20 filter='url(#flood)' /><circle r=0 filter='url(#flood)' /><path filter='url(#flood)' />\
         </svg>",
    );
    // Lo que no tiene geometria no se pinta, tampoco el relleno de su filtro.
    assert_eq!(p.at(10, 30), WHITE);
    assert_eq!(p.at(10, 10), RED);
    assert_eq!(p.at(30, 10), RED);
    assert_eq!(p.at(50, 10), WHITE);
}

#[test]
fn html_elements_take_svg_filters_and_svg_elements_take_css_functions() {
    let p = Picture::of(
        "<svg width=0 height=0 style='position:absolute'><filter id=swap color-interpolation-filters=sRGB>\
           <feColorMatrix values='0 0 1 0 0  0 1 0 0 0  1 0 0 0 0  0 0 0 1 0' /></filter></svg>\
         <div style='width:40px;height:20px;background:red;filter:url(#swap)'></div>\
         <div style='width:40px;height:20px;background:red;filter:url(#swap) invert(1)'></div>\
         <svg width=40 height=20><rect width=40 height=20 fill=red style='filter:invert(1)' /></svg>",
    );
    assert_eq!(p.at(10, 10), BLUE);
    assert_eq!(p.at(10, 30), [255, 255, 0]);
    assert_eq!(p.at(10, 50), [0, 255, 255]);
}

#[test]
fn transform_origin_moves_the_center_of_svg_transforms() {
    // Sin decir nada, se gira sobre la esquina; el atributo, las hojas y `transform-box` la
    // cambian, tambien para el atributo `transform`.
    let p = Picture::of(
        "<style>.f { transform-box: fill-box; transform-origin: center }</style>\
         <svg width=40 height=40><rect width=10 height=10 fill=red transform='rotate(90)'/></svg>\
         <svg width=40 height=40><rect width=10 height=10 fill=red transform='rotate(90)' transform-origin='10'/></svg>\
         <svg width=40 height=40><rect x=20 width=10 height=10 fill=blue class=f transform='rotate(180)'/></svg>\
         <svg width=40 height=40 viewBox='0 0 40 40'><rect width=10 height=10 fill=lime style='transform: rotate(180deg); transform-origin: 50%'/></svg>",
    );
    // La primera sale fuera de la vista, a la izquierda.
    assert_eq!(p.at(5, 5), WHITE);
    // Sobre (10, 20): el cuadrado cae en (20..30, 10..20).
    assert_eq!(p.at(25, 55), RED);
    assert_eq!(p.at(5, 45), WHITE);
    // Sobre su propio centro, no se mueve.
    assert_eq!(p.at(25, 85), BLUE);
    assert_eq!(p.at(5, 85), WHITE);
    // Sobre el centro de la vista, pasa a la otra esquina.
    assert_eq!(p.at(35, 155), LIME);
    assert_eq!(p.at(5, 125), WHITE);
}

#[test]
fn svg_takes_individual_transforms_and_reference_box_percentages() {
    let p = Picture::of(
        "<svg width=40 height=40><rect width=10 height=10 fill=red style='translate: 50% 25%'/></svg>\
         <svg width=40 height=40><rect x=10 width=10 height=10 fill=blue style='transform-box: fill-box; transform: translateX(100%)'/></svg>\
         <svg width=40 height=40><rect width=10 height=10 fill=lime transform='translate(10 0)' style='scale: 2'/></svg>",
    );
    // Del 50% y el 25% de la vista.
    assert_eq!(p.at(25, 15), RED);
    assert_eq!(p.at(5, 5), WHITE);
    // Del 100% de su propia caja.
    assert_eq!(p.at(25, 45), BLUE);
    assert_eq!(p.at(15, 45), WHITE);
    // `scale` se suma al atributo: el cuadrado queda en (20..40, 0..20).
    assert_eq!(p.at(35, 95), LIME);
    assert_eq!(p.at(15, 85), WHITE);
}

#[test]
fn transform_box_takes_the_stroke_and_the_children_of_a_group() {
    let p = Picture::of(
        "<style>.t { transform-origin: 0 0; transform: scale(0.5) } .g { transform-box: fill-box; transform-origin: center; transform: rotate(180deg) }</style>\
         <svg width=40 height=40><rect class=t x=10 y=10 width=10 height=10 fill=red stroke=red stroke-width=10 style='transform-box: stroke-box'/></svg>\
         <svg width=40 height=40><g stroke=lime stroke-width=10><rect class=t x=10 y=10 width=10 height=10 fill=lime style='transform-box: border-box'/></g></svg>\
         <svg width=40 height=40><defs><rect id=u width=10 height=10 /></defs>\
           <g class=g><g transform='translate(10 0)'><rect x=10 width=10 height=10 fill=blue /></g><use href='#u' x=30 y=10 fill=lime /></g></svg>",
    );
    // Sobre la esquina del trazo, (5, 5): el cuadrado queda en (5..15).
    assert_eq!(p.at(6, 6), RED);
    assert_eq!(p.at(16, 16), WHITE);
    // El ancho del trazo tambien cuenta si se hereda.
    assert_eq!(p.at(6, 46), LIME);
    assert_eq!(p.at(16, 56), WHITE);
    // La caja del grupo es (20..40, 0..20): al girar sobre su centro los dos cambian de sitio.
    assert_eq!(p.at(35, 95), BLUE);
    assert_eq!(p.at(25, 85), LIME);
    assert_eq!(p.at(25, 95), WHITE);
}

#[test]
fn offset_path_moves_svg_elements_along_their_path() {
    let p = Picture::of(
        "<svg width=40 height=40><rect width=10 height=10 fill=red style='offset-path: path(\"M 20 20 h 10\"); offset-rotate: 0deg'/></svg>\
         <svg width=40 height=40><path id=w d='M 0 30 h 40' fill=none /><rect width=10 height=10 fill=blue style='offset-path: url(#w); offset-distance: 50%; offset-rotate: 0deg'/></svg>",
    );
    assert_eq!(p.at(25, 25), RED);
    assert_eq!(p.at(5, 5), WHITE);
    assert_eq!(p.at(25, 75), BLUE);
    assert_eq!(p.at(5, 45), WHITE);
}

#[test]
fn non_scaling_strokes_are_as_wide_as_they_say_on_screen() {
    let p = Picture::of(
        "<svg width=100 height=100 viewBox='0 0 10 10'><line y1=5 x2=10 y2=5 stroke=red stroke-width=4 vector-effect=non-scaling-stroke /></svg>\
         <svg width=100 height=100><g transform='scale(2)'><line y1=25 x2=50 y2=25 stroke=blue stroke-width=4 stroke-dasharray=20 \
           style='vector-effect: non-scaling-stroke'/></g></svg>\
         <svg width=100 height=100><marker id=m refY=5 markerWidth=10 markerHeight=10><rect width=10 height=10 fill=lime /></marker>\
           <line x2=10 y1=5 y2=5 stroke=red stroke-width=10 marker-start='url(#m)' transform='scale(10)' vector-effect=non-scaling-stroke /></svg>",
    );
    // Cuatro pixeles de grueso, no cuarenta.
    assert_eq!(p.at(50, 49), RED);
    assert_eq!(p.at(50, 51), RED);
    assert_eq!(p.at(50, 45), WHITE);
    assert_eq!(p.at(50, 55), WHITE);
    // Los guiones tambien se miden en pantalla.
    assert_eq!(p.at(10, 150), BLUE);
    assert_eq!(p.at(30, 150), WHITE);
    assert_eq!(p.at(50, 150), BLUE);
    assert_eq!(p.at(50, 154), WHITE);
    // `markerUnits=strokeWidth` usa el grosor que se ve: la marca mide 100 px, no 1000.
    assert_eq!(p.at(95, 295), LIME);
    assert_eq!(p.at(105, 250), WHITE);
}

#[test]
fn non_scaling_strokes_are_hit_where_they_are_painted() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body { margin: 0 } svg { display: block }</style><body>\
         <svg id=s width=100 height=100 viewBox='0 0 10 10'><line id=l y1=5 x2=10 y2=5 stroke=red stroke-width=4 vector-effect=non-scaling-stroke /></svg>",
    );
    t.tick(20);
    assert_eq!(t.js("[[50, 51], [50, 35]].map(p => document.elementFromPoint(...p).id).join()"), "l,s");
    assert_eq!(t.js("getComputedStyle(l).vectorEffect + ' ' + CSS.supports('vector-effect', 'non-scaling-stroke')"), "non-scaling-stroke true");
}
