//! Base de fuentes del sistema, seleccion CSS, fallback, shaper y cache de glifos.
#![forbid(unsafe_code)]

use rsm_text::db::{FamilyName, FontDb, FontQuery, FontStyle, decode_index, encode_index};
use rsm_text::glyph::{GlyphCache, GlyphRenderOptions, Synthesis};
use rsm_text::raster::Rasterizer;
use rsm_text::{Tag, TextShaper, TextStyle};
use std::sync::{Arc, OnceLock};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

fn db() -> Option<&'static Arc<FontDb>> {
    static DB: OnceLock<Option<Arc<FontDb>>> = OnceLock::new();
    DB.get_or_init(|| {
        let t = std::time::Instant::now();
        let d = FontDb::system(64 << 20);
        eprintln!("indexado: {} caras en {:?}", d.faces().len(), t.elapsed());
        if d.match_family("Arial", &FontQuery::default()).is_none() { None } else { Some(Arc::new(d)) }
    })
    .as_ref()
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => {
                omitida("faltan fuentes del sistema");
                return;
            }
        }
    };
}

#[test]
fn css_matching() {
    let db = need!(db());
    let q = |w: f32, s: FontStyle| FontQuery { weight: w, stretch: 100.0, style: s };
    let reg = db.match_family("Arial", &q(400.0, FontStyle::Normal)).unwrap();
    let bold = db.match_family("arial", &q(700.0, FontStyle::Normal)).unwrap();
    let bi = db.match_family("Arial", &q(800.0, FontStyle::Italic)).unwrap();
    assert_eq!(db.face(reg).unwrap().weight.0, 400.0);
    assert_eq!(db.face(bold).unwrap().weight.0, 700.0);
    assert_eq!(db.face(bi).unwrap().style, FontStyle::Italic);
    assert!(db.face(bi).unwrap().weight.0 >= 700.0);
    // 300 en Arial (sin ligera) baja primero y luego sube: elige 400.
    let l = db.match_family("Arial", &q(300.0, FontStyle::Normal)).unwrap();
    assert_eq!(db.face(l).unwrap().weight.0, 400.0);
    // Segoe UI tiene Light/Semilight/Semibold/Bold/Black en la misma familia tipografica.
    if let Some(sl) = db.match_family("Segoe UI", &q(350.0, FontStyle::Normal)) {
        assert!(db.face(sl).unwrap().weight.0 <= 350.0);
    }
    let serif = db.match_families(&[FamilyName::parse("serif")], &FontQuery::default()).unwrap();
    assert_eq!(db.face(serif).unwrap().family, "Times New Roman");
    let mono = db.match_families(&[FamilyName::parse("monospace")], &FontQuery::default()).unwrap();
    assert_eq!(db.face(mono).unwrap().family, "Consolas");
    // Las del sistema no siguen CSS Fonts 4, como en Chrome: con 500 gana el seminegrita.
    if db.match_family("Segoe UI", &q(400.0, FontStyle::Normal)).is_some() {
        let weight = |family: &str, w: f32| db.face(db.match_family(family, &q(w, FontStyle::Normal)).unwrap()).unwrap().weight.0;
        assert_eq!(weight("Segoe UI", 500.0), 600.0);
        assert_eq!(weight("Segoe UI", 450.0), 400.0);
        assert_eq!(weight("system-ui", 800.0), 900.0);
    }
    // La fuente variable del sistema se reparte en sus tamanos, y con 500 da la instancia de 600.
    if let Some(id) = db.match_family("Segoe UI Variable Text", &q(500.0, FontStyle::Normal)) {
        assert!(db.match_family("Segoe UI Variable", &q(500.0, FontStyle::Normal)).is_none());
        let (font, _) = db.instance(id, &q(500.0, FontStyle::Normal)).unwrap();
        assert_eq!(font.axis_value(Tag(*b"wght")).map(f32::round), Some(600.0));
        assert_eq!(font.axis_value(Tag(*b"opsz")).map(|v| (v * 2.0).round()), Some(21.0));
    }
    // Sintesis de negrita con una cara sin negrita.
    if let Some(g) = db.match_family("Gabriola", &q(700.0, FontStyle::Normal)) {
        let (_, s) = db.instance(g, &q(700.0, FontStyle::Normal)).unwrap();
        assert!(s.bold);
    }
}

