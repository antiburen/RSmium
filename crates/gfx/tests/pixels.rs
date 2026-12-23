//! Pixeles esperados en formas basicas, recortes, capas, imagenes, sombras, desplazamiento,
//! codec y mutaciones aleatorias de display lists.
#![forbid(unsafe_code)]

use rsm_gfx::filter::{Graph, Input, Porter, Primitive, Step};
use rsm_gfx::list::{Gradient, ImageId};
use rsm_gfx::*;
use std::sync::Arc;

const W: u32 = 64;
const H: u32 = 64;

fn renderer(threads: usize) -> Renderer {
    Renderer::new(RenderOptions { threads, tile_width: 32, tile_height: 16 }, 1 << 20, 1 << 20)
}

fn draw(list: &DisplayList) -> Vec<u8> {
    let mut px = vec![0u8; (W * H * 4) as usize];
    renderer(2).render(list, &mut px, W, H, W as usize * 4, &[]);
    px
}

fn at(px: &[u8], x: u32, y: u32) -> [u8; 4] {
    let o = ((y * W + x) * 4) as usize;
    [px[o], px[o + 1], px[o + 2], px[o + 3]]
}

fn white() -> Builder {
    Builder::new().with_background(Color::WHITE)
}

#[test]
fn rect_aligned_and_fractional() {
    let mut b = white();
    b.rect(Rect::new(10.0, 10.0, 20.0, 20.0), Color::rgb(255, 0, 0));
    b.rect(Rect::new(40.5, 10.0, 10.0, 10.0), Color::rgb(0, 0, 255));
    let px = draw(&b.finish());
    assert_eq!(at(&px, 15, 15), [0, 0, 255, 255]);
    assert_eq!(at(&px, 10, 10), [0, 0, 255, 255]);
    assert_eq!(at(&px, 29, 29), [0, 0, 255, 255]);
    assert_eq!(at(&px, 30, 15), [255, 255, 255, 255]);
    assert_eq!(at(&px, 9, 15), [255, 255, 255, 255]);
    // Borde a medio pixel: mezcla al 50%.
    let p = at(&px, 40, 12);
    assert!((p[0] as i32 - 255).abs() <= 1 && (p[1] as i32 - 128).abs() <= 2 && (p[2] as i32 - 128).abs() <= 2, "{p:?}");
    assert_eq!(at(&px, 45, 12), [255, 0, 0, 255]);
}

#[test]
fn circle_area_and_rounded_corners() {
    let mut b = Builder::new();
    b.fill_path(Path::ellipse(Point::new(32.0, 32.0), 20.0, 20.0), FillRule::NonZero, Color::BLACK);
    let px = draw(&b.finish());
    let area: f32 = px.as_chunks::<4>().0.iter().map(|p| p[3] as f32 / 255.0).sum();
    let expect = std::f32::consts::PI * 400.0;
    assert!((area - expect).abs() / expect < 0.01, "{area} {expect}");
    let mut b = white();
    b.rounded_rect(Rect::new(8.0, 8.0, 48.0, 48.0), Radii::uniform(16.0), Color::BLACK);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 8, 8), [255, 255, 255, 255]);
    assert_eq!(at(&px, 32, 8), [0, 0, 0, 255]);
    assert_eq!(at(&px, 32, 32), [0, 0, 0, 255]);
    let mid = at(&px, 12, 12);
    assert!(mid[0] > 5 && mid[0] < 250, "{mid:?}");
}

#[test]
fn even_odd_hole() {
    let mut p = Path::rect(Rect::new(8.0, 8.0, 48.0, 48.0));
    p.move_to(20.0, 20.0).line_to(44.0, 20.0).line_to(44.0, 44.0).line_to(20.0, 44.0).close();
    let mut b = white();
    b.fill_path(p.clone(), FillRule::EvenOdd, Color::BLACK);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 32, 32), [255, 255, 255, 255]);
    assert_eq!(at(&px, 12, 12), [0, 0, 0, 255]);
    let mut b = white();
    b.fill_path(p, FillRule::NonZero, Color::BLACK);
    assert_eq!(at(&draw(&b.finish()), 32, 32), [0, 0, 0, 255]);
}

