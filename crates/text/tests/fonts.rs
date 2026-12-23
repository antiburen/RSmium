//! Pruebas sobre fuentes reales del sistema. Cada prueba se omite si falta la fuente.
#![forbid(unsafe_code)]

use rsm_text::font::{BBoxSink, Font, Tag, face_count};
use rsm_text::shape::{ShapeParams, shape};
use rsm_text::unicode::Script;
use std::path::PathBuf;

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

fn font_path(name: &str) -> Option<PathBuf> {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let p = win.join("Fonts").join(name);
    if p.exists() { Some(p) } else { None }
}

fn open(name: &str, index: u32) -> Option<Font> {
    let p = font_path(name)?;
    let d = std::fs::read(p).ok()?;
    Font::from_bytes(d, index).ok()
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => {
                omitida("falta la fuente");
                return;
            }
        }
    };
}

fn params(size: f32, rtl: bool, script: Script) -> ShapeParams<'static> {
    ShapeParams { size, rtl, script, lang: None, features: &[] }
}

#[test]
fn arial_basics() {
    let f = need!(open("arial.ttf", 0));
    assert_eq!(f.units_per_em(), 2048);
    assert!(f.num_glyphs() > 3000);
    let a = f.glyph_index('A');
    assert_ne!(a, 0);
    assert_eq!(f.advance(a), 1366.0);
    let b = f.glyph_bbox(a).unwrap();
    assert!(b.x_min >= -10.0 && b.x_min < 10.0, "{b:?}");
    assert!((b.y_max - 1466.0).abs() < 2.0, "{b:?}");
    assert_eq!(b.y_min, 0.0);
    // 'o' tiene dos contornos con curvas.
    let mut s = BBoxSink::default();
    assert!(f.outline(f.glyph_index('o'), &mut s));
    assert!(s.segments > 8);
    // Compuesto: 'é' (acento sobre e).
    let e = f.glyph_bbox(f.glyph_index('é')).unwrap();
    let e0 = f.glyph_bbox(f.glyph_index('e')).unwrap();
    assert!(e.y_max > e0.y_max + 200.0);
    let m = f.metrics();
    assert_eq!(m.ascent, 1854.0);
    assert_eq!(m.descent, 434.0);
    assert_eq!(m.line_gap, 67.0);
    let n = f.names();
    assert_eq!(n.family, "Arial");
}

#[test]
fn arial_kerning_gpos() {
    let f = need!(open("arial.ttf", 0));
    let g = shape(&f, "AV", 0, &params(2048.0, false, Script::LATIN));
    assert_eq!(g.len(), 2);
    assert!(g[0].x_advance < 1366.0, "kern AV {:?}", g);
    let g2 = shape(&f, "AV", 0, &ShapeParams { features: &[(Tag(*b"kern"), 0)], ..params(2048.0, false, Script::LATIN) });
    assert_eq!(g2[0].x_advance, 1366.0);
}

#[test]
fn calibri_ligatures() {
    let f = need!(open("calibri.ttf", 0));
    let g = shape(&f, "office", 0, &params(16.0, false, Script::LATIN));
    assert!(g.len() < 6, "sin ligadura: {}", g.len());
    // Los clusters siguen siendo monotonos.
    assert!(g.windows(2).all(|w| w[0].cluster <= w[1].cluster));
    let g = shape(&f, "office", 0, &ShapeParams { features: &[(Tag(*b"liga"), 0)], ..params(16.0, false, Script::LATIN) });
    assert_eq!(g.len(), 6);
}

#[test]
fn ttc_collection() {
    let p = need!(font_path("cambria.ttc"));
    let d = std::fs::read(p).unwrap();
    assert!(face_count(&d) >= 2);
    let f0 = Font::from_bytes(d.clone(), 0).unwrap();
    let f1 = Font::from_bytes(d.clone(), 1).unwrap();
    assert_ne!(f0.names().family, f1.names().family);
    assert!(f1.has_table(Tag(*b"MATH")) || f0.has_table(Tag(*b"MATH")));
    assert!(Font::from_bytes(d, 99).is_err());
}

