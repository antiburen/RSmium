//! `Intl.Segmenter`: limites de grafemas, palabras y frases de UAX 29 sobre cadenas UTF-16.
//!
//! Las tablas de propiedades salen de la UCD y van en los datos de `Intl`. El crate de texto
//! tiene las suyas para grafemas y palabras, pero este motor no depende de ningun otro crate,
//! trabaja con unidades UTF-16 (y sustitutos sueltos) y necesita ademas las de frases, asi que
//! lleva una copia compacta (unos 20 KiB) que solo se toca si la pagina segmenta texto.
//! Sin diccionarios: en chino, japones o tailandes cada caracter sin regla es un segmento.

use super::data;
use super::*;

pub(crate) struct Segmenter {
    pub locale: String,
    /// 0 grafemas, 1 palabras, 2 frases.
    pub granularity: u8,
}

const GRANULARITIES: [&str; 3] = ["grapheme", "word", "sentence"];

// Valores de las tablas (los mismos indices que en el generador).
mod g {
    pub const CR: u8 = 1;
    pub const LF: u8 = 2;
    pub const CONTROL: u8 = 3;
    pub const EXTEND: u8 = 4;
    pub const ZWJ: u8 = 5;
    pub const RI: u8 = 6;
    pub const PREPEND: u8 = 7;
    pub const SPACING: u8 = 8;
    pub const L: u8 = 9;
    pub const V: u8 = 10;
    pub const T: u8 = 11;
    pub const LV: u8 = 12;
    pub const LVT: u8 = 13;
}
mod w {
    pub const CR: u8 = 1;
    pub const LF: u8 = 2;
    pub const NEWLINE: u8 = 3;
    pub const EXTEND: u8 = 4;
    pub const ZWJ: u8 = 5;
    pub const RI: u8 = 6;
    pub const FORMAT: u8 = 7;
    pub const KATAKANA: u8 = 8;
    pub const HEBREW: u8 = 9;
    pub const ALETTER: u8 = 10;
    pub const SQ: u8 = 11;
    pub const DQ: u8 = 12;
    pub const MIDNUMLET: u8 = 13;
    pub const MIDLETTER: u8 = 14;
    pub const MIDNUM: u8 = 15;
    pub const NUMERIC: u8 = 16;
    pub const EXTENDNUMLET: u8 = 17;
    pub const WSEG: u8 = 18;
}
mod s {
    pub const CR: u8 = 1;
    pub const LF: u8 = 2;
    pub const EXTEND: u8 = 3;
    pub const SEP: u8 = 4;
    pub const FORMAT: u8 = 5;
    pub const SP: u8 = 6;
    pub const LOWER: u8 = 7;
    pub const UPPER: u8 = 8;
    pub const OLETTER: u8 = 9;
    pub const NUMERIC: u8 = 10;
    pub const ATERM: u8 = 11;
    pub const SCONTINUE: u8 = 12;
    pub const STERM: u8 = 13;
    pub const CLOSE: u8 = 14;
}