#[test]
fn gradients() {
    let mut b = Builder::new();
    b.gradient_rect(
        Rect::new(0.0, 0.0, 64.0, 64.0),
        Gradient::linear(Point::new(0.0, 0.0), Point::new(64.0, 0.0), vec![(0.0, Color::rgb(255, 0, 0)), (1.0, Color::rgb(0, 0, 255))]),
    );
    let px = draw(&b.finish());
    let l = at(&px, 0, 30);
    let r = at(&px, 63, 30);
    let m = at(&px, 32, 30);
    assert!(l[2] > 250 && l[0] < 5, "{l:?}");
    assert!(r[0] > 250 && r[2] < 5, "{r:?}");
    assert!((m[0] as i32 - 128).abs() < 6 && (m[2] as i32 - 128).abs() < 6, "{m:?}");
    let mut b = Builder::new();
    b.gradient_rect(Rect::new(0.0, 0.0, 64.0, 64.0), Gradient::radial(Point::new(32.0, 32.0), 32.0, 32.0, vec![(0.0, Color::WHITE), (1.0, Color::BLACK)]));
    let px = draw(&b.finish());
    assert!(at(&px, 32, 32)[0] > 245);
    assert!(at(&px, 63, 32)[0] < 10);
    let mut b = Builder::new();
    b.gradient_rect(
        Rect::new(0.0, 0.0, 64.0, 64.0),
        Gradient::conic(Point::new(32.0, 32.0), 0.0, vec![(0.0, Color::rgb(255, 0, 0)), (1.0, Color::rgb(0, 0, 255))]),
    );
    let px = draw(&b.finish());
    // Justo a la derecha del centro (90 grados): un cuarto del recorrido.
    let p = at(&px, 60, 32);
    assert!(p[2] > 170 && p[2] < 210, "{p:?}");
}

#[test]
fn clips_layers_and_blend() {
    let mut b = white();
    b.push_clip_rect(Rect::new(0.0, 0.0, 32.0, 64.0));
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::BLACK);
    b.pop_clip();
    b.push_clip_rounded_rect(Rect::new(32.0, 0.0, 32.0, 32.0), Radii::uniform(16.0));
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::rgb(0, 255, 0));
    b.pop_clip();
    let px = draw(&b.finish());
    assert_eq!(at(&px, 10, 10), [0, 0, 0, 255]);
    assert_eq!(at(&px, 40, 40), [255, 255, 255, 255]);
    assert_eq!(at(&px, 48, 16), [0, 255, 0, 255]);
    assert_eq!(at(&px, 33, 1), [255, 255, 255, 255]);
    // Capa con opacidad 0.5.
    let mut b = white();
    b.push_opacity(0.5);
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::BLACK);
    b.rect(Rect::new(0.0, 0.0, 32.0, 64.0), Color::BLACK);
    b.pop_layer();
    let px = draw(&b.finish());
    let p = at(&px, 10, 10);
    assert!((p[0] as i32 - 127).abs() <= 2, "{p:?}");
    // Multiply sobre rojo.
    let mut b = Builder::new().with_background(Color::rgb(255, 0, 0));
    b.push_layer(1.0, BlendMode::Multiply, vec![]);
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::rgb(128, 255, 255));
    b.pop_layer();
    let p = at(&draw(&b.finish()), 5, 5);
    assert!(p[2] >= 127 && p[2] <= 129 && p[1] == 0 && p[0] == 0, "{p:?}");
    // Filtro de escala de grises.
    let mut b = white();
    b.push_layer(1.0, BlendMode::Normal, vec![Filter::Grayscale(1.0)]);
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::rgb(255, 0, 0));
    b.pop_layer();
    let p = at(&draw(&b.finish()), 5, 5);
    assert!(p[0] == p[1] && p[1] == p[2], "{p:?}");
}

