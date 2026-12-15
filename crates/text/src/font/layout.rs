//! Comun a GSUB y GPOS: coberturas, clases, GDEF, seleccion de script/idioma/rasgos,
//! buffer de glifos e iteracion con omision segun las banderas de la consulta.

use super::reader::*;
use super::var::ItemVariationStore;
use super::{Font, Tag};

/// Profundidad maxima de consultas anidadas (contextuales).
pub const MAX_NESTING: u32 = 6;
/// Maximo de subtablas que se examinan por consulta.
pub const MAX_SUBTABLES: usize = 512;
/// Maximo de glifos del buffer por glifo de entrada (sustituciones multiples).
pub const MAX_LEN_FACTOR: usize = 16;
pub const MAX_LEN_MIN: usize = 8192;
/// Presupuesto de operaciones por glifo.
pub const MAX_OPS_FACTOR: usize = 256;
pub const MAX_OPS_MIN: usize = 16384;

pub const CLASS_BASE: u8 = 1;
pub const CLASS_LIG: u8 = 2;
pub const CLASS_MARK: u8 = 3;
pub const CLASS_COMPONENT: u8 = 4;

/// Indice en una cobertura.
pub fn coverage(d: &[u8], off: usize, g: u16) -> Option<u16> {
    match u16_at(d, off)? {
        1 => {
            let n = u16_at(d, off + 2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let v = u16_at(d, off + 4 + mid * 2)?;
                if g < v {
                    hi = mid;
                } else if g > v {
                    lo = mid + 1;
                } else {
                    return Some(mid as u16);
                }
            }
            None
        }
        2 => {
            let n = u16_at(d, off + 2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = off + 4 + mid * 6;
                let s = u16_at(d, r)?;
                let e = u16_at(d, r + 2)?;
                if g < s {
                    hi = mid;
                } else if g > e {
                    lo = mid + 1;
                } else {
                    return Some(u16_at(d, r + 4)?.wrapping_add(g - s));
                }
            }
            None
        }
        _ => None,
    }
}

/// Clase de un glifo (0 si no aparece).
pub fn class_def(d: &[u8], off: usize, g: u16) -> u16 {
    fn inner(d: &[u8], off: usize, g: u16) -> Option<u16> {
        match u16_at(d, off)? {
            1 => {
                let start = u16_at(d, off + 2)?;
                let n = u16_at(d, off + 4)?;
                if g < start || g - start >= n {
                    return Some(0);
                }
                u16_at(d, off + 6 + (g - start) as usize * 2)
            }
            2 => {
                let n = u16_at(d, off + 2)? as usize;
                let (mut lo, mut hi) = (0usize, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = off + 4 + mid * 6;
                    let s = u16_at(d, r)?;
                    let e = u16_at(d, r + 2)?;
                    if g < s {
                        hi = mid;
                    } else if g > e {
                        lo = mid + 1;
                    } else {
                        return u16_at(d, r + 4);
                    }
                }
                Some(0)
            }
            _ => Some(0),
        }
    }
    inner(d, off, g).unwrap_or(0)
}

/// Informacion de un glifo en el buffer.
#[derive(Debug, Clone, Copy, Default)]
pub struct GlyphInfo {
    pub glyph: u16,
    /// Clase GDEF (CLASS_*), 0 desconocida.
    pub class: u8,
    /// Clase de enganche de marca (GDEF).
    pub mark_class: u8,
    pub mask: u32,
    /// Desplazamiento en bytes del primer caracter del cluster.
    pub cluster: u32,
    pub codepoint: u32,
    pub lig_id: u8,
    pub lig_comp: u8,
    /// Numero de componentes si es una ligadura.
    pub lig_count: u8,
    /// Categoria general Unicode (indice interno) del caracter original.
    pub gc: u8,
    pub ccc: u8,
    /// Resultado de una sustitucion (para no reaplicar algunas fases).
    pub substituted: bool,
}

/// Posicion en unidades de fuente.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GlyphPos {
    pub x_advance: f32,
    pub y_advance: f32,
    pub x_offset: f32,
    pub y_offset: f32,
    /// Desplazamiento relativo al glifo padre (0 = sin enganche).
    pub attach_chain: i32,
    /// 1 = marca, 2 = cursivo.
    pub attach_type: u8,
}

