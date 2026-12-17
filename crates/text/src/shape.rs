//! Shaping de un tramo homogeneo (una fuente, una escritura, una direccion): cmap,
//! normalizacion de marcas, union arabe, GSUB, GPOS (o kern clasico) y posicionamiento
//! de marcas de respaldo.

use crate::font::layout::{self, Buffer, CLASS_BASE, CLASS_MARK, Ctx, FeatureRequest, Gdef, GlyphInfo, GlyphPos, PlannedLookup};
use crate::font::reader::off16;
use crate::font::{Font, Tag, gpos, gsub, kern};
use crate::unicode::{self, Script, gc, jt};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Lo que se decide una vez por fuente, escritura, idioma y direccion: que consultas de GSUB y
/// GPOS se aplican y si la fuente trae `kern` y `mark` para esa escritura. Leerlo de las tablas
/// en cada palabra costaba tanto como darle forma.
struct Plan {
    gsub: Vec<PlannedLookup>,
    gpos: Vec<PlannedLookup>,
    has_kern: bool,
    has_mark: bool,
}

/// Planes guardados por hilo, como mucho estos.
const MAX_PLANS: usize = 256;

/// Fuente, escritura, idioma y direccion.
type PlanKey = (u64, Script, Option<Tag>, bool);

thread_local! {
    static PLANS: RefCell<HashMap<PlanKey, Rc<Plan>>> = RefCell::new(HashMap::new());
}

fn make_plan(font: &Font, params: &ShapeParams, joining: bool) -> Plan {
    let feats = plan_features(params, joining);
    let mut scripts = params.script.ot_tags();
    if params.script.is_neutral() {
        scripts = vec![Tag(*b"DFLT")];
    }
    let coords = font.coords();
    let mut plan = Plan { gsub: Vec::new(), gpos: Vec::new(), has_kern: false, has_mark: false };
    if let Some(d) = font.table(Tag(*b"GSUB")) {
        let gs: Vec<FeatureRequest> = feats.iter().copied().filter(|f| f.stage < 20).collect();
        plan.gsub = layout::collect_lookups(d, coords, &scripts, params.lang, &gs);
    }
    if let Some(d) = font.table(Tag(*b"GPOS")) {
        let gp: Vec<FeatureRequest> = feats.iter().copied().filter(|f| f.stage >= 20).collect();
        plan.gpos = layout::collect_lookups(d, coords, &scripts, params.lang, &gp);
        let has = |f: &[u8; 4]| {
            let one = [FeatureRequest { tag: Tag(*f), value: 1, mask: 1, stage: 0 }];
            !layout::collect_lookups(d, coords, &scripts, params.lang, &one).is_empty()
        };
        (plan.has_kern, plan.has_mark) = (has(b"kern"), has(b"mark"));
    }
    plan
}

/// Plan de `font` para `params`. Con rasgos del usuario no se guarda.
fn plan_for(font: &Font, params: &ShapeParams, joining: bool) -> Rc<Plan> {
    if !params.features.is_empty() {
        return Rc::new(make_plan(font, params, joining));
    }
    let key = (font.key(), params.script, params.lang, params.rtl);
    if let Some(p) = PLANS.with(|m| m.borrow().get(&key).cloned()) {
        return p;
    }
    let p = Rc::new(make_plan(font, params, joining));
    PLANS.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= MAX_PLANS {
            m.clear();
        }
        m.insert(key, p.clone());
    });
    p
}

/// Glifo posicionado en pixeles (y hacia abajo).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShapedGlyph {
    pub id: u16,
    /// Desplazamiento en bytes (en el texto original) del primer caracter del cluster.
    pub cluster: u32,
    pub x_advance: f32,
    pub y_advance: f32,
    pub x_offset: f32,
    pub y_offset: f32,
}

/// Parametros de shaping de un tramo.
#[derive(Debug, Clone)]
pub struct ShapeParams<'a> {
    pub size: f32,
    pub rtl: bool,
    pub script: Script,
    /// Etiqueta OpenType de idioma.
    pub lang: Option<Tag>,
    /// Rasgos del usuario (valor 0 desactiva).
    pub features: &'a [(Tag, u32)],
}

const ARABIC_FEATURES: [&[u8; 4]; 7] = [b"isol", b"fina", b"fin2", b"fin3", b"medi", b"med2", b"init"];

fn is_variation_selector(c: u32) -> bool {
    (0xFE00..=0xFE0F).contains(&c) || (0xE0100..=0xE01EF).contains(&c) || (0x180B..=0x180D).contains(&c)
}

