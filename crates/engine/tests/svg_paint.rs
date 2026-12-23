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