/// Buffer de shaping en orden logico.
#[derive(Debug, Default, Clone)]
pub struct Buffer {
    pub info: Vec<GlyphInfo>,
    pub pos: Vec<GlyphPos>,
    pub rtl: bool,
    pub max_len: usize,
    pub ops_left: usize,
    next_lig_id: u8,
}

impl Buffer {
    pub fn new(info: Vec<GlyphInfo>, rtl: bool) -> Buffer {
        let n = info.len();
        Buffer {
            pos: Vec::new(),
            info,
            rtl,
            max_len: (n * MAX_LEN_FACTOR).max(MAX_LEN_MIN),
            ops_left: (n * MAX_OPS_FACTOR).max(MAX_OPS_MIN),
            next_lig_id: 0,
        }
    }
    pub fn len(&self) -> usize {
        self.info.len()
    }
    pub fn is_empty(&self) -> bool {
        self.info.is_empty()
    }
    pub(crate) fn new_lig_id(&mut self) -> u8 {
        self.next_lig_id = self.next_lig_id.wrapping_add(1);
        if self.next_lig_id == 0 {
            self.next_lig_id = 1;
        }
        self.next_lig_id
    }
    /// Consume una operacion del presupuesto; false si se agoto.
    #[inline]
    pub fn tick(&mut self) -> bool {
        if self.ops_left == 0 {
            return false;
        }
        self.ops_left -= 1;
        true
    }
}

/// Acceso a GDEF.
#[derive(Clone, Copy)]
pub struct Gdef<'a> {
    pub d: Option<&'a [u8]>,
}

impl<'a> Gdef<'a> {
    pub fn new(font: &'a Font) -> Self {
        Gdef { d: font.t(b"GDEF") }
    }
    pub fn has_classes(&self) -> bool {
        self.d.and_then(|d| off16(d, 0, 4)).is_some()
    }
    pub fn glyph_class(&self, g: u16) -> u8 {
        let Some(d) = self.d else { return 0 };
        match off16(d, 0, 4) {
            Some(o) => class_def(d, o, g) as u8,
            None => 0,
        }
    }
    pub fn mark_attach_class(&self, g: u16) -> u8 {
        let Some(d) = self.d else { return 0 };
        match off16(d, 0, 10) {
            Some(o) => class_def(d, o, g) as u8,
            None => 0,
        }
    }
    pub fn in_mark_set(&self, set: u16, g: u16) -> bool {
        let Some(d) = self.d else { return false };
        let (Some(maj), Some(min)) = (u16_at(d, 0), u16_at(d, 2)) else { return false };
        if maj != 1 || min < 2 {
            return false;
        }
        let Some(mso) = off16(d, 0, 12) else { return false };
        let Some(n) = u16_at(d, mso + 2) else { return false };
        if set >= n {
            return false;
        }
        match off32(d, mso, mso + 4 + set as usize * 4) {
            Some(c) => coverage(d, c, g).is_some(),
            None => false,
        }
    }
    pub fn var_store(&self) -> Option<ItemVariationStore<'a>> {
        let d = self.d?;
        if u16_at(d, 0)? != 1 || u16_at(d, 2)? < 3 {
            return None;
        }
        ItemVariationStore::new(d, off32(d, 0, 14)?)
    }
}

/// Banderas de consulta y logica de omision.
#[derive(Clone, Copy, Debug, Default)]
pub struct LookupFlags {
    pub flags: u16,
    pub mark_set: Option<u16>,
}

impl LookupFlags {
    pub const RIGHT_TO_LEFT: u16 = 1;
    pub fn skip(&self, gdef: &Gdef, info: &GlyphInfo) -> bool {
        let f = self.flags;
        match info.class {
            CLASS_BASE => f & 2 != 0,
            CLASS_LIG => f & 4 != 0,
            CLASS_MARK => {
                if f & 8 != 0 {
                    return true;
                }
                if let Some(s) = self.mark_set {
                    return !gdef.in_mark_set(s, info.glyph);
                }
                let t = (f >> 8) as u8;
                t != 0 && info.mark_class != t
            }
            _ => false,
        }
    }
}