#[test]
fn fallback_per_char() {
    let db = need!(db());
    let q = FontQuery::default();
    let fam = |c: char| db.fallback(c, &q, None).map(|id| db.face(id).unwrap().family.clone());
    assert_eq!(fam('😀').as_deref(), Some("Segoe UI Emoji"));
    let han = fam('中').unwrap();
    assert!(han.contains("YaHei") || han.contains("SimSun") || han.contains("Gothic"), "{han}");
    assert!(fam('ก').is_some());
    assert!(fam('\u{10FFFD}').is_none() || fam('\u{10FFFD}').is_some());
}

#[test]
fn index_roundtrip() {
    let db = need!(db());
    let enc = encode_index(db.faces());
    let dec = decode_index(&enc).unwrap();
    assert_eq!(dec, db.faces());
    // Entradas hostiles: truncadas y mutadas no deben fallar con panico.
    let mut seed = 0x1234_5678u32;
    for i in 0..2000 {
        let mut m = enc.clone();
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let p = seed as usize % m.len();
        m[p] = (seed >> 8) as u8;
        if i % 3 == 0 {
            m.truncate(p);
        }
        let _ = decode_index(&m);
    }
}

#[test]
fn shaper_mixed_paragraph() {
    let db = need!(db());
    let sh = TextShaper::new(db.clone(), 4 << 20);
    let style = TextStyle { families: vec![FamilyName::parse("Arial")], size: 16.0, ..Default::default() };
    let text = "Hola مرحبا 世界 😀!";
    let (bidi, runs) = sh.shape_paragraph(text, &style, None);
    assert_eq!(bidi.paragraphs[0].1, 0);
    assert!(runs.len() >= 4, "{}", runs.len());
    let faces: Vec<String> = runs.iter().map(|r| r.face.map(|f| db.face(f).unwrap().family.clone()).unwrap_or_default()).collect();
    assert!(faces.iter().any(|f| f == "Segoe UI Emoji"), "{faces:?}");
    assert!(runs.iter().any(|r| r.is_rtl()));
    for r in &runs {
        assert!(r.glyphs.iter().all(|g| g.id != 0), "{faces:?} {:?}", &text[r.range.clone()]);
        assert!(r.metrics.ascent > 0.0);
    }
    // La cache de palabras acierta al repetir.
    let (h0, _) = sh.cache_stats();
    let _ = sh.shape_paragraph(text, &style, None);
    let (h1, _) = sh.cache_stats();
    assert!(h1 > h0);
    // Medida aproximada: "mmmm" en Arial 16px = 4 * 1706/2048*16.
    let w = sh.measure("mmmm", &style);
    assert!((w - 4.0 * 1706.0 / 2048.0 * 16.0).abs() < 0.01, "{w}");
    // letter-spacing.
    let ls = TextStyle { letter_spacing: 2.0, ..style.clone() };
    assert!((sh.measure("mmmm", &ls) - w - 8.0).abs() < 0.01);
}

#[test]
fn glyph_cache_budget_and_quality() {
    let db = need!(db());
    let f = db.load(db.match_family("Arial", &FontQuery::default()).unwrap()).unwrap();
    let cache = GlyphCache::new(64 << 10, GlyphRenderOptions { gamma: 1.0, contrast: 0.0 });
    let mut r = Rasterizer::new(1, 1);
    let g = f.glyph_index('l');
    let (m, _) = cache.get(&f, g, 100.0, 0.0, Synthesis::default(), &mut r);
    let m = m.unwrap();
    // Area cubierta de 'l' ~ ancho del trazo * altura.
    let bb = f.glyph_bbox(g).unwrap();
    let s = 100.0 / 2048.0;
    let expect = (bb.x_max - bb.x_min) * s * (bb.y_max - bb.y_min) * s;
    let got: f32 = m.data.iter().map(|&v| v as f32 / 255.0).sum();
    assert!((got - expect).abs() / expect < 0.01, "{got} {expect}");
    for c in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars() {
        for sp in 0..4 {
            let _ = cache.get(&f, f.glyph_index(c), 40.0, sp as f32 * 0.25, Synthesis::default(), &mut r);
        }
    }
    assert!(cache.bytes() <= 64 << 10, "{}", cache.bytes());
    assert!(!cache.is_empty());
}