fn grapheme_end(v: View<'_>, start: usize) -> usize {
    let t = data::table("seg.g").bytes();
    let Some((c, n)) = v.code_point(start) else { return start };
    let mut i = start + n;
    let mut raw = data::run_value(t, c);
    let mut prev = raw & 15;
    let mut ri = usize::from(prev == g::RI);
    // 1: pictograma (mas Extend); 2: seguido de ZWJ.
    let mut emoji = u8::from(raw & 16 != 0);
    // 1: consonante (mas Extend); 2: con enlazador.
    let mut conj = u8::from(raw >> 5 & 3 == 2);
    while let Some((c, n)) = v.code_point(i) {
        raw = data::run_value(t, c);
        let cur = raw & 15;
        let incb = raw >> 5 & 3;
        let brk = if prev == g::CR && cur == g::LF {
            false
        } else if matches!(prev, g::CONTROL | g::CR | g::LF) || matches!(cur, g::CONTROL | g::CR | g::LF) {
            true
        } else {
            let hangul = (prev == g::L && matches!(cur, g::L | g::V | g::LV | g::LVT))
                || (matches!(prev, g::LV | g::V) && matches!(cur, g::V | g::T))
                || (matches!(prev, g::LVT | g::T) && cur == g::T);
            let joined = matches!(cur, g::EXTEND | g::ZWJ | g::SPACING) || prev == g::PREPEND;
            let flag = prev == g::RI && cur == g::RI && ri % 2 == 1;
            !(hangul || joined || flag || (conj == 2 && incb == 2) || (emoji == 2 && raw & 16 != 0))
        };
        if brk {
            return i;
        }
        ri = if cur == g::RI { ri + 1 } else { 0 };
        emoji = if raw & 16 != 0 || (emoji == 1 && cur == g::EXTEND) {
            1
        } else if emoji == 1 && cur == g::ZWJ {
            2
        } else {
            0
        };
        conj = if incb == 2 {
            1
        } else if conj > 0 && incb == 1 {
            2
        } else if conj > 0 && incb == 3 {
            conj
        } else {
            0
        };
        prev = cur;
        i += n;
    }
    i
}

fn word_end(v: View<'_>, start: usize) -> usize {
    let t = data::table("seg.w").bytes();
    let class = |i: usize| v.code_point(i).map(|(c, n)| (data::run_value(t, c), n));
    let skip = |c: u8| matches!(c & 31, w::EXTEND | w::FORMAT | w::ZWJ);
    // Clase efectiva siguiente a partir de `i`, saltando Extend, Format y ZWJ.
    let next_effective = |mut i: usize| loop {
        match class(i) {
            Some((c, n)) if skip(c) => i += n,
            Some((c, _)) => return c & 31,
            None => return 0,
        }
    };
    let Some((first, n)) = class(start) else { return start };
    let mut i = start + n;
    let mut raw = first;
    let (mut prev, mut before) = (first & 31, 0u8);
    let mut ri = usize::from(prev == w::RI);
    let ah = |c: u8| matches!(c, w::ALETTER | w::HEBREW);
    let mid_letter = |c: u8| matches!(c, w::MIDLETTER | w::MIDNUMLET | w::SQ);
    let mid_num = |c: u8| matches!(c, w::MIDNUM | w::MIDNUMLET | w::SQ);
    while let Some((c, n)) = class(i) {
        let cur = c & 31;
        let last = raw & 31;
        if last == w::CR && cur == w::LF {
        } else if matches!(last, w::NEWLINE | w::CR | w::LF) || matches!(cur, w::NEWLINE | w::CR | w::LF) {
            return i;
        } else if (last == w::ZWJ && c & 32 != 0) || (last == w::WSEG && cur == w::WSEG) {
        } else if skip(c) {
            raw = c;
            i += n;
            continue;
        } else {
            let next = || next_effective(i + n);
            let keep = (ah(prev) && ah(cur))
                || (ah(prev) && mid_letter(cur) && ah(next()))
                || (ah(before) && mid_letter(prev) && ah(cur))
                || (prev == w::HEBREW && cur == w::SQ)
                || (prev == w::HEBREW && cur == w::DQ && next() == w::HEBREW)
                || (before == w::HEBREW && prev == w::DQ && cur == w::HEBREW)
                || (matches!(prev, w::NUMERIC | w::ALETTER | w::HEBREW) && cur == w::NUMERIC)
                || (prev == w::NUMERIC && ah(cur))
                || (before == w::NUMERIC && mid_num(prev) && cur == w::NUMERIC)
                || (prev == w::NUMERIC && mid_num(cur) && next() == w::NUMERIC)
                || (prev == w::KATAKANA && cur == w::KATAKANA)
                || (matches!(prev, w::ALETTER | w::HEBREW | w::NUMERIC | w::KATAKANA | w::EXTENDNUMLET) && cur == w::EXTENDNUMLET)
                || (prev == w::EXTENDNUMLET && matches!(cur, w::ALETTER | w::HEBREW | w::NUMERIC | w::KATAKANA))
                || (prev == w::RI && cur == w::RI && ri % 2 == 1);
            if !keep {
                return i;
            }
        }
        ri = if cur == w::RI { ri + 1 } else { 0 };
        before = prev;
        prev = cur;
        raw = c;
        i += n;
    }
    i
}