/// Convierte BCP 47 a etiqueta de idioma OpenType (casos comunes).
pub fn ot_language(bcp47: &str) -> Option<Tag> {
    let l = bcp47.split(['-', '_']).next()?.to_ascii_lowercase();
    let t: &[u8; 4] = match l.as_str() {
        "en" => b"ENG ",
        "es" => b"ESP ",
        "fr" => b"FRA ",
        "de" => b"DEU ",
        "it" => b"ITA ",
        "pt" => b"PTG ",
        "nl" => b"NLD ",
        "ru" => b"RUS ",
        "uk" => b"UKR ",
        "bg" => b"BGR ",
        "sr" => b"SRB ",
        "mk" => b"MKD ",
        "pl" => b"PLK ",
        "cs" => b"CSY ",
        "sk" => b"SKY ",
        "ro" => b"ROM ",
        "tr" => b"TRK ",
        "az" => b"AZE ",
        "el" => b"ELL ",
        "ar" => b"ARA ",
        "fa" => b"FAR ",
        "ur" => b"URD ",
        "he" | "iw" => b"IWR ",
        "yi" => b"JII ",
        "ja" => b"JAN ",
        "ko" => b"KOR ",
        "zh" => {
            let up = bcp47.to_ascii_lowercase();
            if up.contains("tw") || up.contains("hant") {
                b"ZHT "
            } else if up.contains("hk") {
                b"ZHH "
            } else {
                b"ZHS "
            }
        }
        "vi" => b"VIT ",
        "th" => b"THA ",
        "hi" => b"HIN ",
        "ca" => b"CAT ",
        "eu" => b"EUQ ",
        "gl" => b"GAL ",
        "nb" | "no" => b"NOR ",
        "sv" => b"SVE ",
        "da" => b"DAN ",
        "fi" => b"FIN ",
        "hu" => b"HUN ",
        "lt" => b"LTH ",
        "lv" => b"LVI ",
        "et" => b"ETI ",
        "is" => b"ISL ",
        "ga" => b"IRI ",
        "mn" => b"MNG ",
        "kk" => b"KAZ ",
        "ky" => b"KIR ",
        "tt" => b"TAT ",
        "ba" => b"BSH ",
        "cv" => b"CHU ",
        "sq" => b"SQI ",
        "hr" => b"HRV ",
        "bs" => b"BOS ",
        "sl" => b"SLV ",
        "ps" => b"PAS ",
        "sd" => b"SND ",
        "ku" => b"KUR ",
        "syr" => b"SYR ",
        _ => return None,
    };
    Some(Tag(*t))
}

/// Construye la lista de rasgos con sus mascaras y fases.
fn plan_features(params: &ShapeParams, joining: bool) -> Vec<FeatureRequest> {
    let mut v: Vec<FeatureRequest> = Vec::new();
    let g = |tag: &[u8; 4], stage: u16| FeatureRequest { tag: Tag(*tag), value: 1, mask: 1, stage };
    v.push(g(b"rvrn", 0));
    if params.rtl {
        v.push(g(b"rtla", 0));
        v.push(g(b"rtlm", 0));
    } else {
        v.push(g(b"ltra", 0));
        v.push(g(b"ltrm", 0));
    }
    v.push(g(b"ccmp", 1));
    v.push(g(b"locl", 1));
    if joining {
        v.push(g(b"stch", 1));
        for (k, t) in ARABIC_FEATURES.iter().enumerate() {
            v.push(FeatureRequest { tag: Tag(**t), value: 1, mask: 1 << (k + 1), stage: 2 + k as u16 });
        }
        v.push(g(b"rlig", 10));
        v.push(g(b"calt", 11));
        v.push(g(b"rclt", 12));
        v.push(g(b"liga", 12));
        v.push(g(b"clig", 12));
        v.push(g(b"mset", 13));
    } else {
        v.push(g(b"rlig", 10));
        v.push(g(b"rclt", 10));
        v.push(g(b"calt", 10));
        v.push(g(b"clig", 10));
        v.push(g(b"liga", 10));
    }
    // GPOS (fase 20+).
    for t in [b"abvm", b"blwm", b"curs", b"dist", b"kern", b"mark", b"mkmk"] {
        v.push(g(t, 20));
    }
    for &(tag, value) in params.features {
        v.retain(|f| f.tag != tag || f.mask != 1);
        if value != 0 {
            let is_gpos = matches!(&tag.0, b"kern" | b"mark" | b"mkmk" | b"curs" | b"dist" | b"abvm" | b"blwm" | b"palt" | b"halt" | b"vkrn");
            v.push(FeatureRequest { tag, value, mask: 1, stage: if is_gpos { 20 } else { 10 } });
        }
    }
    v
}