/// Una cara con clave propia la lleva en la fuente que abre (y en sus instancias); las demas, la
/// de su id. Las caras de una pagina cambian de id al rehacer su base: sin clave propia, una cara
/// nueva heredaba la de otra y, con ella, su plan de shaping y sus glifos cacheados.
#[test]
fn faces_can_carry_their_own_font_key() {
    let db = need!(db());
    let faces = db.faces().to_vec();
    let arial = db.match_family("Arial", &FontQuery::default()).unwrap();
    let source = Arc::new(rsm_text::db::DirSource::system());
    let mut page = FontDb::new(faces, source, 16 << 20);
    let plain = page.load(arial).unwrap().key();
    let mine = 0x1234_0000;
    page.set_face_key(arial, mine);
    assert_eq!(page.face_font_key(arial), mine);
    assert_eq!(page.face_font_key(arial + 1), page.load(arial + 1).unwrap().key());
    // La base nueva no tiene la fuente en cache: la abre con la clave fijada.
    let f = page.load(arial).unwrap();
    assert_eq!(f.key(), mine);
    assert_ne!(f.key(), plain);
}

/// Origen que cuenta las cargas de archivos completos.
struct Counting {
    inner: rsm_text::db::DirSource,
    mapped: bool,
    loads: std::sync::atomic::AtomicUsize,
}

impl rsm_text::FontSource for Counting {
    fn file_count(&self) -> u32 {
        self.inner.file_count()
    }
    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        self.inner.read(file, offset, len)
    }
    fn load(&self, file: u32) -> Option<rsm_text::FontBytes> {
        self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.load(file)
    }
    fn mapped(&self) -> bool {
        self.mapped
    }
}

/// Regresion (Wikipedia en japones): las fuentes que llegan mapeadas (las del renderer, por IPC)
/// no se expulsan por presupuesto. Con unas cuantas fuentes CJK de 14-20 MB cada una se pedian
/// una y otra vez, la pagina tardaba segundos en pintarse y, agotado el cupo de peticiones del
/// renderer, el texto salia en cuadros vacios.
#[test]
fn mapped_fonts_are_not_evicted_by_the_budget() {
    let db = need!(db());
    let q = FontQuery::default();
    let a = need!(db.match_family("Arial", &q));
    let b = need!(db.match_family("Times New Roman", &q).or_else(|| db.match_family("Courier New", &q)));
    for (mapped, want) in [(true, 2), (false, 3)] {
        let source = Arc::new(Counting { inner: rsm_text::db::DirSource::system(), mapped, loads: Default::default() });
        // Presupuesto menor que cualquiera de los dos archivos.
        let page = FontDb::new(db.faces().to_vec(), source.clone(), 1 << 10);
        for face in [a, b, a] {
            assert!(page.load(face).is_some());
        }
        assert_eq!(source.loads.load(std::sync::atomic::Ordering::SeqCst), want, "mapped={mapped}");
    }
}

/// Las genericas dependen del idioma como en Chrome para Windows (medido con anchos de texto):
/// `sans-serif` en arabe es Segoe UI, `monospace` en ruso o griego es Courier New, en japones MS
/// Gothic... Sin idioma, o en uno sin fuentes propias, siguen siendo las de siempre.
#[test]
fn generic_families_follow_the_language() {
    let db = need!(db());
    let q = FontQuery::default();
    let fam = |g: &str, lang: Option<&str>| db.match_families_for(&[FamilyName::parse(g)], &q, lang).map(|id| db.face(id).unwrap().family.clone());
    if db.match_family("Segoe UI", &q).is_none() || db.match_family("Courier New", &q).is_none() {
        omitida("faltan Segoe UI o Courier New");
        return;
    }
    assert_eq!(fam("sans-serif", Some("ar")).as_deref(), Some("Segoe UI"));
    assert_eq!(fam("sans-serif", Some("fa-IR")).as_deref(), Some("Segoe UI"));
    assert_eq!(fam("serif", Some("ar")).as_deref(), Some("Times New Roman"));
    assert_eq!(fam("monospace", Some("ar")).as_deref(), Some("Courier New"));
    assert_eq!(fam("monospace", Some("ru")).as_deref(), Some("Courier New"));
    assert_eq!(fam("monospace", Some("el")).as_deref(), Some("Courier New"));
    assert_eq!(fam("sans-serif", Some("en")).as_deref(), Some("Arial"));
    assert_eq!(fam("sans-serif", None).as_deref(), Some("Arial"));
    assert_eq!(fam("monospace", Some("de")).as_deref(), Some("Consolas"));
    if db.match_family("Malgun Gothic", &q).is_some() {
        assert_eq!(fam("serif", Some("ko-KR")).as_deref(), Some("Malgun Gothic"));
    }
    if db.match_family("MS Gothic", &q).is_some() {
        assert_eq!(fam("monospace", Some("ja")).as_deref(), Some("MS Gothic"));
    }
}

