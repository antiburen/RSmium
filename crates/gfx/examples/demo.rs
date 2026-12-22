//! Genera escenas de prueba en PNG y mide un fotograma de texto denso.
//! Uso: cargo run --release -p rsm-gfx --example demo -- <directorio_salida>
#![forbid(unsafe_code)]

#[path = "common/png_util.rs"]
mod png_util;

use rsm_gfx::list::{Gradient, Spread};
use rsm_gfx::*;
use rsm_text::db::{FamilyName, FontDb, FontQuery, FontStyle};
use rsm_text::unicode::bidi::reorder_runs;
use rsm_text::{TextShaper, TextStyle};
use std::sync::Arc;
use std::time::Instant;

const LOREM: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat. Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum. Ñandú, pingüino, ¿qué tal? «Comillas» — rayas y cifras 0123456789.";

fn style(fam: &str, size: f32) -> TextStyle {
    TextStyle { families: vec![FamilyName::parse(fam)], size, ..Default::default() }
}

#[allow(clippy::too_many_arguments)]
/// Dibuja un parrafo con ajuste de linea simple por palabras (LTR). Devuelve la y final.
fn paragraph(b: &mut Builder, sh: &TextShaper, text: &str, st: &TextStyle, x: f32, mut y: f32, width: f32, color: Color) -> f32 {
    let m = sh.metrics(st);
    let lh = m.normal_line_height();
    let space = sh.measure(" ", st);
    let mut pen = x;
    y += m.ascent.round();
    for word in text.split(' ') {
        let w = sh.measure(word, st);
        if pen > x && pen + w > x + width {
            pen = x;
            y += lh;
        }
        let (_, runs) = sh.shape_paragraph(word, st, Some(0));
        let mut px = pen;
        for r in &runs {
            b.shaped_run(r, Point::new(px, y), color);
            px += r.width;
        }
        pen += w + space;
    }
    y + m.descent.round()
}

#[allow(clippy::too_many_arguments)]
/// Una linea bidi: tramos en orden visual.
fn bidi_line(b: &mut Builder, sh: &TextShaper, text: &str, st: &TextStyle, x: f32, y: f32, base: Option<u8>, color: Color) -> f32 {
    let (_, runs) = sh.shape_paragraph(text, st, base);
    let mut v: Vec<(usize, u8)> = runs.iter().enumerate().map(|(i, r)| (i, r.level)).collect();
    reorder_runs(&mut v);
    let total: f32 = runs.iter().map(|r| r.width).sum();
    let rtl = runs.first().map(|r| r.level % 2 == 1).unwrap_or(false) && base == Some(1);
    let mut px = if rtl { x - total } else { x };
    for (i, _) in v {
        b.shaped_run(&runs[i], Point::new(px, y), color);
        px += runs[i].width;
    }
    total
}

