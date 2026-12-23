//! API para layout: itemizacion (bidi, escritura, fuente con fallback por grafema),
//! shaping con cache por palabra y metricas.

use crate::db::{FamilyName, FontDb, FontQuery, is_emoji_presentation};
use crate::font::{Font, Tag};
use crate::glyph::Synthesis;
use crate::shape::{self, ShapeParams, ShapedGlyph};
use crate::unicode::bidi::BidiInfo;
use crate::unicode::segment::grapheme_boundaries;
use crate::unicode::{self, Script};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// Longitud maxima de texto que se da forma de una vez (el resto se trunca).
pub const MAX_TEXT: usize = 1 << 22;
/// Longitud maxima de una palabra cacheada.
const MAX_CACHED_WORD: usize = 128;

/// Estilo de un tramo de texto.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub families: Vec<FamilyName>,
    /// Tamano en pixeles CSS.
    pub size: f32,
    pub query: FontQuery,
    /// Rasgos OpenType (font-feature-settings, font-variant-*).
    pub features: Vec<(Tag, u32)>,
    /// Ejes de variacion explicitos (font-variation-settings).
    pub variations: Vec<(Tag, f32)>,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// Idioma BCP 47.
    pub lang: Option<String>,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            families: vec![FamilyName::Serif],
            size: 16.0,
            query: FontQuery::default(),
            features: Vec::new(),
            variations: Vec::new(),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            lang: None,
        }
    }
}

/// Metricas verticales en pixeles.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_position: f32,
    pub underline_thickness: f32,
    pub strikeout_position: f32,
    pub strikeout_thickness: f32,
}

impl VMetrics {
    pub fn from_font(font: &Font, size: f32) -> VMetrics {
        let m = font.metrics();
        let s = size / m.units_per_em as f32;
        VMetrics {
            ascent: m.ascent * s,
            descent: m.descent * s,
            line_gap: m.line_gap * s,
            x_height: m.x_height * s,
            cap_height: m.cap_height * s,
            underline_position: -m.underline_position * s,
            underline_thickness: m.underline_thickness * s,
            strikeout_position: m.strikeout_position * s,
            strikeout_thickness: m.strikeout_thickness * s,
        }
    }
    /// Altura de linea "normal" (ascent + descent + line_gap redondeados como Chrome).
    pub fn normal_line_height(&self) -> f32 {
        self.ascent.round() + self.descent.round() + self.line_gap.round()
    }
}

/// Tramo con forma: una fuente, una direccion, una escritura.
#[derive(Debug, Clone)]
pub struct ShapedRun {
    pub font: Font,
    pub face: Option<u32>,
    pub synthesis: Synthesis,
    pub size: f32,
    /// Nivel bidi (impar = RTL).
    pub level: u8,
    pub script: Script,
    /// Rango de bytes del texto.
    pub range: Range<usize>,
    /// Glifos en orden visual.
    pub glyphs: Vec<ShapedGlyph>,
    pub width: f32,
    pub metrics: VMetrics,
}