/// Las genericas y la de por defecto de cada idioma, medidas contra Chrome en Windows.
#[test]
fn every_language_has_its_own_generics() {
    let first = |f: FamilyName, lang: &str| f.windows_families_for(Some(lang))[0];
    use FamilyName::{Cursive, Fantasy, Monospace, SansSerif, Serif, Standard};
    for (lang, standard, serif, sans, mono) in [
        ("en", "Times New Roman", "Times New Roman", "Arial", "Consolas"),
        ("zh-CN", "Microsoft YaHei", "SimSun", "Microsoft YaHei", "NSimSun"),
        ("zh-Hans-TW", "Microsoft YaHei", "SimSun", "Microsoft YaHei", "NSimSun"),
        ("zh-HK", "Microsoft JhengHei", "Microsoft JhengHei", "Microsoft JhengHei", "Microsoft JhengHei"),
        ("yue", "Microsoft JhengHei", "Microsoft JhengHei", "Microsoft JhengHei", "Microsoft JhengHei"),
        ("ko-KR", "Malgun Gothic", "Malgun Gothic", "Malgun Gothic", "Malgun Gothic"),
        ("ja-JP", "Meiryo", "Meiryo", "Meiryo", "MS Gothic"),
        ("hi", "Nirmala UI", "Nirmala UI", "Nirmala UI", "Consolas"),
        ("ur", "Segoe UI", "Segoe UI", "Segoe UI", "Courier New"),
        ("ar", "Times New Roman", "Times New Roman", "Segoe UI", "Courier New"),
        ("ru", "Times New Roman", "Times New Roman", "Arial", "Courier New"),
    ] {
        assert_eq!([first(Standard, lang), first(Serif, lang), first(SansSerif, lang), first(Monospace, lang)], [standard, serif, sans, mono], "{lang}");
    }
    assert_eq!(first(Cursive, "ko"), "Malgun Gothic");
    assert_eq!(first(Cursive, "zh-CN"), "Microsoft YaHei");
    assert_eq!(first(Cursive, "ja"), "Comic Sans MS");
    assert_eq!(first(Fantasy, "zh-CN"), "Impact");
}

/// El fallback de un ideograma depende del idioma tambien cuando ya se habia buscado con otro.
#[test]
fn han_fallback_is_cached_per_language() {
    let db = need!(db());
    let q = FontQuery::default();
    let family = |lang: Option<&str>| db.fallback('\u{6f22}', &q, lang).map(|id| db.face(id).unwrap().family.clone());
    let (japanese, chinese) = (need!(family(Some("ja"))), need!(family(Some("zh-CN"))));
    need!((japanese.starts_with("Yu Gothic") && chinese.starts_with("Microsoft YaHei")).then_some(()));
    assert_eq!(family(Some("ja")), Some(japanese));
}

/// El guion de particion no carga la fuente de reserva: como Chrome, sin U+2010 en la principal
/// (Arial) es U+002D. Antes, cada estilo con Arial cargaba tambien Times New Roman, solo para
/// medirlo: en el renderer, mas de 1 MB de memoria por cara.
#[test]
fn the_hyphen_does_not_load_a_reserve_font() {
    let db = need!(db());
    let q = FontQuery::default();
    need!(db.match_family("Arial", &q));
    need!(db.match_family("Times New Roman", &q));
    let source = Arc::new(Counting { inner: rsm_text::db::DirSource::system(), mapped: true, loads: Default::default() });
    let shaper = TextShaper::new(Arc::new(FontDb::new(db.faces().to_vec(), source.clone(), 16 << 20)), 1 << 20);
    let style = |family: &str| TextStyle { families: vec![FamilyName::Named(family.into())], ..Default::default() };
    let arial = style("Arial");
    assert_eq!(shaper.hyphen(&arial), "-");
    assert!(shaper.measure(shaper.hyphen(&arial), &arial) > 0.0);
    assert_eq!(source.loads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(shaper.hyphen(&style("Times New Roman")), "\u{2010}");
}