/// Amplia una zona (vecino mas cercano) para revisar el antialiasing.
fn zoom(px: &[u8], w: u32, zx: u32, zy: u32, zw: u32, zh: u32, f: u32) -> (Vec<u8>, u32, u32) {
    let mut z = vec![0u8; (zw * f * zh * f * 4) as usize];
    for y in 0..zh * f {
        for x in 0..zw * f {
            let s = (((zy + y / f) * w + zx + x / f) * 4) as usize;
            let d = ((y * zw * f + x) * 4) as usize;
            z[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    (z, zw * f, zh * f)
}

fn save(dir: &str, name: &str, px: &[u8], w: u32, h: u32) {
    let p = std::path::Path::new(dir).join(name);
    std::fs::write(&p, png_util::encode_bgra(px, w, h, w as usize * 4)).expect("escritura");
    println!("escrito {}", p.display());
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());
    let t = Instant::now();
    let db = Arc::new(FontDb::system(64 << 20));
    println!("indice: {} caras en {:?}", db.faces().len(), t.elapsed());
    let sh = TextShaper::new(db.clone(), 8 << 20);
    let renderer = Renderer::new(RenderOptions::default(), 16 << 20, 8 << 20);

    // 1. Parrafos a 13-16 px.
    {
        let (w, h) = (900u32, 760u32);
        let mut b = Builder::new().with_background(Color::WHITE);
        let mut y = 10.0;
        for (fam, size) in [("Segoe UI", 13.0), ("Arial", 14.0), ("Times New Roman", 15.0), ("Calibri", 16.0), ("Georgia", 16.0), ("Consolas", 13.0)] {
            y = paragraph(&mut b, &sh, &format!("{fam} {size}px — {LOREM}"), &style(fam, size), 12.0, y, 870.0, Color::rgb(20, 20, 20)) + 10.0;
        }
        let bold = TextStyle { query: FontQuery { weight: 700.0, ..Default::default() }, ..style("Segoe UI", 15.0) };
        y = paragraph(&mut b, &sh, "Negrita Segoe UI 15px: The quick brown fox jumps over the lazy dog.", &bold, 12.0, y, 870.0, Color::rgb(0, 0, 0)) + 6.0;
        let ital = TextStyle { query: FontQuery { style: FontStyle::Italic, ..Default::default() }, ..style("Georgia", 15.0) };
        y = paragraph(&mut b, &sh, "Cursiva Georgia 15px: The quick brown fox jumps over the lazy dog.", &ital, 12.0, y, 870.0, Color::rgb(0, 0, 0)) + 6.0;
        let _ = paragraph(
            &mut b,
            &sh,
            "Texto claro sobre fondo oscuro no aplica aqui; enlaces en azul: https://example.org/ruta?x=1",
            &style("Segoe UI", 14.0),
            12.0,
            y,
            870.0,
            Color::rgb(0, 0, 238),
        );
        let list = b.finish();
        let mut px = vec![0u8; (w * h * 4) as usize];
        renderer.render(&list, &mut px, w, h, w as usize * 4, &[]);
        save(&dir, "parrafos.png", &px, w, h);
        let (z, zw, zh) = zoom(&px, w, 8, 8, 300, 40, 4);
        save(&dir, "parrafos_zoom.png", &z, zw, zh);
    }

    // 2. Arabe, hebreo, CJK, emoji.
    {
        let (w, h) = (900u32, 520u32);
        let mut b = Builder::new().with_background(Color::WHITE);
        let ar = style("Segoe UI", 24.0);
        bidi_line(&mut b, &sh, "مرحبا بالعالم، هذا نص عربي للاختبار.", &ar, 880.0, 40.0, Some(1), Color::BLACK);
        bidi_line(&mut b, &sh, "السلام عليكم ورحمة الله وبركاته ١٢٣", &style("Arial", 20.0), 880.0, 80.0, Some(1), Color::BLACK);
        bidi_line(&mut b, &sh, "Mezcla: el árabe «مرحبا بكم» dentro de texto latino (123).", &style("Segoe UI", 18.0), 20.0, 120.0, Some(0), Color::BLACK);
        bidi_line(&mut b, &sh, "עברית: שָׁלוֹם עוֹלָם, זה טקסט לבדיקה.", &style("Arial", 22.0), 880.0, 160.0, Some(1), Color::BLACK);
        bidi_line(&mut b, &sh, "中文排版测试：你好，世界！日本語のテキスト。한국어 텍스트.", &style("sans-serif", 20.0), 20.0, 205.0, Some(0), Color::BLACK);
        bidi_line(&mut b, &sh, "Ελληνικά και кириллица: Привет мир! Γειά σου κόσμε!", &style("Times New Roman", 20.0), 20.0, 245.0, Some(0), Color::BLACK);
        bidi_line(&mut b, &sh, "Emoji 16px: 😀😂🥰👍🏽👨‍👩‍👧‍👦🇪🇸🎉❤️🔥✅", &style("Segoe UI", 16.0), 20.0, 285.0, Some(0), Color::BLACK);
        bidi_line(&mut b, &sh, "😀🎨🌈🦄🍕🚀", &style("Segoe UI", 48.0), 20.0, 360.0, Some(0), Color::BLACK);
        bidi_line(&mut b, &sh, "🐱🌍🎸", &style("Segoe UI", 96.0), 20.0, 480.0, Some(0), Color::BLACK);
        let list = b.finish();
        let mut px = vec![0u8; (w * h * 4) as usize];
        renderer.render(&list, &mut px, w, h, w as usize * 4, &[]);
        save(&dir, "escrituras.png", &px, w, h);
        let (z, zw, zh) = zoom(&px, w, 150, 100, 330, 30, 3);
        save(&dir, "escrituras_zoom.png", &z, zw, zh);
    }

    // 3. Formas, sombras, gradientes, bordes, capas.
    {
        let (w, h) = (900u32, 700u32);
        let mut b = Builder::new().with_background(Color::rgb(240, 242, 245));
        // Tarjetas con sombra y esquinas redondeadas.
        for (i, blur) in [4.0f32, 12.0, 24.0].iter().enumerate() {
            let r = Rect::new(30.0 + i as f32 * 200.0, 30.0, 160.0, 100.0);
            b.box_shadow(r, Radii::uniform(12.0), Point::new(0.0, 4.0), *blur, 0.0, Color::rgba(0, 0, 0, 90), false);
            b.rounded_rect(r, Radii::uniform(12.0), Color::WHITE);
        }
        let r = Rect::new(630.0, 30.0, 160.0, 100.0);
        b.rounded_rect(r, Radii::uniform(20.0), Color::rgb(255, 255, 255));
        b.box_shadow(r, Radii::uniform(20.0), Point::new(3.0, 3.0), 10.0, 0.0, Color::rgba(0, 0, 80, 140), true);
        // Gradientes.
        let stops = vec![(0.0, Color::rgb(255, 0, 80)), (0.5, Color::rgb(255, 200, 0)), (1.0, Color::rgb(0, 120, 255))];
        b.gradient_rect(Rect::new(30.0, 170.0, 250.0, 120.0), Gradient::linear(Point::new(30.0, 170.0), Point::new(280.0, 290.0), stops.clone()));
        b.gradient_rect(Rect::new(310.0, 170.0, 250.0, 120.0), Gradient::radial(Point::new(435.0, 230.0), 125.0, 60.0, stops.clone()));
        b.gradient_rect(
            Rect::new(590.0, 170.0, 120.0, 120.0),
            Gradient::conic(
                Point::new(650.0, 230.0),
                0.0,
                vec![(0.0, Color::rgb(255, 0, 0)), (0.33, Color::rgb(0, 255, 0)), (0.66, Color::rgb(0, 0, 255)), (1.0, Color::rgb(255, 0, 0))],
            ),
        );
        let mut rep = Gradient::linear(
            Point::new(730.0, 170.0),
            Point::new(750.0, 190.0),
            vec![(0.0, Color::rgb(30, 30, 30)), (0.5, Color::rgb(30, 30, 30)), (0.5, Color::rgb(250, 200, 0)), (1.0, Color::rgb(250, 200, 0))],
        );
        rep.spread = Spread::Repeat;
        b.push_clip_rounded_rect(Rect::new(730.0, 170.0, 140.0, 120.0), Radii::uniform(60.0));
        b.gradient_rect(Rect::new(730.0, 170.0, 140.0, 120.0), rep);
        b.pop_clip();
        // Bordes de todos los estilos.
        let styles = [
            BorderStyle::Solid,
            BorderStyle::Dashed,
            BorderStyle::Dotted,
            BorderStyle::Double,
            BorderStyle::Groove,
            BorderStyle::Ridge,
            BorderStyle::Inset,
            BorderStyle::Outset,
        ];
        for (i, s) in styles.iter().enumerate() {
            let r = Rect::new(30.0 + i as f32 * 105.0, 320.0, 90.0, 70.0);
            b.rect(r, Color::WHITE);
            b.border_uniform(r, Radii::uniform(if i % 2 == 0 { 0.0 } else { 14.0 }), 6.0, Color::rgb(60, 110, 200), *s);
        }
        let sides = [
            BorderSide { width: 8.0, color: Color::rgb(220, 50, 50), style: BorderStyle::Solid },
            BorderSide { width: 4.0, color: Color::rgb(50, 170, 50), style: BorderStyle::Solid },
            BorderSide { width: 12.0, color: Color::rgb(50, 50, 220), style: BorderStyle::Solid },
            BorderSide { width: 2.0, color: Color::rgb(200, 150, 0), style: BorderStyle::Solid },
        ];
        b.border(Rect::new(30.0, 420.0, 180.0, 110.0), Radii::uniform(30.0), sides);
        // Trazos.
        let mut p = Path::new();
        p.move_to(250.0, 520.0).cubic_to(300.0, 400.0, 380.0, 600.0, 440.0, 440.0).line_to(470.0, 520.0);
        b.stroke_path(p.clone(), Stroke { width: 8.0, join: LineJoin::Round, cap: LineCap::Round, ..Default::default() }, Color::rgb(120, 0, 160));
        b.stroke_path(p, Stroke { width: 2.0, dashes: vec![10.0, 6.0], ..Default::default() }, Color::rgb(255, 255, 255));
        let mut star = Path::new();
        for i in 0..10 {
            let a = i as f32 * std::f32::consts::PI / 5.0 - std::f32::consts::FRAC_PI_2;
            let rr = if i % 2 == 0 { 55.0 } else { 22.0 };
            let (x, y) = (560.0 + rr * a.cos(), 480.0 + rr * a.sin());
            if i == 0 {
                star.move_to(x, y)
            } else {
                star.line_to(x, y)
            };
        }
        star.close();
        b.fill_path(star, FillRule::NonZero, Color::rgb(250, 180, 0));
        // Capa con opacidad, modo de mezcla y filtros.
        b.push_layer(0.6, BlendMode::Multiply, vec![]);
        b.rounded_rect(Rect::new(640.0, 420.0, 120.0, 120.0), Radii::uniform(60.0), Color::rgb(0, 160, 255));
        b.rounded_rect(Rect::new(700.0, 440.0, 120.0, 120.0), Radii::uniform(60.0), Color::rgb(255, 60, 120));
        b.pop_layer();
        b.push_layer(1.0, BlendMode::Normal, vec![Filter::DropShadow { offset: Point::new(4.0, 4.0), blur: 3.0, color: Color::rgba(0, 0, 0, 160) }]);
        bidi_line(&mut b, &sh, "Sombra de texto", &style("Segoe UI", 28.0), 30.0, 600.0, Some(0), Color::rgb(30, 120, 220));
        b.pop_layer();
        b.push_layer(1.0, BlendMode::Normal, vec![Filter::Blur(2.5)]);
        bidi_line(&mut b, &sh, "Desenfoque", &style("Georgia", 28.0), 300.0, 600.0, Some(0), Color::BLACK);
        b.pop_layer();
        b.push_transform(Transform::translate(620.0, 640.0).pre(&Transform::rotate(-0.3)));
        bidi_line(&mut b, &sh, "Texto rotado", &style("Arial", 22.0), 0.0, 0.0, Some(0), Color::rgb(180, 0, 0));
        b.pop_transform();
        let list = b.finish();
        let mut px = vec![0u8; (w * h * 4) as usize];
        renderer.render(&list, &mut px, w, h, w as usize * 4, &[]);
        save(&dir, "formas.png", &px, w, h);
        let (z, zw, zh) = zoom(&px, w, 20, 20, 200, 130, 4);
        save(&dir, "formas_zoom.png", &z, zw, zh);
    }

    // 4. Fotograma 1920x1080 de texto denso.
    {
        let (w, h) = (1920u32, 1080u32);
        let st = style("Segoe UI", 13.0);
        let t0 = Instant::now();
        let mut b = Builder::new().with_background(Color::WHITE);
        let mut y = 4.0;
        let mut n = 0;
        while y < h as f32 - 20.0 {
            y = paragraph(&mut b, &sh, LOREM, &st, 8.0, y, 1900.0, Color::rgb(30, 30, 30)) + 2.0;
            n += 1;
        }
        let list = b.finish();
        let shape_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let glyphs: usize = list.items.iter().map(|i| if let Item::Glyphs { glyphs, .. } = i { glyphs.len() } else { 0 }).sum();
        let mut px = vec![0u8; (w * h * 4) as usize];
        // Renderizador nuevo: caches de glifos vacias.
        let renderer = Renderer::new(RenderOptions::default(), 16 << 20, 8 << 20);
        let cold = renderer.render(&list, &mut px, w, h, w as usize * 4, &[]);
        let mut times = Vec::new();
        for _ in 0..20 {
            let s = renderer.render(&list, &mut px, w, h, w as usize * 4, &[]);
            times.push((s.prepare_us + s.raster_us) as f64 / 1000.0);
        }
        times.sort_by(|a, b| a.total_cmp(b));
        let one = Renderer::new(RenderOptions { threads: 1, ..Default::default() }, 16 << 20, 8 << 20);
        let _ = one.render(&list, &mut px, w, h, w as usize * 4, &[]);
        let s1 = one.render(&list, &mut px, w, h, w as usize * 4, &[]);
        // Desplazamiento de 40 px: se mueven pixeles y solo se repinta la franja expuesta con la
        // lista desplazada; el resultado debe coincidir con un repintado completo.
        let mut moved = list.clone();
        let mut items = vec![Item::PushTransform(Transform::translate(0.0, -40.0))];
        items.append(&mut moved.items);
        items.push(Item::PopTransform);
        moved.items = items;
        let exposed = scroll(&mut px, w, h, w as usize * 4, IRect::new(0, 0, w as i32, h as i32), 0, -40);
        let sp = renderer.render(&moved, &mut px, w, h, w as usize * 4, &exposed);
        let mut full = vec![0u8; (w * h * 4) as usize];
        renderer.render(&moved, &mut full, w, h, w as usize * 4, &[]);
        println!("scroll+repintado parcial identico al completo: {}", full == px);
        save(&dir, "denso_1920.png", &px, w, h);
        println!("texto denso: {n} parrafos, {glyphs} glifos, {} ordenes; shaping+lista {:.1} ms", list.items.len(), shape_ms);
        println!(
            "fotograma frio: preparar {:.1} ms + raster {:.1} ms; caliente ({} hilos): mediana {:.2} ms, min {:.2} ms; 1 hilo: {:.2} ms; repintado tras scroll 40px: {:.2} ms",
            cold.prepare_us as f64 / 1000.0,
            cold.raster_us as f64 / 1000.0,
            renderer.options.threads,
            times[times.len() / 2],
            times[0],
            (s1.prepare_us + s1.raster_us) as f64 / 1000.0,
            (sp.prepare_us + sp.raster_us) as f64 / 1000.0
        );
        println!(
            "RAM: superficie {:.1} MiB, display list {:.2} MiB, cache de glifos {:.2} MiB ({} mascaras), cache de color {:.2} MiB, cache de shaping {:.2} MiB, fuentes cargadas {:.1} MiB",
            (w * h * 4) as f64 / 1048576.0,
            list.bytes() as f64 / 1048576.0,
            renderer.glyphs.bytes() as f64 / 1048576.0,
            renderer.glyphs.len(),
            renderer.color_glyphs.bytes() as f64 / 1048576.0,
            sh.cache_bytes() as f64 / 1048576.0,
            db.cached_bytes() as f64 / 1048576.0
        );
    }
}