#[test]
fn variable_bahnschrift() {
    let f = need!(open("bahnschrift.ttf", 0));
    assert!(f.is_variable());
    let w = f.axes().iter().find(|a| a.tag == Tag(*b"wght")).unwrap();
    assert!(w.min < w.default && w.default < w.max);
    let thin = f.with_variations(&[(Tag(*b"wght"), w.min)]);
    let bold = f.with_variations(&[(Tag(*b"wght"), w.max)]);
    assert_ne!(thin.key(), bold.key());
    let g = f.glyph_index('H');
    let (a0, a1) = (thin.advance(g), bold.advance(g));
    assert!(a1 >= a0, "avance {a0} {a1}");
    let b0 = f.glyph_bbox(g).unwrap();
    let b1 = bold.glyph_bbox(g).unwrap();
    assert!(b1.x_max - b1.x_min > b0.x_max - b0.x_min);
    assert!((bold.axis_value(Tag(*b"wght")).unwrap() - w.max).abs() < 1.0);
}

#[test]
fn variable_segoe_ui_hvar() {
    let f = need!(open("SegUIVar.ttf", 0));
    let w = f.axes().iter().find(|a| a.tag == Tag(*b"wght")).copied().unwrap();
    let g = f.glyph_index('m');
    let a = f.with_variations(&[(Tag(*b"wght"), w.min)]).advance(g);
    let b = f.with_variations(&[(Tag(*b"wght"), w.max)]).advance(g);
    assert!(b > a);
}

#[test]
fn arabic_joining_segoe() {
    let f = need!(open("segoeui.ttf", 0));
    let iso: Vec<u16> = "سلام".chars().map(|c| f.glyph_index(c)).collect();
    let g = shape(&f, "سلام", 0, &params(32.0, true, Script::ARABIC));
    assert!(!g.is_empty());
    // Orden visual: el primer caracter logico (cluster 0) queda a la derecha (ultimo).
    assert_eq!(g.last().unwrap().cluster, 0);
    let ids: Vec<u16> = g.iter().rev().map(|x| x.id).collect();
    assert_ne!(ids, iso, "sin formas contextuales");
    // Aislado: una sola letra mantiene la forma aislada.
    let one = shape(&f, "س", 0, &params(32.0, true, Script::ARABIC));
    assert_eq!(one[0].id, iso[0]);
    // Lam-alef: Segoe UI la forma con rlig contextual (dos piezas distintas de init/fina).
    let la = shape(&f, "لا", 0, &params(32.0, true, Script::ARABIC));
    let off = [(Tag(*b"rlig"), 0)];
    let plain = shape(&f, "لا", 0, &ShapeParams { features: &off, ..params(32.0, true, Script::ARABIC) });
    assert_ne!(la.iter().map(|g| g.id).collect::<Vec<_>>(), plain.iter().map(|g| g.id).collect::<Vec<_>>(), "lam-alef");
}

#[test]
fn hebrew_marks() {
    let f = need!(open("arial.ttf", 0));
    let g = shape(&f, "שָׁלוֹם", 0, &params(32.0, true, Script::HEBREW));
    assert!(g.len() >= 4);
    // Las marcas no avanzan.
    assert!(g.iter().filter(|x| x.x_advance == 0.0).count() >= 2);
}

#[test]
fn cyrillic_greek_cjk() {
    let f = need!(open("arial.ttf", 0));
    for s in ["Привет", "Γειά σου"] {
        let g = shape(&f, s, 0, &params(16.0, false, Script::LATIN));
        assert!(g.iter().all(|x| x.id != 0), "{s}");
    }
    let y = need!(open("msyh.ttc", 0));
    let g = shape(&y, "中文字体", 0, &params(16.0, false, Script::HAN));
    assert_eq!(g.len(), 4);
    assert!(g.iter().all(|x| x.id != 0 && (x.x_advance - 16.0).abs() < 0.01));
}