/// Asigna mascaras de forma arabe (isol/fina/medi/init) segun Joining_Type.
fn arabic_joining(info: &mut [GlyphInfo]) {
    let n = info.len();
    let jts: Vec<u8> = info.iter().map(|g| if g.codepoint == 0x200D { jt::C } else { unicode::joining_type(g.codepoint) }).collect();
    let mut prev: Option<usize> = None;
    let mut joins_prev = vec![false; n];
    for i in 0..n {
        let t = jts[i];
        if t == jt::T {
            continue;
        }
        if let Some(p) = prev {
            let pf = matches!(jts[p], jt::D | jt::L | jt::C);
            let cb = matches!(t, jt::D | jt::R | jt::C);
            joins_prev[i] = pf && cb;
        }
        prev = Some(i);
    }
    // Siguiente no transparente para saber si el siguiente se une a este.
    let mut next_joins = vec![false; n];
    let mut last: Option<usize> = None;
    for i in (0..n).rev() {
        if jts[i] == jt::T {
            continue;
        }
        if let Some(l) = last {
            next_joins[i] = joins_prev[l];
        }
        last = Some(i);
    }
    for i in 0..n {
        let t = jts[i];
        if !matches!(t, jt::D | jt::R | jt::L) {
            continue;
        }
        let form = match (joins_prev[i], next_joins[i]) {
            (true, true) => 4,  // medi
            (true, false) => 1, // fina
            (false, true) => 6, // init
            _ => 0,             // isol
        };
        info[i].mask |= 1 << (form + 1);
    }
}