/// Lee una consulta: (tipo, banderas, lista de desplazamientos absolutos de subtablas).
pub fn read_lookup(d: &[u8], list: usize, idx: u16) -> Option<(u16, LookupFlags, Vec<usize>)> {
    let n = u16_at(d, list)?;
    if idx >= n {
        return None;
    }
    let lo = off16(d, list, list + 2 + idx as usize * 2)?;
    let ty = u16_at(d, lo)?;
    let flags = u16_at(d, lo + 2)?;
    let count = u16_at(d, lo + 4)? as usize;
    let mut subs = Vec::with_capacity(count.min(MAX_SUBTABLES));
    for i in 0..count.min(MAX_SUBTABLES) {
        if let Some(s) = off16(d, lo, lo + 6 + i * 2) {
            subs.push(s);
        }
    }
    let mark_set = if flags & 0x10 != 0 { u16_at(d, lo + 6 + count * 2) } else { None };
    Some((ty, LookupFlags { flags, mark_set }, subs))
}

/// Resuelve subtablas de extension (tipo 7 en GSUB, 9 en GPOS).
pub fn resolve_extension(d: &[u8], ty: u16, ext_ty: u16, subs: &mut [usize]) -> u16 {
    if ty != ext_ty {
        return ty;
    }
    let mut real = 0;
    for s in subs.iter_mut() {
        let (Some(1), Some(t), Some(o)) = (u16_at(d, *s), u16_at(d, *s + 2), u32_at(d, *s + 4)) else {
            *s = usize::MAX;
            continue;
        };
        if t == ext_ty {
            *s = usize::MAX;
            continue;
        }
        real = t;
        *s = s.saturating_add(o as usize);
    }
    real
}

/// Una consulta programada en el plan.
#[derive(Debug, Clone, Copy)]
pub struct PlannedLookup {
    pub index: u16,
    pub mask: u32,
    /// Valor del rasgo (alternativas).
    pub value: u32,
    pub stage: u16,
}

/// Rasgo pedido: etiqueta, valor, mascara asignada y fase.
#[derive(Debug, Clone, Copy)]
pub struct FeatureRequest {
    pub tag: Tag,
    pub value: u32,
    pub mask: u32,
    pub stage: u16,
}

/// Busca el LangSys para script/idioma. Devuelve su desplazamiento absoluto.
pub fn find_langsys(d: &[u8], scripts: &[Tag], lang: Option<Tag>) -> Option<usize> {
    let sl = off16(d, 0, 4)?;
    let n = u16_at(d, sl)? as usize;
    let find = |want: Tag| -> Option<usize> {
        for i in 0..n {
            let r = sl + 2 + i * 6;
            if tag_at(d, r)? == want {
                return off16(d, sl, r + 4);
            }
        }
        None
    };
    let mut script = None;
    for &s in scripts.iter().chain([Tag(*b"DFLT"), Tag(*b"dflt"), Tag(*b"latn")].iter()) {
        if let Some(o) = find(s) {
            script = Some(o);
            break;
        }
    }
    let so = script?;
    if let Some(l) = lang {
        let c = u16_at(d, so + 2)? as usize;
        for i in 0..c {
            let r = so + 4 + i * 6;
            if tag_at(d, r)? == l {
                return off16(d, so, r + 4);
            }
        }
    }
    off16(d, so, so)
}

/// Busca en FeatureVariations la tabla sustituta de un rasgo para las coordenadas dadas.
fn feature_variation(d: &[u8], coords: &[f32], feature_index: u16) -> Option<usize> {
    let maj = u16_at(d, 0)?;
    let min = u16_at(d, 2)?;
    if maj != 1 || min < 1 {
        return None;
    }
    let fv = off32(d, 0, 10)?;
    let n = u32_at(d, fv + 4)? as usize;
    for i in 0..n.min(1024) {
        let r = fv + 8 + i * 8;
        let matches = match off32(d, fv, r) {
            None => true,
            Some(cs) => {
                let cc = u16_at(d, cs)? as usize;
                let mut ok = true;
                for k in 0..cc.min(64) {
                    let Some(co) = off32(d, cs, cs + 2 + k * 4) else {
                        ok = false;
                        break;
                    };
                    if u16_at(d, co)? != 1 {
                        ok = false;
                        break;
                    }
                    let axis = u16_at(d, co + 2)? as usize;
                    let lo = f2dot14_at(d, co + 4)?;
                    let hi = f2dot14_at(d, co + 6)?;
                    let c = coords.get(axis).copied().unwrap_or(0.0);
                    if c < lo || c > hi {
                        ok = false;
                        break;
                    }
                }
                ok
            }
        };
        if matches {
            let ft = off32(d, fv, r + 4)?;
            let sc = u16_at(d, ft + 4)? as usize;
            for k in 0..sc.min(1024) {
                let rr = ft + 6 + k * 6;
                if u16_at(d, rr)? == feature_index {
                    return off32(d, ft, rr + 2);
                }
            }
            return None;
        }
    }
    None
}