fn sentence_end(v: View<'_>, start: usize) -> usize {
    let t = data::table("seg.s").bytes();
    let class = |i: usize| v.code_point(i).map(|(c, n)| (data::run_value(t, c), n));
    let para = |c: u8| matches!(c, s::SEP | s::CR | s::LF);
    let Some((first, n)) = class(start) else { return start };
    let mut i = start + n;
    let mut raw = first;
    let mut prev = first;
    // Terminador pendiente: (es ATerm, fase 0 nada, 1 Close, 2 Sp; clase anterior al terminador).
    let mut term: Option<(bool, u8, u8)> = match first {
        s::ATERM => Some((true, 0, 0)),
        s::STERM => Some((false, 0, 0)),
        _ => None,
    };
    while let Some((cur, n)) = class(i) {
        if raw == s::CR && cur == s::LF {
            raw = cur;
            i += n;
            continue;
        }
        if para(raw) {
            return i;
        }
        if matches!(cur, s::EXTEND | s::FORMAT) {
            raw = cur;
            i += n;
            continue;
        }
        if let Some((aterm, phase, before)) = term {
            let keep = (aterm && phase == 0 && cur == s::NUMERIC)
                || (aterm && phase == 0 && matches!(before, s::UPPER | s::LOWER) && cur == s::UPPER)
                || (aterm && {
                    // SB8: sigue en minuscula tras caracteres que no deciden.
                    let mut j = i;
                    loop {
                        match class(j) {
                            Some((c, m)) if !matches!(c, s::OLETTER | s::UPPER | s::LOWER | s::SEP | s::CR | s::LF | s::ATERM | s::STERM) => j += m,
                            Some((c, _)) => break c == s::LOWER,
                            None => break false,
                        }
                    }
                })
                || matches!(cur, s::SCONTINUE | s::ATERM | s::STERM)
                || (phase <= 1 && (cur == s::CLOSE || cur == s::SP || para(cur)))
                || (cur == s::SP || para(cur));
            if !keep {
                return i;
            }
        }
        term = match (cur, term) {
            (s::ATERM, _) => Some((true, 0, prev)),
            (s::STERM, _) => Some((false, 0, prev)),
            (s::CLOSE, Some((a, p, b))) if p <= 1 => Some((a, 1, b)),
            (s::SP, Some((a, _, b))) => Some((a, 2, b)),
            (c, Some((a, _, b))) if para(c) => Some((a, 3, b)),
            _ => None,
        };
        prev = cur;
        raw = cur;
        i += n;
    }
    i
}

/// Fin del segmento que empieza en `start` (unidades UTF-16).
pub(crate) fn segment_end(v: View<'_>, start: usize, granularity: u8) -> usize {
    let e = match granularity {
        0 => grapheme_end(v, start),
        1 => word_end(v, start),
        _ => sentence_end(v, start),
    };
    e.max(start + 1).min(v.len().max(start))
}

fn word_like(v: View<'_>, a: usize, b: usize) -> bool {
    let t = data::table("seg.w").bytes();
    let mut i = a;
    while i < b {
        let Some((c, n)) = v.code_point(i) else { break };
        if matches!(data::run_value(t, c) & 31, w::ALETTER | w::HEBREW | w::NUMERIC | w::KATAKANA | w::EXTENDNUMLET) || crate::unicode::is_letter(c) {
            return true;
        }
        i += n;
    }
    false
}