#[test]
fn strokes_and_transforms() {
    let mut b = white();
    b.line(Point::new(4.0, 10.0), Point::new(60.0, 10.0), 2.0, Color::BLACK);
    b.push_transform(Transform::translate(20.0, 30.0));
    b.rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::rgb(0, 0, 255));
    b.pop_transform();
    let px = draw(&b.finish());
    assert_eq!(at(&px, 30, 9), [0, 0, 0, 255]);
    assert_eq!(at(&px, 30, 10), [0, 0, 0, 255]);
    assert_eq!(at(&px, 30, 11), [255, 255, 255, 255]);
    assert_eq!(at(&px, 21, 31), [255, 0, 0, 255]);
    assert_eq!(at(&px, 19, 31), [255, 255, 255, 255]);
}

#[test]
fn images_scaled() {
    let img = Image::from_rgba(2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]).unwrap();
    let mut b = Builder::new();
    b.draw_image(&img, Rect::new(0.0, 0.0, 32.0, 32.0), ImageQuality::Pixelated);
    b.draw_image(&img, Rect::new(32.0, 32.0, 32.0, 32.0), ImageQuality::High);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 4, 4), [0, 0, 255, 255]);
    assert_eq!(at(&px, 28, 4), [0, 255, 0, 255]);
    assert_eq!(at(&px, 4, 28), [255, 0, 0, 255]);
    // Bilineal: el centro mezcla los cuatro.
    let c = at(&px, 48, 48);
    assert!(c.iter().take(3).all(|&v| v > 80 && v < 180), "{c:?}");
    // Reduccion con mipmaps: un tablero 64x64 reducido a 8x8 queda gris.
    let mut d = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            d.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let chk = Image::from_rgba(64, 64, &d).unwrap();
    let mut b = Builder::new();
    b.draw_image(&chk, Rect::new(0.0, 0.0, 8.0, 8.0), ImageQuality::High);
    let p = at(&draw(&b.finish()), 4, 4);
    assert!((p[0] as i32 - 128).abs() < 8, "{p:?}");
}

#[test]
fn box_shadow_outset_inset() {
    let mut b = white();
    b.box_shadow(Rect::new(16.0, 16.0, 32.0, 32.0), Radii::uniform(4.0), Point::new(0.0, 0.0), 8.0, 0.0, Color::BLACK, false);
    let px = draw(&b.finish());
    // Bajo la caja no hay sombra (la caja no se pinta).
    assert_eq!(at(&px, 32, 32), [255, 255, 255, 255]);
    let near = at(&px, 14, 32);
    let far = at(&px, 2, 32);
    assert!(near[0] < 200, "{near:?}");
    assert!(far[0] > near[0]);
    let mut b = white();
    b.box_shadow(Rect::new(8.0, 8.0, 48.0, 48.0), Radii::default(), Point::new(0.0, 0.0), 6.0, 0.0, Color::BLACK, true);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 4, 4), [255, 255, 255, 255]);
    assert!(at(&px, 9, 32)[0] < at(&px, 32, 32)[0]);
}

/// Bordes con el interior vacio forman triangulos que llegan hasta la esquina interior (el truco
/// de las flechas con bordes, y la nariz de Acid2); los lados del mismo color no dejan costura.
#[test]
fn border_triangles_and_seamless_same_color_corners() {
    let side = |width: f32, color: Color| BorderSide { width, color, style: BorderStyle::Solid };
    let (yellow, black) = (Color::rgb(255, 255, 0), Color::BLACK);
    let mut b = white();
    // 24x12 sin borde arriba: el de abajo es un triangulo con la punta arriba en el centro.
    b.border(Rect::new(8.0, 8.0, 24.0, 12.0), Radii::default(), [side(0.0, black), side(12.0, yellow), side(12.0, black), side(12.0, yellow)]);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 19, 9), [0, 0, 0, 255], "punta del triangulo");
    assert_eq!(at(&px, 20, 9), [0, 0, 0, 255]);
    assert_eq!(at(&px, 14, 10), [0, 255, 255, 255], "lado izquierdo junto a la punta (BGRA)");
    assert_eq!(at(&px, 25, 10), [0, 255, 255, 255]);
    assert_eq!(at(&px, 10, 19), [0, 0, 0, 255], "base del triangulo");
    // Lados negros de distinto grosor y uno sin borde: la esquina que comparten es negra entera.
    let mut b = white();
    b.border(Rect::new(4.0, 4.0, 40.0, 30.0), Radii::default(), [side(0.0, black), side(12.0, black), side(7.0, black), side(12.0, black)]);
    let px = draw(&b.finish());
    for i in 0..7 {
        assert_eq!(at(&px, 43 - i, 33 - i), [0, 0, 0, 255], "diagonal de la esquina, paso {i}");
    }
}