/// Construye la lista de consultas para los rasgos pedidos.
pub fn collect_lookups(d: &[u8], coords: &[f32], scripts: &[Tag], lang: Option<Tag>, feats: &[FeatureRequest]) -> Vec<PlannedLookup> {
    let mut out = Vec::new();
    let Some(ls) = find_langsys(d, scripts, lang) else { return out };
    let Some(fl) = off16(d, 0, 6) else { return out };
    let Some(nfeat) = u16_at(d, fl) else { return out };
    let req = u16_at(d, ls + 2).unwrap_or(0xFFFF);
    let count = u16_at(d, ls + 4).unwrap_or(0) as usize;
    let mut indices: Vec<u16> = (0..count.min(1024)).filter_map(|i| u16_at(d, ls + 6 + i * 2)).collect();
    if req != 0xFFFF {
        indices.push(req);
    }
    let has_coords = coords.iter().any(|&c| c != 0.0);
    for f in feats {
        if f.value == 0 {
            continue;
        }
        for &fi in &indices {
            if fi >= nfeat {
                continue;
            }
            let r = fl + 2 + fi as usize * 6;
            if tag_at(d, r) != Some(f.tag) {
                continue;
            }
            let mut fo = off16(d, fl, r + 4);
            if has_coords && let Some(alt) = feature_variation(d, coords, fi) {
                fo = Some(alt);
            }
            let Some(fo) = fo else { continue };
            let lc = u16_at(d, fo + 2).unwrap_or(0) as usize;
            for k in 0..lc.min(1024) {
                if let Some(li) = u16_at(d, fo + 4 + k * 2) {
                    out.push(PlannedLookup { index: li, mask: f.mask, value: f.value, stage: f.stage });
                }
            }
        }
    }
    out.sort_by_key(|l| (l.stage, l.index));
    // Una consulta en la misma fase se aplica una vez, uniendo mascaras.
    let mut merged: Vec<PlannedLookup> = Vec::with_capacity(out.len());
    for l in out {
        if let Some(last) = merged.last_mut()
            && last.stage == l.stage
            && last.index == l.index
        {
            last.mask |= l.mask;
            continue;
        }
        merged.push(l);
    }
    merged
}

/// Contexto de aplicacion compartido.
pub struct Ctx<'a> {
    pub d: &'a [u8],
    pub lookup_list: usize,
    pub gdef: Gdef<'a>,
    pub coords: &'a [f32],
}

/// Siguiente glifo no omitido a partir de `i` (exclusivo).
pub fn next_unskipped(buf: &Buffer, ctx: &Ctx, flags: &LookupFlags, i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < buf.info.len() {
        if !flags.skip(&ctx.gdef, &buf.info[j]) {
            return Some(j);
        }
        j += 1;
    }
    None
}

pub fn prev_unskipped(buf: &Buffer, ctx: &Ctx, flags: &LookupFlags, i: usize) -> Option<usize> {
    let mut j = i;
    while j > 0 {
        j -= 1;
        if !flags.skip(&ctx.gdef, &buf.info[j]) {
            return Some(j);
        }
    }
    None
}

/// Como se compara un elemento de secuencia.
#[derive(Clone, Copy)]
pub enum SeqKind {
    Glyph,
    Class(usize),
    Coverage(usize),
}

pub fn seq_match(d: &[u8], kind: SeqKind, value_at: usize, g: u16) -> bool {
    match kind {
        SeqKind::Glyph => u16_at(d, value_at) == Some(g),
        SeqKind::Class(cd) => u16_at(d, value_at).is_some_and(|c| class_def(d, cd, g) == c),
        SeqKind::Coverage(base) => off16(d, base, value_at).is_some_and(|c| coverage(d, c, g).is_some()),
    }
}

