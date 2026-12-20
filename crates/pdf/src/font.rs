//! Fuentes simples de PDF (ISO 32000-1, 9.6): Type1 (las 14 estandar y no incrustadas), TrueType,
//! CFF (`Type1C`), OpenType y Type3. De cada codigo de un byte salen su glifo y su anchura.
//!
//! Las fuentes no incrustadas (y las Type1 incrustadas, que llegan en F4) se sustituyen por fuentes
//! del sistema que da [`FontSource`]: Arial por Helvetica, Times New Roman por Times y Courier New por
//! Courier tienen las mismas metricas. Las anchuras siempre salen de `/Widths` si estan.
//!
//! Type0/CID, CMaps y ToUnicode son de F4 (`docs/estado/pdf.md`).

use crate::Error;
use crate::document::Document;
use crate::fontfile::{self, CffInfo};
use crate::names;
use crate::object::{Dict, Object, Ref};
use rsm_gfx::Path;
use rsm_text::Font;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Bytes de un programa de fuente incrustado.
pub const MAX_FONT_BYTES: usize = 32 << 20;

/// Fuentes del sistema para sustituir las no incrustadas. `family` es una de las familias de
/// [`SUBSTITUTES`] o el nombre de familia que trae el PDF (p. ej. `Calibri`).
pub trait FontSource {
    fn font(&self, family: &str, bold: bool, italic: bool) -> Option<Font>;
}

/// Sin fuentes del sistema: el texto no incrustado no se pinta (pero ocupa su sitio).
pub struct NoFonts;

impl FontSource for NoFonts {
    fn font(&self, _: &str, _: bool, _: bool) -> Option<Font> {
        None
    }
}

/// Familias de sustitucion: sans (Helvetica), serif (Times), mono (Courier), Symbol y dingbats.
pub const SUBSTITUTES: [&str; 5] = ["Arial", "Times New Roman", "Courier New", "Symbol", "Segoe UI Symbol"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Program {
    /// `glyf` o CFF dentro de un sfnt incrustado.
    TrueType,
    /// CFF desnudo incrustado (`Type1C`).
    Cff,
    /// Fuente del sistema con cmap Unicode.
    System,
    /// Fuente Symbol del sistema (cmap 3,0 con codigos en F0xx).
    SystemSymbol,
}

/// Programa de fuente leido: la cara, de que tipo es y, si es CFF desnudo, lo que se sabe de el.
type Loaded = (Font, Program, Option<Rc<CffInfo>>);

/// Programas de fuente ya leidos, por la referencia de su stream: varias fuentes (o la misma
/// cargada otra vez) que comparten programa no lo vuelven a leer ni a analizar.
#[derive(Default)]
pub struct Programs(HashMap<Ref, Option<Loaded>>);

/// Fuente de tipo 3: glifos que son streams de contenido.
pub struct Type3 {
    pub matrix: [f64; 6],
    pub procs: Dict,
    pub resources: Option<Object>,
    /// Nombre de glifo de cada codigo.
    pub names: Vec<Option<Vec<u8>>>,
}

pub struct PdfFont {
    face: Option<Font>,
    /// Unidades de glifo a espacio de texto.
    pub glyph_matrix: [f64; 6],
    gids: Box<[u16; 256]>,
    /// Anchura de cada codigo en espacio de texto (ya dividida por 1000 o por la matriz de Type3).
    widths: Box<[f32; 256]>,
    pub type3: Option<Type3>,
    /// Fuente vertical: no en v1 (es de Type0).
    paths: RefCell<HashMap<u16, Option<Arc<Path>>>>,
}

/// Nombre de glifo a Unicode: tabla de nombres conocidos y las formas `uniXXXX`, `uXXXX[XX]`.
pub fn glyph_unicode(name: &[u8]) -> Option<char> {
    let s = std::str::from_utf8(name).ok()?;
    // Sufijos como `a.sc` o `f_i`: se usa la primera parte.
    let base = s.split('.').next().unwrap_or(s);
    if let Ok(i) = names::GLYPH_UNICODE.binary_search_by(|(n, _)| (*n).cmp(base)) {
        return char::from_u32(names::GLYPH_UNICODE[i].1);
    }
    let hex = |h: &str| u32::from_str_radix(h, 16).ok().and_then(char::from_u32);
    if let Some(h) = base.strip_prefix("uni")
        && h.len() >= 4
        && h.is_char_boundary(4)
    {
        return hex(&h[..4]);
    }
    if let Some(h) = base.strip_prefix('u')
        && (4..=6).contains(&h.len())
    {
        return hex(h);
    }
    None
}

fn dingbat_unicode(name: &[u8]) -> Option<char> {
    let s = std::str::from_utf8(name).ok()?;
    let i = names::DINGBATS_UNICODE.binary_search_by(|(n, _)| (*n).cmp(s)).ok()?;
    char::from_u32(names::DINGBATS_UNICODE[i].1)
}

fn base_encoding(name: &[u8]) -> Option<&'static [&'static str; 256]> {
    Some(match name {
        b"StandardEncoding" => &names::STANDARD,
        b"WinAnsiEncoding" => &names::WIN_ANSI,
        b"MacRomanEncoding" => &names::MAC_ROMAN,
        b"MacExpertEncoding" => &names::MAC_EXPERT,
        _ => return None,
    })
}