/// Regresion (flechas de los menus de Amazon y Stack Overflow): con los lados de los costados
/// transparentes, el unico lado visible sigue siendo un triangulo y no el rectangulo entero.
#[test]
fn border_arrow_with_transparent_sides_stays_a_triangle() {
    let side = |width: f32, color: Color| BorderSide { width, color, style: BorderStyle::Solid };
    let (clear, red) = (Color::rgba(0, 0, 0, 0), Color::rgb(255, 0, 0));
    let mut b = white();
    // `width: 0; height: 0; border-width: 20px 20px 0; border-color: red transparent transparent`.
    b.border(Rect::new(10.0, 10.0, 40.0, 20.0), Radii::default(), [side(20.0, red), side(20.0, clear), side(0.0, clear), side(20.0, clear)]);
    let px = draw(&b.finish());
    assert_eq!(at(&px, 30, 11), [0, 0, 255, 255], "base del triangulo (BGRA)");
    assert_eq!(at(&px, 30, 27), [0, 0, 255, 255], "cerca de la punta");
    assert_eq!(at(&px, 12, 27), [255, 255, 255, 255], "fuera del triangulo, abajo a la izquierda");
    assert_eq!(at(&px, 47, 27), [255, 255, 255, 255], "fuera del triangulo, abajo a la derecha");
}

/// Un grafo de filtro con todas las primitivas.
fn every_primitive() -> Arc<Graph> {
    use Input::{Source, SourceAlpha, Step as R};
    let primitives = vec![
        Primitive::Blur { input: SourceAlpha, x: 1.0, y: 1.0 },
        Primitive::Offset { input: R(0), dx: 2.0, dy: 3.0 },
        Primitive::Flood(Color::rgba(0, 120, 255, 200)),
        Primitive::Composite { top: R(2), bottom: R(1), operator: Porter::In },
        Primitive::Matrix { input: Source, m: Box::new([0.5, 0.0, 0.0, 0.0, 0.1, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]) },
        Primitive::Transfer { input: R(4), tables: Box::new([0, 1, 2, 3].map(|c| std::array::from_fn(|i| if c < 3 { 255 - i as u8 } else { i as u8 }))) },
        Primitive::Morphology { input: R(5), dilate: true, x: 1.0, y: 2.0 },
        Primitive::Blend { top: R(6), bottom: Source, mode: BlendMode::Multiply },
        Primitive::Arithmetic { top: R(7), bottom: R(3), k: [0.1, 0.8, 0.6, 0.0] },
        Primitive::DropShadow { input: R(8), offset: Point::new(-2.0, 1.0), x: 1.0, y: 0.5, color: Color::BLACK },
        Primitive::Merge(vec![R(3), R(9), Source]),
    ];
    let region = Rect::new(2.0, 2.0, 58.0, 56.0);
    let steps = primitives.into_iter().enumerate().map(|(i, primitive)| Step { primitive, area: region, linear: i % 2 == 0 }).collect();
    Arc::new(Graph { region, steps })
}