/// Une los clusters de [a, b] al minimo.
pub fn merge_clusters(buf: &mut Buffer, a: usize, b: usize) {
    if a >= b || b >= buf.info.len() {
        return;
    }
    let m = buf.info[a..=b].iter().map(|g| g.cluster).min().unwrap_or(0);
    for g in &mut buf.info[a..=b] {
        g.cluster = m;
    }
}

/// Contexto (formato 1/2/3) y encadenado: datos de una regla candidata.
pub struct Rule {
    pub backtrack: Vec<(SeqKind, usize)>,
    pub input: Vec<(SeqKind, usize)>,
    pub lookahead: Vec<(SeqKind, usize)>,
    pub records: usize,
    pub record_count: usize,
}

/// Intenta casar una regla en `i`; devuelve posiciones de la entrada.
pub fn match_rule(buf: &Buffer, ctx: &Ctx, flags: &LookupFlags, i: usize, r: &Rule) -> Option<Vec<usize>> {
    let mut pos = Vec::with_capacity(r.input.len() + 1);
    pos.push(i);
    let mut j = i;
    for &(k, at) in &r.input {
        j = next_unskipped(buf, ctx, flags, j)?;
        if !seq_match(ctx.d, k, at, buf.info[j].glyph) {
            return None;
        }
        pos.push(j);
    }
    let mut b = i;
    for &(k, at) in &r.backtrack {
        b = prev_unskipped(buf, ctx, flags, b)?;
        if !seq_match(ctx.d, k, at, buf.info[b].glyph) {
            return None;
        }
    }
    let mut l = j;
    for &(k, at) in &r.lookahead {
        l = next_unskipped(buf, ctx, flags, l)?;
        if !seq_match(ctx.d, k, at, buf.info[l].glyph) {
            return None;
        }
    }
    Some(pos)
}