#[test]
fn emoji_colr() {
    let f = need!(open("seguiemj.ttf", 0));
    assert!(f.has_color_glyphs());
    let g = f.glyph_index('😀');
    assert_ne!(g, 0);
    assert!(f.is_color_glyph(g));
    let b = rsm_text::font::colr::color_glyph_bounds(&f, g).unwrap();
    assert!(b.x_max > b.x_min && b.y_max > b.y_min);
}

#[test]
fn woff1_roundtrip() {
    let p = need!(font_path("arial.ttf"));
    let d = std::fs::read(p).unwrap();
    let orig = Font::from_bytes(d.clone(), 0).unwrap();
    // WOFF1 sin comprimir construido a mano a partir de las tablas.
    let tags = orig.table_tags();
    let mut tables: Vec<(Tag, Vec<u8>)> = tags.iter().map(|t| (*t, orig.table(*t).unwrap().to_vec())).collect();
    tables.sort_by_key(|t| t.0);
    let n = tables.len();
    let mut w = Vec::new();
    w.extend_from_slice(b"wOFF");
    w.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    w.extend_from_slice(&0u32.to_be_bytes()); // length (se ignora)
    w.extend_from_slice(&(n as u16).to_be_bytes());
    w.extend_from_slice(&[0; 2]);
    w.extend_from_slice(&[0; 28]);
    let mut off = 44 + n * 20;
    let mut body = Vec::new();
    for (t, data) in &tables {
        w.extend_from_slice(&t.0);
        w.extend_from_slice(&(off as u32).to_be_bytes());
        w.extend_from_slice(&(data.len() as u32).to_be_bytes());
        w.extend_from_slice(&(data.len() as u32).to_be_bytes());
        w.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        off = 44 + n * 20 + body.len();
    }
    w.extend_from_slice(&body);
    let f = Font::from_bytes(w, 0).unwrap();
    assert_eq!(f.num_glyphs(), orig.num_glyphs());
    assert_eq!(f.glyph_index('Q'), orig.glyph_index('Q'));
    assert_eq!(f.glyph_bbox(f.glyph_index('Q')), orig.glyph_bbox(orig.glyph_index('Q')));
}

#[test]
fn every_system_font_parses_without_panic() {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let Ok(rd) = std::fs::read_dir(win.join("Fonts")) else { return };
    let mut n = 0;
    for e in rd.flatten().take(400) {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "ttf" && ext != "ttc" {
            continue;
        }
        let Ok(d) = std::fs::read(&p) else { continue };
        for i in 0..face_count(&d).min(4) {
            if let Ok(f) = Font::from_bytes(d.clone(), i) {
                for c in ['a', 'Z', '0', 'é', 'ж', 'ب'] {
                    let g = f.glyph_index(c);
                    let mut s = BBoxSink::default();
                    f.outline(g, &mut s);
                    let _ = f.advance(g);
                }
                let _ = shape(&f, "Hola, mundo", 0, &params(16.0, false, Script::LATIN));
                n += 1;
            }
        }
    }
    eprintln!("caras abiertas: {n}");
}

#[test]
fn soft_hyphen_is_invisible() {
    let f = need!(open("arial.ttf", 0));
    // Arial tiene glifo para U+00AD, pero no debe verse ni ocupar.
    assert_ne!(f.glyph_index('\u{AD}'), 0);
    let p = params(16.0, false, Script::LATIN);
    let with = shape(&f, "ab\u{AD}c\u{AD}", 0, &p);
    let without = shape(&f, "abc", 0, &p);
    assert_eq!(with.len(), 3);
    let ids = |g: &[rsm_text::shape::ShapedGlyph]| g.iter().map(|g| g.id).collect::<Vec<_>>();
    assert_eq!(ids(&with), ids(&without));
    let width = |g: &[rsm_text::shape::ShapedGlyph]| g.iter().map(|g| g.x_advance).sum::<f32>();
    assert_eq!(width(&with), width(&without));
    // Las letras conservan su posicion en el texto original.
    assert_eq!(with[2].cluster, 4);
    // Solo, no produce nada.
    assert!(shape(&f, "\u{AD}", 0, &p).is_empty());
}