fn rich_list() -> DisplayList {
    let mut b = Builder::new().with_background(Color::rgb(250, 250, 250));
    b.rect(Rect::new(1.0, 1.0, 20.0, 10.0), Color::rgb(200, 10, 10));
    b.rounded_rect(Rect::new(5.0, 20.0, 30.0, 20.0), Radii::uniform(6.0), Color::rgb(10, 200, 10));
    b.border_uniform(Rect::new(30.0, 5.0, 30.0, 30.0), Radii::uniform(5.0), 3.0, Color::rgb(0, 0, 200), BorderStyle::Dashed);
    b.gradient_rect(
        Rect::new(0.0, 40.0, 64.0, 24.0),
        Gradient::linear(Point::new(0.0, 0.0), Point::new(64.0, 0.0), vec![(0.0, Color::BLACK), (1.0, Color::WHITE)]),
    );
    b.push_layer(0.7, BlendMode::Screen, vec![Filter::Blur(1.5), Filter::Sepia(0.5)]);
    let mut p = Path::new();
    p.move_to(2.0, 2.0).quad_to(30.0, 60.0, 60.0, 2.0).cubic_to(40.0, 10.0, 20.0, 50.0, 2.0, 2.0).close();
    b.fill_path(p.clone(), FillRule::EvenOdd, Color::rgba(0, 0, 0, 128));
    b.stroke_path(p.clone(), Stroke { width: 2.0, dashes: vec![3.0, 2.0], cap: LineCap::Round, ..Default::default() }, Color::rgb(255, 0, 255));
    b.push_clip_path(p, FillRule::NonZero);
    b.push_transform(Transform::rotate(0.3));
    b.box_shadow(Rect::new(10.0, 10.0, 20.0, 20.0), Radii::uniform(3.0), Point::new(2.0, 2.0), 4.0, 1.0, Color::rgba(0, 0, 0, 100), false);
    let img = Image::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
    b.draw_image(&img, Rect::new(0.0, 0.0, 20.0, 20.0), ImageQuality::High);
    b.pop_transform();
    b.pop_clip();
    b.pop_layer();
    b.push_filter(every_primitive());
    b.rounded_rect(Rect::new(20.0, 30.0, 30.0, 20.0), Radii::uniform(5.0), Color::rgba(220, 40, 90, 230));
    b.pop_layer();
    b.finish()
}

#[test]
fn codec_roundtrip_and_threads_equal() {
    let list = rich_list();
    let enc = codec::encode(&list);
    let dec = codec::decode(&enc, &|_| None).unwrap();
    assert_eq!(dec.items, list.items);
    let a = draw(&list);
    let b = draw(&dec);
    assert_eq!(a, b);
    // Mismo resultado con 1 y con 8 hilos y con otros tiles.
    let mut p1 = vec![0u8; (W * H * 4) as usize];
    Renderer::new(RenderOptions { threads: 1, tile_width: 64, tile_height: 64 }, 1 << 20, 1 << 20).render(&list, &mut p1, W, H, W as usize * 4, &[]);
    let mut p8 = vec![0u8; (W * H * 4) as usize];
    Renderer::new(RenderOptions { threads: 8, tile_width: 16, tile_height: 8 }, 1 << 20, 1 << 20).render(&list, &mut p8, W, H, W as usize * 4, &[]);
    assert_eq!(p1, p8);
    assert_eq!(p1, a);
}

#[test]
fn damage_and_scroll_match_full_repaint() {
    let base = rich_list();
    let shifted = |dy: f32| {
        let mut l = base.clone();
        let mut items = vec![Item::PushTransform(Transform::translate(0.0, dy))];
        items.append(&mut l.items);
        items.push(Item::PopTransform);
        l.items = items;
        l
    };
    let r = renderer(4);
    let mut px = vec![0u8; (W * H * 4) as usize];
    r.render(&shifted(0.0), &mut px, W, H, W as usize * 4, &[]);
    let exposed = scroll(&mut px, W, H, W as usize * 4, IRect::new(0, 0, W as i32, H as i32), 0, -10);
    assert_eq!(exposed, vec![IRect::new(0, 54, 64, 10)]);
    r.render(&shifted(-10.0), &mut px, W, H, W as usize * 4, &exposed);
    let mut full = vec![0u8; (W * H * 4) as usize];
    r.render(&shifted(-10.0), &mut full, W, H, W as usize * 4, &[]);
    assert_eq!(px, full);
    // Dano parcial: solo cambia la zona indicada.
    let mut b = Builder::new().with_background(Color::WHITE);
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::BLACK);
    let mut px2 = vec![7u8; (W * H * 4) as usize];
    r.render(&b.finish(), &mut px2, W, H, W as usize * 4, &[IRect::new(10, 10, 5, 5)]);
    assert_eq!(at(&px2, 12, 12), [0, 0, 0, 255]);
    assert_eq!(at(&px2, 20, 20), [7, 7, 7, 7]);
}