/// Nombre limpio de una fuente: sin prefijo de subconjunto (`ABCDEF+`).
fn clean_name(base: &[u8]) -> String {
    let s = String::from_utf8_lossy(base);
    match s.split_once('+') {
        Some((p, rest)) if p.len() == 6 && p.bytes().all(|c| c.is_ascii_uppercase()) => rest.to_string(),
        _ => s.into_owned(),
    }
}

/// Familia de sustitucion, negrita y cursiva a partir del nombre y los indicadores.
fn substitute(name: &str, flags: i64, weight: Option<f64>, italic_angle: f64) -> (&'static str, bool, bool) {
    let lower = name.to_ascii_lowercase();
    let bold = lower.contains("bold")
        || lower.contains("black")
        || lower.contains("heavy")
        || lower.contains("semibold")
        || weight.is_some_and(|w| w >= 600.0)
        || flags & (1 << 18) != 0;
    let italic = lower.contains("italic") || lower.contains("oblique") || flags & (1 << 6) != 0 || italic_angle != 0.0;
    let family = if lower.contains("symbol") {
        SUBSTITUTES[3]
    } else if lower.contains("dingbat") {
        SUBSTITUTES[4]
    } else if lower.contains("courier") || lower.contains("mono") || flags & 1 != 0 {
        SUBSTITUTES[2]
    } else if (lower.contains("times")
        || lower.contains("serif")
        || lower.contains("roman")
        || lower.contains("georgia")
        || lower.contains("garamond")
        || flags & 2 != 0)
        && !lower.contains("sans")
    {
        SUBSTITUTES[1]
    } else {
        SUBSTITUTES[0]
    };
    (family, bold, italic)
}