impl ShapedRun {
    pub fn is_rtl(&self) -> bool {
        self.level % 2 == 1
    }
    /// Memoria aproximada.
    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.glyphs.len() * std::mem::size_of::<ShapedGlyph>()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct WordKey {
    text: String,
    font: u64,
    size: u32,
    rtl: bool,
    script: u8,
    lang: Option<Tag>,
    features: u64,
}

struct CacheEntry {
    glyphs: Arc<[ShapedGlyph]>,
    used: u64,
}

struct ShapeCache {
    map: HashMap<WordKey, CacheEntry>,
    bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
}

/// Motor de texto: base de fuentes + caches.
pub struct TextShaper {
    pub db: Arc<FontDb>,
    cache: Mutex<ShapeCache>,
    budget: usize,
    fonts: Mutex<HashMap<InstanceKey, (Font, Synthesis)>>,
}

/// (cara, estilo, variaciones).
type InstanceKey = (u32, u32, u64);

fn features_hash(f: &[(Tag, u32)]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for (t, v) in f {
        h = (h ^ t.as_u32() as u64).wrapping_mul(0x100_0000_01b3);
        h = (h ^ *v as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Resuelve escrituras Common/Inherited con el contexto (anterior o siguiente).
pub fn script_runs(text: &str) -> Vec<(Range<usize>, Script)> {
    let mut runs: Vec<(Range<usize>, Script)> = Vec::new();
    let mut cur = Script::COMMON;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let s = unicode::script(c as u32);
        if s.is_neutral() {
            continue;
        }
        if cur.is_neutral() {
            cur = s;
            continue;
        }
        if s != cur && !(is_cjk(s) && is_cjk(cur)) {
            runs.push((start..i, cur));
            start = i;
            cur = s;
        }
    }
    runs.push((start..text.len(), cur));
    // Los neutros iniciales toman la escritura siguiente; el resultado ya lo cumple
    // porque el primer tramo arranca en 0 con la primera escritura fuerte.
    runs.retain(|r| !r.0.is_empty() || text.is_empty());
    runs
}

fn is_cjk(s: Script) -> bool {
    s == Script::HAN || s == Script::HIRAGANA || s == Script::KATAKANA
}

impl TextShaper {
    pub fn new(db: Arc<FontDb>, cache_budget_bytes: usize) -> TextShaper {
        TextShaper {
            db,
            cache: Mutex::new(ShapeCache { map: HashMap::new(), bytes: 0, clock: 0, hits: 0, misses: 0 }),
            budget: cache_budget_bytes,
            fonts: Mutex::new(HashMap::new()),
        }
    }

    /// Bytes usados por la cache de shaping.
    pub fn cache_bytes(&self) -> usize {
        self.cache.lock().map(|c| c.bytes).unwrap_or(0)
    }
    /// (aciertos, fallos) de la cache de palabras.
    pub fn cache_stats(&self) -> (u64, u64) {
        self.cache.lock().map(|c| (c.hits, c.misses)).unwrap_or((0, 0))
    }

    fn instance(&self, face: u32, style: &TextStyle) -> Option<(Font, Synthesis)> {
        let key = (
            face,
            (style.query.weight as u32) << 16 | (style.query.stretch as u32) << 2 | style.query.style as u32,
            features_hash(&style.variations.iter().map(|(t, v)| (*t, v.to_bits())).collect::<Vec<_>>()),
        );
        if let Some(f) = self.fonts.lock().ok().and_then(|m| m.get(&key).cloned()) {
            return Some(f);
        }
        let (mut f, s) = self.db.instance(face, &style.query)?;
        if !style.variations.is_empty() && f.is_variable() {
            let mut vals: Vec<(Tag, f32)> = f.axes().iter().filter_map(|a| f.axis_value(a.tag).map(|v| (a.tag, v))).collect();
            // Una familia que fija su tamano optico no lo cambia por el de la letra
            // (`font-optical-sizing: auto`), como en Chrome.
            let pinned = self.db.face(face).and_then(|i| i.system.as_ref()?.opsz).is_some();
            vals.extend(style.variations.iter().filter(|(t, v)| !(pinned && *t == Tag(*b"opsz") && *v == style.size)));
            f = f.with_variations(&vals);
        }
        if let Ok(mut m) = self.fonts.lock() {
            if m.len() > 512 {
                m.clear();
            }
            m.insert(key, (f.clone(), s));
        }
        Some((f, s))
    }

    /// Cara principal para un estilo (primera familia disponible o la de defecto).
    pub fn primary_face(&self, style: &TextStyle) -> Option<u32> {
        self.db.match_families_for(&style.families, &style.query, style.lang.as_deref()).or_else(|| self.default_face(style))
    }

    /// El guion de particion, como Chrome: U+2010 si la fuente principal lo tiene y, si no,
    /// U+002D. Asi no se carga la de reserva solo para el (Arial no tiene U+2010).
    pub fn hyphen(&self, style: &TextStyle) -> &'static str {
        let face = self.primary_face(style).and_then(|f| self.db.load(f));
        if face.is_some_and(|f| !f.has_char('\u{2010}')) { "-" } else { "\u{2010}" }
    }

    /// La cara de cuando no esta ninguna de las familias pedidas: la de por defecto del idioma.
    fn default_face(&self, style: &TextStyle) -> Option<u32> {
        let standard = self.db.match_families_for(&[FamilyName::Standard], &style.query, style.lang.as_deref());
        standard.or_else(|| self.db.default_face(&style.query))
    }

    /// Metricas de la fuente principal.
    pub fn metrics(&self, style: &TextStyle) -> VMetrics {
        match self.primary_face(style).and_then(|f| self.instance(f, style)) {
            Some((f, _)) => VMetrics::from_font(&f, style.size),
            None => VMetrics { ascent: style.size * 0.8, descent: style.size * 0.2, ..Default::default() },
        }
    }

    /// Lista de caras candidatas del estilo (sin fallback).
    fn chain(&self, style: &TextStyle) -> Vec<u32> {
        let mut v = Vec::new();
        for f in &style.families {
            let names: Vec<String> = match f {
                FamilyName::Named(n) => vec![n.clone()],
                g => g.windows_families_for(style.lang.as_deref()).iter().map(|s| s.to_string()).collect(),
            };
            for n in names {
                if let Some(id) = self.db.match_family(&n, &style.query)
                    && !v.contains(&id)
                {
                    v.push(id);
                }
            }
        }
        if let Some(d) = self.default_face(style)
            && !v.contains(&d)
        {
            v.push(d);
        }
        v
    }

    /// Da forma a un parrafo completo calculando bidi. Devuelve los tramos en orden logico.
    pub fn shape_paragraph(&self, text: &str, style: &TextStyle, base_level: Option<u8>) -> (BidiInfo, Vec<ShapedRun>) {
        let text = truncate(text, MAX_TEXT);
        let bidi = BidiInfo::new(text, base_level);
        let mut runs = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let l = bidi.levels[i];
            let mut j = i + 1;
            while j < text.len() && bidi.levels[j] == l {
                j += 1;
            }
            runs.extend(self.shape_range(text, i..j, style, l));
            i = j;
        }
        (bidi, runs)
    }

    /// Da forma a `text[range]` con un nivel bidi fijo. Los clusters son relativos a `text`.
    pub fn shape_range(&self, text: &str, range: Range<usize>, style: &TextStyle, level: u8) -> Vec<ShapedRun> {
        let mut out = Vec::new();
        let Some(seg) = text.get(range.clone()) else { return out };
        if seg.is_empty() {
            return out;
        }
        let chain = self.chain(style);
        // Caras ya abiertas para elegir la de cada grafema: abrirlas cuesta mas que mirar su `cmap`.
        let mut loaded: Vec<(u32, Option<Font>)> = Vec::new();
        let rtl = level % 2 == 1;
        for (sr, script) in script_runs(seg) {
            let abs = range.start + sr.start..range.start + sr.end;
            // Itemizacion por fuente: por grafema, primera cara que cubre todos sus caracteres.
            let sub = &text[abs.clone()];
            let gb = grapheme_boundaries(sub);
            let mut items: Vec<(Range<usize>, Option<u32>)> = Vec::new();
            for w in gb.windows(2) {
                let g = &sub[w[0]..w[1]];
                let face = self.pick_face(g, &chain, style, &mut loaded);
                let r = abs.start + w[0]..abs.start + w[1];
                match items.last_mut() {
                    Some(last) if last.1 == face && last.0.end == r.start => last.0.end = r.end,
                    _ => items.push((r, face)),
                }
            }
            for (r, face) in items {
                let fi = face.and_then(|f| self.instance(f, style));
                let Some((font, synth)) = fi.or_else(|| chain.first().and_then(|&f| self.instance(f, style))) else { continue };
                let glyphs = self.shape_item(&font, text, r.clone(), style, rtl, script);
                let width = glyphs.iter().map(|g| g.x_advance).sum();
                out.push(ShapedRun {
                    metrics: VMetrics::from_font(&font, style.size),
                    font,
                    face,
                    synthesis: synth,
                    size: style.size,
                    level,
                    script,
                    range: r,
                    glyphs,
                    width,
                });
            }
        }
        out
    }

    /// Primera cara que cubre el grafema `g`. `loaded` guarda las caras ya abiertas.
    fn pick_face(&self, g: &str, chain: &[u32], style: &TextStyle, loaded: &mut Vec<(u32, Option<Font>)>) -> Option<u32> {
        let relevant = || g.chars().filter(|&c| !unicode::is_default_ignorable(c as u32) && !matches!(c as u32, 0xFE0E | 0xFE0F) && !c.is_control());
        let first = relevant().next();
        let wants_emoji = g.contains('\u{FE0F}') || (is_emoji_presentation(first.unwrap_or(' ') as u32) && !g.contains('\u{FE0E}'));
        let mut covers = |id: u32| -> bool {
            let at = match loaded.iter().position(|l| l.0 == id) {
                Some(i) => i,
                None => {
                    loaded.push((id, self.db.load(id)));
                    loaded.len() - 1
                }
            };
            loaded[at].1.as_ref().is_some_and(|f| relevant().all(|c| f.has_char(c)))
        };
        if wants_emoji
            && let Some(id) = self.db.match_family("Segoe UI Emoji", &style.query)
            && covers(id)
        {
            return Some(id);
        }
        for &id in chain {
            if covers(id) {
                return Some(id);
            }
        }
        let Some(first) = first else { return chain.first().copied() };
        let lang = style.lang.as_deref();
        if let Some(id) = self.db.fallback(first, &style.query, lang)
            && covers(id)
        {
            return Some(id);
        }
        // Al menos el caracter base.
        self.db.fallback(first, &style.query, lang).or(chain.first().copied())
    }

    /// Da forma a un item (una fuente) usando la cache de palabras.
    fn shape_item(&self, font: &Font, text: &str, r: Range<usize>, style: &TextStyle, rtl: bool, script: Script) -> Vec<ShapedGlyph> {
        let lang = style.lang.as_deref().and_then(shape::ot_language);
        let fh = features_hash(&style.features);
        let s = &text[r.clone()];
        // Palabras: hasta e incluido cada espacio.
        let mut words: Vec<Range<usize>> = Vec::new();
        let mut st = 0;
        for (i, c) in s.char_indices() {
            if c == ' ' || c == '\u{3000}' {
                words.push(st..i + c.len_utf8());
                st = i + c.len_utf8();
            }
        }
        if st < s.len() {
            words.push(st..s.len());
        }
        let mut out: Vec<ShapedGlyph> = Vec::with_capacity(s.len());
        let params = ShapeParams { size: style.size, rtl, script, lang, features: &style.features };
        // De derecha a izquierda, las palabras van en orden inverso.
        for i in 0..words.len() {
            let w = &words[if rtl { words.len() - 1 - i } else { i }];
            let wt = &s[w.clone()];
            let base = (r.start + w.start) as u32;
            if wt.len() <= MAX_CACHED_WORD {
                let key = WordKey { text: wt.to_string(), font: font.key(), size: style.size.to_bits(), rtl, script: script.0, lang, features: fh };
                let hit = {
                    let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    c.clock += 1;
                    let clock = c.clock;
                    let r = c.map.get_mut(&key).map(|e| {
                        e.used = clock;
                        e.glyphs.clone()
                    });
                    if r.is_some() {
                        c.hits += 1;
                    } else {
                        c.misses += 1;
                    }
                    r
                };
                let g = match hit {
                    Some(g) => g,
                    None => {
                        let g: Arc<[ShapedGlyph]> = shape::shape(font, wt, 0, &params).into();
                        self.insert(key, g.clone());
                        g
                    }
                };
                out.extend(g.iter().map(|x| ShapedGlyph { cluster: x.cluster + base, ..*x }));
            } else {
                out.extend(shape::shape(font, wt, base, &params));
            }
        }
        apply_spacing(&mut out, text, style);
        out
    }

    fn insert(&self, key: WordKey, g: Arc<[ShapedGlyph]>) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let sz = key.text.len() + g.len() * std::mem::size_of::<ShapedGlyph>() + 96;
        c.bytes += sz;
        c.clock += 1;
        let clock = c.clock;
        if let Some(old) = c.map.insert(key, CacheEntry { glyphs: g, used: clock }) {
            c.bytes -= old.glyphs.len() * std::mem::size_of::<ShapedGlyph>() + 96;
        }
        if c.bytes > self.budget {
            let target = self.budget * 3 / 4;
            let mut v: Vec<(u64, WordKey)> = c.map.iter().map(|(k, e)| (e.used, k.clone())).collect();
            v.sort_unstable_by_key(|x| x.0);
            for (_, k) in v {
                if c.bytes <= target {
                    break;
                }
                if let Some(e) = c.map.remove(&k) {
                    c.bytes -= k.text.len() + e.glyphs.len() * std::mem::size_of::<ShapedGlyph>() + 96;
                }
            }
        }
    }

    /// Anchura de un texto en una linea (sin saltos).
    pub fn measure(&self, text: &str, style: &TextStyle) -> f32 {
        let (_, runs) = self.shape_paragraph(text, style, None);
        runs.iter().map(|r| r.width).sum()
    }
}

/// Aplica letter-spacing (tras cada grafema) y word-spacing (a los espacios).
fn apply_spacing(glyphs: &mut [ShapedGlyph], text: &str, style: &TextStyle) {
    if style.letter_spacing == 0.0 && style.word_spacing == 0.0 {
        return;
    }
    let n = glyphs.len();
    for i in 0..n {
        let c = glyphs[i].cluster;
        // Ultimo glifo del cluster (en orden visual el cluster puede ir en cualquier sentido).
        let last_of_cluster = i + 1 >= n || glyphs[i + 1].cluster != c;
        if last_of_cluster {
            glyphs[i].x_advance += style.letter_spacing;
            if text.get(c as usize..).is_some_and(|s| s.starts_with(' ') || s.starts_with('\u{A0}')) {
                glyphs[i].x_advance += style.word_spacing;
            }
        }
    }
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut n = max;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}