#[test]
fn decode_rejects_bad_input() {
    let enc = codec::encode(&rich_list());
    assert!(codec::decode(&enc[..enc.len() - 1], &|_| None).is_err());
    assert!(codec::decode(b"XXXX", &|_| None).is_err());
    // Indice de imagen fuera de rango.
    let mut b = Builder::new();
    b.push(Item::Image { image: ImageId(3), dest: Rect::new(0.0, 0.0, 1.0, 1.0), src: Rect::new(0.0, 0.0, 1.0, 1.0), quality: ImageQuality::High });
    assert_eq!(codec::decode(&codec::encode(&b.finish()), &|_| None).err(), Some(codec::DecodeError::BadIndex));
    // Pila desequilibrada.
    let mut b = Builder::new();
    b.push(Item::PopLayer);
    assert_eq!(codec::decode(&codec::encode(&b.finish()), &|_| None).err(), Some(codec::DecodeError::Unbalanced));
    // Imagen con tamano declarado enorme y pocos bytes: sin reserva y con error.
    let mut d = Vec::new();
    d.extend_from_slice(b"RSDL");
    d.extend_from_slice(&1u32.to_le_bytes());
    d.extend_from_slice(&[0; 4]);
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&1u32.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&30000u32.to_le_bytes());
    d.extend_from_slice(&30000u32.to_le_bytes());
    assert!(codec::decode(&d, &|_| None).is_err());
}

#[test]
fn fuzz_display_lists() {
    let enc = codec::encode(&rich_list());
    let r = renderer(2);
    let mut seed = 0x9E37_79B9u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut ok = 0;
    for i in 0..3000 {
        let mut m = enc.clone();
        let n = 1 + next() % 4;
        for _ in 0..n {
            let p = next() as usize % m.len();
            m[p] = next() as u8;
        }
        if i % 7 == 0 {
            let cut = next() as usize % m.len();
            m.truncate(cut);
        }
        if let Ok(list) = codec::decode(&m, &|_| None) {
            ok += 1;
            let mut px = vec![0u8; 32 * 32 * 4];
            r.render(&list, &mut px, 32, 32, 128, &[]);
        }
    }
    eprintln!("listas mutadas validas: {ok}");
    // Listas construidas con valores extremos.
    let mut b = Builder::new();
    b.rect(Rect::new(-1e7, -1e7, 2e7, 2e7), Color::BLACK);
    b.push_transform(Transform::new(1e6, 0.0, 0.0, 1e-6, 0.0, 0.0));
    b.rounded_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Radii::uniform(1e9), Color::BLACK);
    b.pop_transform();
    b.push_layer(f32::NAN, BlendMode::Hue, vec![Filter::Blur(1e9), Filter::DropShadow { offset: Point::new(1e9, -1e9), blur: 1e9, color: Color::BLACK }]);
    b.stroke_path(Path::rect(Rect::new(0.0, 0.0, 5.0, 5.0)), Stroke { width: 1e6, dashes: vec![0.0, 0.0], ..Default::default() }, Color::BLACK);
    b.pop_layer();
    let mut px = vec![0u8; 32 * 32 * 4];
    r.render(&b.finish(), &mut px, 32, 32, 128, &[]);
}