/// Reordena marcas consecutivas por clase combinatoria (orden canonico estable).
fn normalize_marks(info: &mut [GlyphInfo]) {
    let n = info.len();
    let mut i = 0;
    while i < n {
        if info[i].ccc == 0 {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && info[i].ccc != 0 {
            i += 1;
        }
        if i - s > 1 && i - s < 64 {
            info[s..i].sort_by_key(|g| g.ccc);
        }
    }
}

/// Da forma a `text` (un tramo ya itemizado). `base` se suma a los clusters.
pub fn shape(font: &Font, text: &str, base: u32, params: &ShapeParams) -> Vec<ShapedGlyph> {
    let mut info: Vec<GlyphInfo> = Vec::with_capacity(text.len());
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < chars.len() {
        let (off, ch) = chars[k];
        let cp = ch as u32;
        let mut glyph = font.glyph_index(ch);
        if params.rtl
            && let Some(m) = unicode::mirror(cp).and_then(char::from_u32)
        {
            let mg = font.glyph_index(m);
            if mg != 0 {
                glyph = mg;
            }
        }
        // Selector de variacion: se consume y elige el glifo variante.
        if let Some(&(_, vs)) = chars.get(k + 1)
            && is_variation_selector(vs as u32)
        {
            if let Some(g) = font.glyph_variant(ch, vs) {
                glyph = g;
            }
            k += 1;
        }
        let gcv = unicode::general_category(cp);
        info.push(GlyphInfo {
            glyph,
            class: 0,
            mark_class: 0,
            mask: 1,
            cluster: base + off as u32,
            codepoint: cp,
            lig_id: 0,
            lig_comp: 0,
            lig_count: 0,
            gc: gcv,
            ccc: unicode::combining_class(cp),
            substituted: false,
        });
        k += 1;
    }
    normalize_marks(&mut info);
    let joining = params.script.uses_joining();
    if joining {
        arabic_joining(&mut info);
    }
    let gdef = Gdef::new(font);
    let has_classes = gdef.has_classes();
    for g in &mut info {
        if has_classes {
            g.class = gdef.glyph_class(g.glyph);
            g.mark_class = gdef.mark_attach_class(g.glyph);
        } else {
            g.class = if matches!(g.gc, gc::MN | gc::ME) { CLASS_MARK } else { CLASS_BASE };
        }
    }
    let mut buf = Buffer::new(info, params.rtl);
    let plan = plan_for(font, params, joining);
    let coords = font.coords();
    // GSUB.
    if let Some(d) = font.table(Tag(*b"GSUB"))
        && let Some(ll) = off16(d, 0, 8)
    {
        let ctx = Ctx { d, lookup_list: ll, gdef, coords };
        for l in &plan.gsub {
            gsub::apply_lookup(&ctx, &mut buf, l.index, l.mask, l.value);
        }
    }
    // Avances.
    buf.pos = buf.info.iter().map(|g| GlyphPos { x_advance: font.advance(g.glyph), ..Default::default() }).collect();
    let mut has_mark_feature = false;
    let mut has_kern_feature = false;
    if let Some(d) = font.table(Tag(*b"GPOS"))
        && let Some(ll) = off16(d, 0, 8)
    {
        // Si hay kern/mark en el script.
        (has_kern_feature, has_mark_feature) = (plan.has_kern, plan.has_mark);
        let ctx = Ctx { d, lookup_list: ll, gdef, coords };
        for l in &plan.gpos {
            gpos::apply_lookup(&ctx, &mut buf, l.index, l.mask);
        }
    }
    let kern_enabled = !params.features.iter().any(|&(t, v)| t == Tag(*b"kern") && v == 0);
    if !has_kern_feature
        && kern_enabled
        && let Some(kt) = font.table(Tag(*b"kern"))
    {
        let n = buf.len();
        let mut i = 0;
        while i + 1 < n {
            if buf.info[i].class == CLASS_MARK {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < n && buf.info[j].class == CLASS_MARK {
                j += 1;
            }
            if j < n
                && let Some(v) = kern::pair_kerning(kt, buf.info[i].glyph, buf.info[j].glyph)
            {
                buf.pos[i].x_advance += v as f32;
            }
            i = j;
        }
    }
    // Marcas sin avance (por GDEF o por categoria).
    for (g, p) in buf.info.iter().zip(buf.pos.iter_mut()) {
        if g.class == CLASS_MARK && (has_classes || g.gc == gc::MN || g.gc == gc::ME) {
            p.x_advance = 0.0;
        }
    }
    if !has_mark_feature {
        fallback_marks(font, &mut buf);
    }
    gpos::propagate_attachments(&mut buf);
    // Ignorables por defecto sin glifo: se ocultan. El guion opcional (U+00AD) tampoco se
    // ve aunque la fuente lo tenga: solo aparece si la linea se parte ahi, y eso lo dibuja
    // quien coloca las lineas.
    let scale = params.size / font.units_per_em() as f32;
    let mut out: Vec<ShapedGlyph> = Vec::with_capacity(buf.len());
    for (g, p) in buf.info.iter().zip(buf.pos.iter()) {
        if g.codepoint == 0xAD && !g.substituted {
            continue;
        }
        if unicode::is_default_ignorable(g.codepoint) && !g.substituted && (g.glyph == 0 || g.codepoint == 0x200D || g.codepoint == 0x200C) {
            continue;
        }
        out.push(ShapedGlyph {
            id: g.glyph,
            cluster: g.cluster,
            x_advance: p.x_advance * scale,
            y_advance: -p.y_advance * scale,
            x_offset: p.x_offset * scale,
            y_offset: -p.y_offset * scale,
        });
    }
    if params.rtl {
        out.reverse();
    }
    out
}

/// Posicionamiento de marcas sin GPOS: centradas sobre o bajo la base segun su clase.
fn fallback_marks(font: &Font, buf: &mut Buffer) {
    let n = buf.len();
    let mut base: Option<usize> = None;
    for i in 0..n {
        let g = buf.info[i];
        if g.class != CLASS_MARK || g.ccc == 0 {
            if g.class != CLASS_MARK {
                base = Some(i);
            }
            continue;
        }
        let Some(b) = base else { continue };
        if buf.pos[i].attach_chain != 0 {
            continue;
        }
        let (Some(bb), Some(mb)) = (font.glyph_bbox(buf.info[b].glyph), font.glyph_bbox(g.glyph)) else { continue };
        let base_center = (bb.x_min + bb.x_max) / 2.0;
        let mark_center = (mb.x_min + mb.x_max) / 2.0;
        let above = g.ccc >= 230 || (g.ccc < 200 && mb.y_min > 0.0);
        let gap = font.units_per_em() as f32 * 0.05;
        let dy = if above { (bb.y_max + gap - mb.y_min).max(0.0) } else { (bb.y_min - gap - mb.y_max).min(0.0) };
        let p = &mut buf.pos[i];
        p.x_offset = base_center - mark_center;
        p.y_offset = dy;
        p.attach_type = gpos::ATTACH_MARK;
        p.attach_chain = b as i32 - i as i32;
    }
}