fn this_segmenter(rt: &mut Runtime, v: Value) -> Res<Rc<Segmenter>> {
    match rt.intl_state(v) {
        Some(State::Segmenter(s)) => Ok(s.clone()),
        _ => Err(rt.type_err("Intl.Segmenter method called on incompatible receiver")),
    }
}

fn ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Intl.Segmenter requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlSegmenter)?;
    let requested = rt.canonical_locales(rt.arg(&a, 0))?;
    let o = rt.opts_object(rt.arg(&a, 1))?;
    rt.opt_matcher(o)?;
    let r = rt.resolve_locale(&requested, &mut []);
    let gran = rt.opt_enum_or(o, "granularity", &GRANULARITIES, "grapheme")?;
    let granularity = GRANULARITIES.iter().position(|x| *x == gran).unwrap_or(0) as u8;
    Ok(Value::obj(rt.intl_object(proto, State::Segmenter(Rc::new(Segmenter { locale: r.locale, granularity })))))
}

fn resolved_options(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = this_segmenter(rt, a.this)?;
    let props = [("locale", rt.str(&s.locale)), ("granularity", rt.str(GRANULARITIES[s.granularity as usize % 3]))];
    rt.plain(&props)
}

fn segment(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = this_segmenter(rt, a.this)?;
    let text = rt.to_string(rt.arg(&a, 0))?;
    let proto = Value::obj(rt.proto(P::IntlSegments));
    let o = rt.intl_object(proto, State::Segments(s.granularity));
    if let Kind::Intl(d) = &mut rt.heap.obj_mut(o).kind {
        d.held = text;
    }
    Ok(Value::obj(o))
}

/// Objeto `{ segment, index, input, isWordLike }` del segmento [a, b).
fn segment_object(rt: &mut Runtime, text: Value, s: &Str, a: usize, b: usize, granularity: u8) -> Res<Value> {
    let seg = rt.substr(s, a, b);
    let mut props = vec![("segment", seg), ("index", Value::number(a as f64)), ("input", text)];
    if granularity == 1 {
        props.push(("isWordLike", Value::boolean(word_like(s.view(), a, b))));
    }
    rt.plain(&props)
}

fn held(rt: &mut Runtime, v: Value) -> Option<(Value, &State)> {
    match v.as_obj().map(|o| &rt.heap.obj(o).kind) {
        Some(Kind::Intl(d)) => Some((d.held, &d.state)),
        _ => None,
    }
}

fn containing(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some((text, &State::Segments(gran))) = held(rt, a.this) else { return Err(rt.type_err("Segments method called on incompatible receiver")) };
    let s = rt.to_str(text)?;
    let n = rt.to_integer(rt.arg(&a, 0))?;
    if n < 0.0 || n >= s.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let n = n as usize;
    rt.work(n + 16)?;
    let mut start = 0;
    loop {
        let end = segment_end(s.view(), start, gran);
        if n < end || end <= start {
            return segment_object(rt, text, &s, start, end, gran);
        }
        start = end;
    }
}

fn segments_iterator(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some((text, &State::Segments(gran))) = held(rt, a.this) else { return Err(rt.type_err("Segments method called on incompatible receiver")) };
    let proto = Value::obj(rt.proto(P::IntlSegmentIter));
    let o = rt.intl_object(proto, State::SegmentIter(gran, 0));
    if let Kind::Intl(d) = &mut rt.heap.obj_mut(o).kind {
        d.held = text;
    }
    Ok(Value::obj(o))
}