#[test]
fn inset_shadow_of_a_small_circle_hugs_its_edge() {
    let mut b = Builder::new().with_background(Color::WHITE);
    let r = Rect::new(4.0, 4.0, 12.0, 12.0);
    b.rounded_rect(r, Radii::uniform(6.0), Color::WHITE);
    b.box_shadow(r, Radii::uniform(6.0), Point::new(0.0, 1.0), 1.0, 0.0, Color::rgba(0, 0, 0, 255), true);
    let list = b.finish();
    let mut px = vec![0u8; 20 * 20 * 4];
    Renderer::new(RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 16).render(&list, &mut px, 20, 20, 80, &[]);
    let at = |x: usize, y: usize| px[(y * 20 + x) * 4];
    for y in 4..16 {
        println!("{}", (4..16).map(|x| format!("{:4}", at(x, y))).collect::<String>());
    }
    // Arriba hay sombra; el centro y la mitad de abajo estan limpios.
    assert!(at(10, 4) < 200, "{}", at(10, 4));
    for (x, y) in [(10, 7), (10, 10), (9, 12), (12, 10)] {
        assert!(at(x, y) > 250, "({x}, {y}): {}", at(x, y));
    }
}

/// Un hueco transparente en lo ya pintado: recorte y capa vacia que conserva solo lo que
/// cubre. Asi deja el motor sitio al video, que se compone por debajo de la pagina.
#[test]
fn empty_destination_in_layer_punches_a_hole() {
    let mut b = white();
    b.rect(Rect::new(0.0, 0.0, 64.0, 64.0), Color::rgb(255, 0, 0));
    b.push_clip_rect(Rect::new(8.0, 8.0, 40.0, 20.0));
    b.push_layer(1.0, BlendMode::DestinationIn, Vec::new());
    b.pop_layer();
    b.pop_clip();
    // Lo pintado despues queda encima del hueco, con su alfa.
    b.rect(Rect::new(40.0, 8.0, 8.0, 8.0), Color::rgba(0, 0, 255, 128));
    let px = draw(&b.finish());
    assert_eq!(at(&px, 20, 20), [0, 0, 0, 0]);
    assert_eq!(at(&px, 8, 8), [0, 0, 0, 0]);
    assert_eq!(at(&px, 47, 27), [0, 0, 0, 0]);
    assert_eq!(at(&px, 4, 4), [0, 0, 255, 255]);
    assert_eq!(at(&px, 48, 20), [0, 0, 255, 255]);
    let over = at(&px, 44, 12);
    assert!(over[0] >= 127 && over[0] <= 129 && over[2] == 0 && over[3] >= 127 && over[3] <= 129, "{over:?}");
}

/// Un `backdrop-filter: blur(20px)` que cubre la ventana (la cortina de los menus de apple.com)
/// repintaba y desenfocaba lo de debajo una vez por baldosa, con margen: con baldosas de 256x32,
/// seis veces la ventana. Ahora se prepara una vez por fotograma para toda la zona (como mucho la
/// ventana y su margen); el resultado es el mismo con uno o varios hilos.
#[test]
fn window_wide_backdrop_blur_repaints_little_extra() {
    let (w, h) = (1200u32, 800u32);
    let mut b = white();
    for i in 0..40 {
        b.rect(Rect::new((i * 29 % 1100) as f32, (i * 53 % 700) as f32, 80.0, 60.0), Color::rgb(200, (i * 6) as u8, 40));
    }
    b.push(Item::Backdrop { rect: Rect::new(0.0, 0.0, w as f32, h as f32), radii: Radii::default(), filters: vec![Filter::Blur(20.0)] });
    let list = b.finish();
    let draw = |threads: usize| {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let r = Renderer::new(RenderOptions { threads, ..RenderOptions::default() }, 1 << 20, 1 << 20);
        let stats = r.render(&list, &mut px, w, h, w as usize * 4, &[]);
        (px, stats)
    };
    let (one, stats) = draw(1);
    let area = u64::from(w * h);
    assert!(stats.filtered_px > 0 && stats.filtered_px <= area * 5 / 4, "repintado para el filtro: {} px para {area}", stats.filtered_px);
    assert!(one == draw(4).0, "mismo resultado con varios hilos");
}