/// Enumera reglas de subtablas contextuales (tipos 5/6 GSUB, 7/8 GPOS) aplicables a `g`.
/// Llama a `f` con cada regla hasta que devuelva true.
pub fn for_each_context_rule(d: &[u8], sub: usize, chained: bool, buf: &Buffer, i: usize, f: &mut dyn FnMut(&Rule) -> bool) -> Option<bool> {
    let g = buf.info[i].glyph;
    let fmt = u16_at(d, sub)?;
    match (chained, fmt) {
        (false, 1) => {
            let ci = coverage(d, off16(d, sub, sub + 2)?, g)?;
            let n = u16_at(d, sub + 4)?;
            if ci >= n {
                return Some(false);
            }
            let rs = off16(d, sub, sub + 6 + ci as usize * 2)?;
            let rc = u16_at(d, rs)? as usize;
            for k in 0..rc {
                let Some(ro) = off16(d, rs, rs + 2 + k * 2) else { continue };
                let gc = u16_at(d, ro)? as usize;
                let lc = u16_at(d, ro + 2)? as usize;
                if gc == 0 {
                    continue;
                }
                let input = (1..gc).map(|x| (SeqKind::Glyph, ro + 4 + (x - 1) * 2)).collect();
                let rule = Rule { backtrack: vec![], input, lookahead: vec![], records: ro + 4 + (gc - 1) * 2, record_count: lc };
                if f(&rule) {
                    return Some(true);
                }
            }
            Some(false)
        }
        (false, 2) => {
            coverage(d, off16(d, sub, sub + 2)?, g)?;
            let cd = off16(d, sub, sub + 4)?;
            let n = u16_at(d, sub + 6)?;
            let c = class_def(d, cd, g);
            if c >= n {
                return Some(false);
            }
            let Some(rs) = off16(d, sub, sub + 8 + c as usize * 2) else { return Some(false) };
            let rc = u16_at(d, rs)? as usize;
            for k in 0..rc {
                let Some(ro) = off16(d, rs, rs + 2 + k * 2) else { continue };
                let gc = u16_at(d, ro)? as usize;
                let lc = u16_at(d, ro + 2)? as usize;
                if gc == 0 {
                    continue;
                }
                let input = (1..gc).map(|x| (SeqKind::Class(cd), ro + 4 + (x - 1) * 2)).collect();
                let rule = Rule { backtrack: vec![], input, lookahead: vec![], records: ro + 4 + (gc - 1) * 2, record_count: lc };
                if f(&rule) {
                    return Some(true);
                }
            }
            Some(false)
        }
        (false, 3) => {
            let gc = u16_at(d, sub + 2)? as usize;
            let lc = u16_at(d, sub + 4)? as usize;
            if gc == 0 {
                return Some(false);
            }
            let c0 = off16(d, sub, sub + 6)?;
            coverage(d, c0, g)?;
            let input = (1..gc).map(|x| (SeqKind::Coverage(sub), sub + 6 + x * 2)).collect();
            let rule = Rule { backtrack: vec![], input, lookahead: vec![], records: sub + 6 + gc * 2, record_count: lc };
            Some(f(&rule))
        }
        (true, 1) => {
            let ci = coverage(d, off16(d, sub, sub + 2)?, g)?;
            let n = u16_at(d, sub + 4)?;
            if ci >= n {
                return Some(false);
            }
            let Some(rs) = off16(d, sub, sub + 6 + ci as usize * 2) else { return Some(false) };
            let rc = u16_at(d, rs)? as usize;
            for k in 0..rc {
                let Some(ro) = off16(d, rs, rs + 2 + k * 2) else { continue };
                let Some(rule) = chain_rule(d, ro, |_| SeqKind::Glyph, |_| SeqKind::Glyph, |_| SeqKind::Glyph) else { continue };
                if f(&rule) {
                    return Some(true);
                }
            }
            Some(false)
        }
        (true, 2) => {
            coverage(d, off16(d, sub, sub + 2)?, g)?;
            let bcd = off16(d, sub, sub + 4).unwrap_or(usize::MAX);
            let icd = off16(d, sub, sub + 6)?;
            let lcd = off16(d, sub, sub + 8).unwrap_or(usize::MAX);
            let n = u16_at(d, sub + 10)?;
            let c = class_def(d, icd, g);
            if c >= n {
                return Some(false);
            }
            let Some(rs) = off16(d, sub, sub + 12 + c as usize * 2) else { return Some(false) };
            let rc = u16_at(d, rs)? as usize;
            for k in 0..rc {
                let Some(ro) = off16(d, rs, rs + 2 + k * 2) else { continue };
                let Some(rule) = chain_rule(d, ro, |_| SeqKind::Class(bcd), |_| SeqKind::Class(icd), |_| SeqKind::Class(lcd)) else { continue };
                if f(&rule) {
                    return Some(true);
                }
            }
            Some(false)
        }
        (true, 3) => {
            let mut p = sub + 2;
            let bc = u16_at(d, p)? as usize;
            let backtrack = (0..bc).map(|x| (SeqKind::Coverage(sub), p + 2 + x * 2)).collect();
            p += 2 + bc * 2;
            let ic = u16_at(d, p)? as usize;
            if ic == 0 {
                return Some(false);
            }
            let c0 = off16(d, sub, p + 2)?;
            coverage(d, c0, g)?;
            let input = (1..ic).map(|x| (SeqKind::Coverage(sub), p + 2 + x * 2)).collect();
            p += 2 + ic * 2;
            let lc = u16_at(d, p)? as usize;
            let lookahead = (0..lc).map(|x| (SeqKind::Coverage(sub), p + 2 + x * 2)).collect();
            p += 2 + lc * 2;
            let rcount = u16_at(d, p)? as usize;
            let rule = Rule { backtrack, input, lookahead, records: p + 2, record_count: rcount };
            Some(f(&rule))
        }
        _ => Some(false),
    }
}

fn chain_rule(d: &[u8], ro: usize, b: impl Fn(usize) -> SeqKind, i: impl Fn(usize) -> SeqKind, l: impl Fn(usize) -> SeqKind) -> Option<Rule> {
    let mut p = ro;
    let bc = u16_at(d, p)? as usize;
    let backtrack = (0..bc).map(|x| (b(x), p + 2 + x * 2)).collect();
    p += 2 + bc * 2;
    let ic = u16_at(d, p)? as usize;
    if ic == 0 {
        return None;
    }
    let input = (1..ic).map(|x| (i(x), p + 2 + (x - 1) * 2)).collect();
    p += 2 + (ic - 1) * 2;
    let lc = u16_at(d, p)? as usize;
    let lookahead = (0..lc).map(|x| (l(x), p + 2 + x * 2)).collect();
    p += 2 + lc * 2;
    let rc = u16_at(d, p)? as usize;
    Some(Rule { backtrack, input, lookahead, records: p + 2, record_count: rc })
}