fn iterator_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some((text, &State::SegmentIter(gran, pos))) = held(rt, a.this) else {
        return Err(rt.type_err("Segment iterator method called on incompatible receiver"));
    };
    let s = rt.to_str(text)?;
    if pos >= s.len() {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    let end = segment_end(s.view(), pos, gran);
    rt.work(end - pos + 8)?;
    if let Some(Kind::Intl(d)) = a.this.as_obj().map(|o| &mut rt.heap.obj_mut(o).kind) {
        d.state = State::SegmentIter(gran, end);
    }
    let v = segment_object(rt, text, &s, pos, end, gran)?;
    Ok(rt.iter_result(v, false))
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlSegmenter);
    rt.intl_ctor(intl, "Segmenter", 0, ctor, p);
    rt.method(p, "segment", 1, segment);
    rt.method(p, "resolvedOptions", 0, resolved_options);
    rt.tag(p, "Intl.Segmenter");

    let p = rt.proto(P::IntlSegments);
    rt.method(p, "containing", 1, containing);
    rt.method_key(p, sym::ITERATOR, "[Symbol.iterator]", 0, segments_iterator);

    let p = rt.proto(P::IntlSegmentIter);
    let iter_proto = Value::obj(rt.proto(P::Iterator));
    rt.heap.obj_mut(p).proto = iter_proto.into();
    rt.method(p, "next", 0, iterator_next);
    rt.tag(p, "Segmenter String Iterator");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str, gran: u8) -> Vec<String> {
        let s = Str::from_utf8(text);
        let mut out = Vec::new();
        let mut i = 0;
        while i < s.len() {
            let e = segment_end(s.view(), i, gran);
            out.push(s.sub(i, e).view().to_utf8());
            i = e;
        }
        out
    }

    #[test]
    fn samples() {
        assert_eq!(split("e\u{301}🇪🇸🇫🇷👨‍👩‍👧\r\nक्षि", 0), ["e\u{301}", "🇪🇸", "🇫🇷", "👨‍👩‍👧", "\r\n", "क्षि"]);
        assert_eq!(split("Hola, ¿qué tal? can't 3,5 a_b", 1), ["Hola", ",", " ", "¿", "qué", " ", "tal", "?", " ", "can't", " ", "3,5", " ", "a_b"]);
        assert_eq!(split("Hola. ¿Qué tal? Bien (creo). Vale el Sr. lopez... fin", 2), ["Hola. ", "¿Qué tal? ", "Bien (creo). ", "Vale el Sr. lopez... fin"]);
    }

    /// Conformidad con los archivos de prueba de la UCD, si se indica donde estan.
    #[test]
    fn ucd_break_tests() {
        let Some(dir) = std::env::var_os("RSM_UCD_DIR") else { return };
        for (file, gran) in [("GraphemeBreakTest.txt", 0u8), ("WordBreakTest.txt", 1), ("SentenceBreakTest.txt", 2)] {
            let text = std::fs::read_to_string(std::path::Path::new(&dir).join(file)).unwrap();
            let (mut ok, mut total) = (0, 0);
            for line in text.lines() {
                let line = line.split('#').next().unwrap().trim();
                if line.is_empty() {
                    continue;
                }
                let mut units: Vec<u16> = Vec::new();
                let mut want = Vec::new();
                for tok in line.split_whitespace() {
                    match tok {
                        "÷" => want.push(units.len()),
                        "×" => {}
                        cp => {
                            let c = char::from_u32(u32::from_str_radix(cp, 16).unwrap());
                            match c {
                                Some(c) => units.extend(c.encode_utf16(&mut [0; 2]).iter()),
                                None => units.push(u32::from_str_radix(cp, 16).unwrap() as u16),
                            }
                        }
                    }
                }
                let s = Str::from_u16(&units);
                let mut got = vec![0];
                let mut i = 0;
                while i < s.len() {
                    i = segment_end(s.view(), i, gran);
                    got.push(i);
                }
                total += 1;
                if got == want {
                    ok += 1;
                } else if std::env::var_os("RSM_UCD_VERBOSE").is_some() {
                    eprintln!("{file}: {line}\n  {got:?} != {want:?}");
                }
            }
            assert_eq!(ok, total, "{file}");
        }
    }
}