/// Familia del nombre del PDF para pedirla tal cual (`Calibri-Bold` -> `Calibri`, `ArialMT` -> `Arial`).
fn family_of(name: &str) -> String {
    let base = name.split([',', '-']).next().unwrap_or(name);
    let base = base.strip_suffix("MT").unwrap_or(base);
    let base = base.strip_suffix("PS").unwrap_or(base);
    // `TimesNewRoman` -> `Times New Roman`.
    let mut out = String::new();
    for (i, c) in base.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() && !out.ends_with(' ') && out.chars().last().is_some_and(|p| p.is_ascii_lowercase()) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Lee y analiza un programa incrustado (`/FontFile2` o `/FontFile3`); `None` si no sirve.
fn read_program(doc: &Document, key: &str, s: &crate::object::Stream) -> Result<Option<Loaded>, Error> {
    let bytes = match doc.stream_bytes(s) {
        Ok(b) => b,
        Err(Error::Limit(m)) => return Err(Error::Limit(m)),
        Err(_) => return Ok(None),
    };
    if bytes.len() > MAX_FONT_BYTES {
        return Ok(None);
    }
    // Analizarlo cuesta lo que ocupa.
    doc.budget().steps(1 + bytes.len() as u64 / 16)?;
    let sub = s.dict.get("Subtype").map(|o| doc.resolve(o)).transpose()?.and_then(|o| o.as_name().map(<[u8]>::to_vec));
    let bare_cff = key == "FontFile3" && sub.as_deref() != Some(b"OpenType") && bytes.first() == Some(&1);
    if bare_cff {
        let info = fontfile::cff_info(&bytes);
        doc.budget().steps(info.as_ref().map_or(0, |i| i.work / 16))?;
        if let Some(info) = info
            && !info.cid
            && let Ok(f) = Font::from_bytes(fontfile::wrap_cff(&bytes, info.glyphs), 0)
        {
            return Ok(Some((f, Program::Cff, Some(Rc::new(info)))));
        }
        return Ok(None);
    }
    Ok(Font::from_bytes(bytes, 0).ok().map(|f| (f, Program::TrueType, None)))
}

impl PdfFont {
    /// Carga una fuente de un diccionario `/Font`. Las fuentes compuestas (Type0) aun no: error.
    pub fn load(doc: &Document, d: &Dict, fonts: &dyn FontSource) -> Result<PdfFont, Error> {
        PdfFont::load_with(doc, d, fonts, &mut Programs::default())
    }

    /// Como [`PdfFont::load`], reutilizando los programas de `programs`.
    pub fn load_with(doc: &Document, d: &Dict, fonts: &dyn FontSource, programs: &mut Programs) -> Result<PdfFont, Error> {
        let subtype = doc.get_key(d, "Subtype")?.and_then(|s| s.as_name().map(<[u8]>::to_vec)).unwrap_or_default();
        if subtype == b"Type0" {
            return Err(Error::Unsupported("fuentes compuestas (F4)"));
        }
        let base = doc.get_key(d, "BaseFont")?.and_then(|b| b.as_name().map(clean_name)).unwrap_or_default();
        let desc = doc.get_key(d, "FontDescriptor")?.and_then(|o| o.as_dict().cloned()).unwrap_or_default();
        let flags = doc.get_key(&desc, "Flags")?.and_then(|f| f.as_int()).unwrap_or(0);
        let num = |k: &str| -> Result<Option<f64>, Error> { Ok(doc.get_key(&desc, k)?.and_then(|v| v.as_f64())) };
        let weight = num("FontWeight")?;
        let italic_angle = num("ItalicAngle")?.unwrap_or(0.0);
        let missing = num("MissingWidth")?.unwrap_or(0.0);

        // Codificacion: base y diferencias.
        let enc_obj = doc.get_key(d, "Encoding")?;
        let mut base_enc: Option<&[&str; 256]> = None;
        let mut diffs: Vec<(usize, Vec<u8>)> = Vec::new();
        match &enc_obj {
            Some(Object::Name(n)) => base_enc = base_encoding(n),
            Some(Object::Dict(e)) => {
                base_enc = doc.get_key(e, "BaseEncoding")?.and_then(|b| b.as_name().and_then(base_encoding));
                if let Some(a) = doc.get_key(e, "Differences")?.and_then(|a| a.as_array().map(<[Object]>::to_vec)) {
                    let mut code = 0usize;
                    for x in a.iter().take(4096) {
                        match doc.resolve(x)? {
                            Object::Int(c) => code = c.clamp(0, 256) as usize,
                            Object::Name(n) => {
                                if code < 256 {
                                    diffs.push((code, n));
                                }
                                code += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        let has_encoding = enc_obj.is_some();
        let symbolic = flags & 4 != 0 && flags & 32 == 0;

        // Anchuras.
        let first = doc.get_key(d, "FirstChar")?.and_then(|v| v.as_int()).unwrap_or(0).clamp(0, 255) as usize;
        let mut widths_pdf: [Option<f64>; 256] = [None; 256];
        if let Some(w) = doc.get_key(d, "Widths")?.and_then(|w| w.as_array().map(<[Object]>::to_vec)) {
            for (i, x) in w.iter().take(256).enumerate() {
                if first + i < 256
                    && let Some(v) = doc.resolve(x)?.as_f64()
                {
                    widths_pdf[first + i] = Some(v);
                }
            }
        }

        if subtype == b"Type3" {
            return PdfFont::load_type3(doc, d, base_enc, &diffs, &widths_pdf);
        }

        // Nombre de cada codigo segun la codificacion efectiva (sin la propia de la fuente).
        let std_default: Option<&[&str; 256]> = if symbolic && base_enc.is_none() { None } else { Some(&names::STANDARD) };
        let mut code_names: Vec<Option<Vec<u8>>> =
            (0..256).map(|c| base_enc.or(std_default).map(|e| e[c]).filter(|n| !n.is_empty()).map(|n| n.as_bytes().to_vec())).collect();
        for (c, n) in &diffs {
            code_names[*c] = Some(n.clone());
        }

        // Programa de fuente: incrustado o del sistema.
        let mut program = None;
        let mut cff: Option<Rc<CffInfo>> = None;
        for key in ["FontFile2", "FontFile3"] {
            if program.is_some() {
                break;
            }
            let sref = desc.get(key).and_then(Object::as_ref);
            let loaded = match sref.and_then(|r| programs.0.get(&r)) {
                Some(c) => c.clone(),
                None => {
                    let Some(Object::Stream(s)) = doc.get_key(&desc, key)? else { continue };
                    let l = read_program(doc, key, &s)?;
                    if let Some(r) = sref {
                        programs.0.insert(r, l.clone());
                    }
                    l
                }
            };
            if let Some((f, prog, info)) = loaded {
                program = Some((f, prog));
                cff = info;
            }
        }
        if program.is_none() {
            let (fam, bold, italic) = substitute(&base, flags, weight, italic_angle);
            let own = family_of(&base);
            let f = fonts
                .font(&own, bold, italic)
                .map(|f| (f, Program::System))
                .or_else(|| fonts.font(fam, bold, italic).map(|f| (f, if fam == SUBSTITUTES[3] { Program::SystemSymbol } else { Program::System })));
            program = f;
            // Symbol y ZapfDingbats sin codificacion usan la suya.
            if !has_encoding || base_enc.is_none() {
                let builtin: Option<&[&str; 256]> = if fam == SUBSTITUTES[3] {
                    Some(&names::SYMBOL)
                } else if fam == SUBSTITUTES[4] {
                    Some(&names::ZAPF_DINGBATS)
                } else {
                    None
                };
                if let Some(b) = builtin {
                    for (c, n) in code_names.iter_mut().enumerate() {
                        if !diffs.iter().any(|(dc, _)| *dc == c) {
                            *n = Some(b[c].as_bytes().to_vec()).filter(|n| !n.is_empty());
                        }
                    }
                }
            }
        }

        let mut gids = Box::new([0u16; 256]);
        let mut glyph_matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        if let Some((face, prog)) = &program {
            glyph_matrix = match (prog, &cff) {
                (Program::Cff, Some(info)) => info.matrix,
                _ => {
                    let u = 1.0 / face.units_per_em().max(1) as f64;
                    [u, 0.0, 0.0, u, 0.0, 0.0]
                }
            };
            let cmap = face.table(rsm_text::font::Tag(*b"cmap"));
            let sub = |p: u16, e: u16| cmap.and_then(|c| fontfile::cmap_subtable(c, p, e));
            let look = |off: Option<usize>, code: u32| -> Option<u16> { fontfile::cmap_lookup(cmap?, off?, code) };
            let (c31, c30, c10, c310) = (sub(3, 1), sub(3, 0), sub(1, 0), sub(3, 10));
            for code in 0..256usize {
                let name = code_names[code].as_deref();
                let uni = name.and_then(|n| {
                    if *prog == Program::System && base.to_ascii_lowercase().contains("dingbat") { dingbat_unicode(n) } else { glyph_unicode(n) }
                });
                let g = match prog {
                    Program::Cff => {
                        let info = cff.as_ref();
                        let by_name = name.and_then(|n| info.and_then(|i| i.glyph(n)));
                        let builtin = info.and_then(|i| i.builtin.as_ref()).map(|b| b[code]).filter(|&g| g != 0);
                        // Sin codificacion en el PDF manda la de la fuente.
                        if !has_encoding || (symbolic && base_enc.is_none()) { builtin.or(by_name) } else { by_name.or(builtin) }
                    }
                    Program::SystemSymbol => look(c30, 0xF000 | code as u32).or_else(|| look(c30, code as u32)),
                    Program::System => uni.map(|u| face.glyph_index(u)).filter(|&g| g != 0),
                    Program::TrueType => {
                        let by_uni = || uni.and_then(|u| look(c31, u as u32).or_else(|| look(c310, u as u32)));
                        let by_code30 = || [0u32, 0xF000, 0xF100, 0xF200].iter().find_map(|b| look(c30, b | code as u32));
                        let by_mac = || {
                            let mac = name.and_then(|n| names::MAC_ROMAN.iter().position(|m| m.as_bytes() == n)).map(|p| p as u32);
                            look(c10, mac.unwrap_or(code as u32))
                        };
                        let r = if (!symbolic || has_encoding) && c31.is_some() {
                            by_uni().or_else(by_code30).or_else(by_mac)
                        } else if c30.is_some() {
                            by_code30().or_else(by_uni)
                        } else if c10.is_some() {
                            by_mac()
                        } else if c31.is_some() {
                            look(c31, code as u32).or_else(by_uni)
                        } else {
                            None
                        };
                        // Sin cmap util: el codigo es el glifo, como hacen los lectores reales.
                        r.or_else(|| (cmap.is_none() && (code as u16) < face.num_glyphs()).then_some(code as u16))
                    }
                };
                gids[code] = g.unwrap_or(0);
            }
        }

        let mut widths = Box::new([0f32; 256]);
        for c in 0..256 {
            widths[c] = match widths_pdf[c] {
                Some(w) => (w / 1000.0) as f32,
                None => match &program {
                    Some((face, prog)) if gids[c] != 0 || code_names[c].is_some() => {
                        let adv = face.advance(gids[c]) as f64;
                        // CFF desnudo: sin hmtx, la anchura no esta; se usa MissingWidth.
                        if *prog == Program::Cff || adv == 0.0 { (missing / 1000.0) as f32 } else { (adv * glyph_matrix[0]) as f32 }
                    }
                    _ => (missing / 1000.0) as f32,
                },
            };
        }
        Ok(PdfFont { face: program.map(|p| p.0), glyph_matrix, gids, widths, type3: None, paths: RefCell::new(HashMap::new()) })
    }

    fn load_type3(
        doc: &Document,
        d: &Dict,
        base_enc: Option<&[&str; 256]>,
        diffs: &[(usize, Vec<u8>)],
        widths_pdf: &[Option<f64>; 256],
    ) -> Result<PdfFont, Error> {
        let m = doc.get_key(d, "FontMatrix")?.and_then(|m| m.as_array().map(<[Object]>::to_vec)).unwrap_or_default();
        let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        if m.len() == 6 {
            for (i, x) in m.iter().enumerate() {
                matrix[i] = doc.resolve(x)?.as_f64().unwrap_or(0.0);
            }
        }
        let procs = doc.get_key(d, "CharProcs")?.and_then(|p| p.as_dict().cloned()).unwrap_or_default();
        let resources = doc.get_key(d, "Resources")?;
        let mut names: Vec<Option<Vec<u8>>> = (0..256).map(|c| base_enc.map(|e| e[c]).filter(|n| !n.is_empty()).map(|n| n.as_bytes().to_vec())).collect();
        for (c, n) in diffs {
            names[*c] = Some(n.clone());
        }
        let mut widths = Box::new([0f32; 256]);
        for c in 0..256 {
            // Anchuras en espacio de glifo: pasan a texto por la matriz.
            widths[c] = (widths_pdf[c].unwrap_or(0.0) * matrix[0]) as f32;
        }
        Ok(PdfFont {
            face: None,
            glyph_matrix: matrix,
            gids: Box::new([0; 256]),
            widths,
            type3: Some(Type3 { matrix, procs, resources, names }),
            paths: RefCell::new(HashMap::new()),
        })
    }

    /// Anchura del codigo en espacio de texto.
    pub fn width(&self, code: u8) -> f32 {
        self.widths[code as usize]
    }

    /// Contorno del glifo del codigo en unidades de glifo, o `None` si no hay glifo.
    pub fn outline(&self, code: u8) -> Option<Arc<Path>> {
        let face = self.face.as_ref()?;
        let gid = self.gids[code as usize];
        if gid == 0 {
            return None;
        }
        if let Some(p) = self.paths.borrow().get(&gid) {
            return p.clone();
        }
        let mut sink = PathSink(Path::new());
        let p = (face.outline(gid, &mut sink) && !sink.0.is_empty()).then(|| Arc::new(sink.0));
        // Como mucho 256 contornos: los codigos de una fuente simple son de un byte. Las fuentes
        // de dos bytes (F4) necesitaran tope.
        self.paths.borrow_mut().insert(gid, p.clone());
        p
    }

    /// True si la fuente tiene algun programa con el que pintar.
    pub fn has_face(&self) -> bool {
        self.face.is_some()
    }
}

struct PathSink(Path);

impl rsm_text::font::OutlineSink for PathSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_names() {
        assert_eq!(glyph_unicode(b"A"), Some('A'));
        assert_eq!(glyph_unicode(b"eacute"), Some('é'));
        assert_eq!(glyph_unicode(b"uni20AC"), Some('€'));
        assert_eq!(glyph_unicode(b"u1F600"), Some('😀'));
        assert_eq!(glyph_unicode(b"a.sc"), Some('a'));
        assert_eq!(glyph_unicode(b"uniD800"), None);
        assert_eq!(glyph_unicode(b"\xff"), None);
        assert_eq!(dingbat_unicode(b"a1"), Some('\u{2701}'));
    }

    #[test]
    fn substitution() {
        assert_eq!(substitute("Helvetica-Bold", 0, None, 0.0), ("Arial", true, false));
        assert_eq!(substitute("Times-Italic", 0, None, 0.0), ("Times New Roman", false, true));
        assert_eq!(substitute("CourierNew", 0, None, 0.0), ("Courier New", false, false));
        assert_eq!(substitute("Foo", 2, Some(700.0), 0.0), ("Times New Roman", true, false));
        assert_eq!(substitute("Symbol", 4, None, 0.0).0, "Symbol");
        assert_eq!(family_of("TimesNewRomanPSMT"), "Times New Roman");
        assert_eq!(family_of("Calibri-Bold"), "Calibri");
        assert_eq!(family_of("Arial,BoldItalic"), "Arial");
        assert_eq!(clean_name(b"ABCDEF+Calibri"), "Calibri");
        assert_eq!(clean_name(b"Ab+C"), "Ab+C");
    }

    #[test]
    fn standard_tables_are_consistent() {
        // Las tablas generadas: codificaciones de 256, cadenas de CFF ordenadas como la norma.
        assert_eq!(names::STANDARD[65], "A");
        assert_eq!(names::WIN_ANSI[0x80], "Euro");
        assert_eq!(names::MAC_ROMAN[0x8E], "eacute");
        assert_eq!(names::CFF_STRINGS[1], "space");
        assert_eq!(names::CFF_STRINGS[390], "Semibold");
        assert!(names::GLYPH_UNICODE.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(names::DINGBATS_UNICODE.windows(2).all(|w| w[0].0 < w[1].0));
    }
}
