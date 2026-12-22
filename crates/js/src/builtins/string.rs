//! String.

use super::iter::IT_STRING;
use super::*;

impl Runtime {
    /// `this` como cadena (RequireObjectCoercible + ToString).
    pub(crate) fn this_str(&mut self, a: &Args, method: &str) -> Res<Str> {
        if a.this.is_nullish() {
            return Err(self.type_err(&format!("String.prototype.{method} called on null or undefined")));
        }
        self.to_str(a.this)
    }
    /// Subcadena como valor nuevo (o la propia cadena si abarca todo).
    pub(crate) fn substr(&mut self, s: &Str, a: usize, b: usize) -> Value {
        if a >= b {
            return Value::str(sk(atom::EMPTY));
        }
        self.heap.charge(if b - a > 22 { b - a } else { 0 });
        self.new_string(s.sub(a, b))
    }

    /// GetSubstitution: expande `$1`, `$&`, `$<nombre>`... en un reemplazo.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn substitution(
        &mut self,
        out: &mut StrBuf,
        matched: View<'_>,
        s: View<'_>,
        pos: usize,
        caps: &[Value],
        groups: Value,
        tpl: View<'_>,
    ) -> Res<()> {
        let n = tpl.len();
        let mut i = 0;
        let tail = (pos + matched.len()).min(s.len());
        while i < n {
            let c = tpl.at(i).unwrap_or(0);
            if c != 36 || i + 1 >= n {
                out.push(c);
                i += 1;
                continue;
            }
            let d = tpl.at(i + 1).unwrap_or(0);
            match d {
                36 => {
                    out.push(36);
                    i += 2;
                }
                38 => {
                    out.push_view(matched);
                    i += 2;
                }
                96 => {
                    out.push_view(s.slice(0, pos.min(s.len())));
                    i += 2;
                }
                39 => {
                    out.push_view(s.slice(tail, s.len()));
                    i += 2;
                }
                48..=57 => {
                    let d1 = (d - 48) as usize;
                    let d2 = tpl.at(i + 2).filter(|c| (48..58).contains(c)).map(|c| (c - 48) as usize);
                    let (idx, used) = match d2 {
                        Some(x) if d1 * 10 + x >= 1 && d1 * 10 + x <= caps.len() => (d1 * 10 + x, 3),
                        _ if d1 >= 1 && d1 <= caps.len() => (d1, 2),
                        _ => (0, 0),
                    };
                    if idx == 0 {
                        out.push(36);
                        i += 1;
                        continue;
                    }
                    let v = caps[idx - 1];
                    if !v.is_undefined() {
                        let t = self.to_str(v)?;
                        out.push_str(&t);
                    }
                    i += used;
                }
                60 if !groups.is_undefined() => {
                    let Some(end) = (i + 2..n).find(|&k| tpl.at(k) == Some(62)) else {
                        out.push(36);
                        i += 1;
                        continue;
                    };
                    let name = Str::from_u16(&tpl.slice(i + 2, end).to_units());
                    let key = self.key_of_str(name);
                    let v = self.get_v(groups, key)?;
                    if !v.is_undefined() {
                        let t = self.to_str(v)?;
                        out.push_str(&t);
                    }
                    i = end + 1;
                }
                _ => {
                    out.push(36);
                    i += 1;
                }
            }
        }
        Ok(())
    }
}

fn string_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = if a.argc == 0 {
        Value::str(sk(atom::EMPTY))
    } else {
        let v = rt.arg(&a, 0);
        match v.v() {
            V::Sym(s) if a.new_target.is_empty() => return super::symbol::symbol_descriptive(rt, s),
            _ => rt.to_string(v)?,
        }
    };
    if a.new_target.is_empty() {
        return Ok(s);
    }
    let proto = rt.proto_from_ctor(a.new_target, P::String)?;
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::Prim(s))))
}
fn from_char_code(rt: &mut Runtime, a: Args) -> Res<Value> {
    let mut b = StrBuf::with_capacity(a.argc as usize);
    for i in 0..a.argc as usize {
        let n = rt.to_uint32(rt.arg(&a, i))?;
        b.push(n as u16);
    }
    rt.finish_buf(b)
}
fn from_code_point(rt: &mut Runtime, a: Args) -> Res<Value> {
    let mut b = StrBuf::with_capacity(a.argc as usize);
    for i in 0..a.argc as usize {
        let n = rt.to_number(rt.arg(&a, i))?;
        if n.trunc() != n || !(0.0..=1114111.0).contains(&n) {
            let s = crate::numconv::num_to_string(n);
            return Err(rt.range_err(&format!("Invalid code point {s}")));
        }
        b.push_char(n as u32);
    }
    rt.finish_buf(b)
}
fn raw(rt: &mut Runtime, a: Args) -> Res<Value> {
    let cooked = rt.to_object(rt.arg(&a, 0))?;
    let r = rt.get_o(cooked, atom::RAW)?;
    let raw = rt.to_object(r)?;
    let len = rt.length_of(raw)?;
    let mut b = StrBuf::new();
    for i in 0..len {
        let v = rt.elem(raw, i)?;
        b.push_str(&rt.to_str(v)?);
        if i + 1 < len && i + 1 < a.argc as usize {
            let s = rt.to_str(rt.arg(&a, i + 1))?;
            b.push_str(&s);
        }
        rt.check_str_len(b.len())?;
    }
    rt.finish_buf(b)
}

fn this_string_value(rt: &mut Runtime, v: Value) -> Res<Value> {
    match v.v() {
        V::Str(_) => Ok(v),
        V::Obj(o) => match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.is_string() => Ok(p),
            _ => Err(rt.type_err("String.prototype.valueOf requires that 'this' be a String")),
        },
        _ => Err(rt.type_err("String.prototype.valueOf requires that 'this' be a String")),
    }
}
fn value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    this_string_value(rt, a.this)
}

/// at (0), charAt (1), charCodeAt (2), codePointAt (3).
fn char_at(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = rt.this_str(&a, "charAt")?;
    let len = s.len() as f64;
    let mut i = rt.to_integer(rt.arg(&a, 0))?;
    if which == 0 && i < 0.0 {
        i += len;
    }
    if i < 0.0 || i >= len {
        return Ok(match which {
            0 | 3 => Value::UNDEFINED,
            1 => Value::str(sk(atom::EMPTY)),
            _ => Value::number(f64::NAN),
        });
    }
    let i = i as usize;
    let c = s.at(i).unwrap_or(0);
    Ok(match which {
        0 | 1 => rt.char_str(c),
        2 => Value::int(c as i32),
        _ => Value::number(s.view().code_point(i).map_or(0, |x| x.0) as f64),
    })
}
fn concat(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.this.is_nullish() {
        return Err(rt.type_err("String.prototype.concat called on null or undefined"));
    }
    let mut acc = rt.to_string(a.this)?;
    for i in 0..a.argc as usize {
        let s = rt.to_string(rt.arg(&a, i))?;
        if let (Some(x), Some(y)) = (acc.as_str(), s.as_str()) {
            acc = rt.concat(x, y)?;
        }
    }
    Ok(acc)
}
fn is_regexp(rt: &mut Runtime, v: Value) -> Res<bool> {
    let Some(o) = v.as_obj() else { return Ok(false) };
    let m = rt.get_o(o, sym::MATCH)?;
    if !m.is_undefined() {
        return Ok(rt.truthy(m));
    }
    Ok(matches!(rt.heap.obj(o).kind, Kind::RegExp(_)))
}
/// includes (0), startsWith (1), endsWith (2).
fn includes(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let name = ["includes", "startsWith", "endsWith"][which as usize];
    let s = rt.this_str(&a, name)?;
    let p = rt.arg(&a, 0);
    if is_regexp(rt, p)? {
        return Err(rt.type_err(&format!("First argument to String.prototype.{name} must not be a regular expression")));
    }
    let p = rt.to_str(p)?;
    let len = s.len();
    let (sv, pv) = (s.view(), p.view());
    Ok(Value::boolean(match which {
        0 => {
            let from = rt.rel_clamp(rt.arg(&a, 1), len, 0)?;
            sv.find(pv, from).is_some()
        }
        1 => {
            let from = rt.rel_clamp(rt.arg(&a, 1), len, 0)?;
            sv.matches_at(pv, from)
        }
        _ => {
            let end = rt.rel_clamp(rt.arg(&a, 1), len, len)?;
            end >= pv.len() && sv.matches_at(pv, end - pv.len())
        }
    }))
}
impl Runtime {
    /// Posicion entera acotada a 0..=len (sin indices negativos relativos).
    pub(crate) fn rel_clamp(&mut self, v: Value, len: usize, default: usize) -> Res<usize> {
        if v.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(v)?;
        Ok(n.clamp(0.0, len as f64) as usize)
    }
}
fn index_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "indexOf")?;
    let p = rt.to_str(rt.arg(&a, 0))?;
    let from = rt.rel_clamp(rt.arg(&a, 1), s.len(), 0)?;
    rt.work(s.len())?;
    Ok(s.view().find(p.view(), from).map_or(Value::int(-1), |i| Value::number(i as f64)))
}
fn last_index_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "lastIndexOf")?;
    let p = rt.to_str(rt.arg(&a, 0))?;
    let n = rt.to_number(rt.arg(&a, 1))?;
    let from = if n.is_nan() { s.len() } else { n.trunc().clamp(0.0, s.len() as f64) as usize };
    rt.work(s.len())?;
    Ok(s.view().rfind(p.view(), from).map_or(Value::int(-1), |i| Value::number(i as f64)))
}
fn locale_compare(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "localeCompare")?;
    let t = rt.to_str(rt.arg(&a, 0))?;
    let o = crate::intl::collator::locale_compare(rt, &s, &t, rt.arg(&a, 1), rt.arg(&a, 2))?;
    Ok(Value::int(o as i32))
}
fn normalize(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "normalize")?;
    let f = rt.arg(&a, 0);
    let form = if f.is_undefined() { "NFC".to_string() } else { rt.to_rust_string(f)? };
    let (compose, compat) = match form.as_str() {
        "NFC" => (true, false),
        "NFD" => (false, false),
        "NFKC" => (true, true),
        "NFKD" => (false, true),
        _ => return Err(rt.range_err("The normalization form should be one of NFC, NFD, NFKC, NFKD.")),
    };
    let v = s.view();
    if matches!(v, View::L1(b) if b.iter().all(|&c| c < 128)) {
        return rt.to_string(a.this);
    }
    rt.work(v.len() * 8)?;
    rt.check_str_len(v.len() * 4)?;
    let mut cps = Vec::with_capacity(v.len());
    let mut i = 0;
    while let Some((c, n)) = v.code_point(i) {
        cps.push(c);
        i += n;
    }
    let out = crate::unicode::normalize(cps.into_iter(), compose, compat);
    let mut b = StrBuf::with_capacity(out.len());
    for c in out {
        b.push_char(c);
    }
    rt.finish_buf(b)
}
/// padStart (0) y padEnd (1).
fn pad(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = rt.this_str(&a, "padStart")?;
    let target = rt.to_length(rt.arg(&a, 0))?;
    let f = rt.arg(&a, 1);
    let fill = if f.is_undefined() { Str::from_l1(b" ") } else { rt.to_str(f)? };
    if target <= s.len() as f64 || fill.len() == 0 {
        return rt.to_string(a.this);
    }
    if target > MAX_STR_LEN as f64 {
        return Err(rt.range_err("Invalid string length"));
    }
    let n = target as usize - s.len();
    rt.check_str_len(target as usize)?;
    rt.work(n)?;
    let mut b = StrBuf::with_capacity(target as usize);
    if which == 1 {
        b.push_str(&s);
    }
    let fv = fill.view();
    for i in 0..n {
        b.push(fv.at(i % fv.len()).unwrap_or(32));
    }
    if which == 0 {
        b.push_str(&s);
    }
    rt.finish_buf(b)
}
fn repeat(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "repeat")?;
    let n = rt.to_integer(rt.arg(&a, 0))?;
    if n < 0.0 || n.is_infinite() {
        return Err(rt.range_err("Invalid count value"));
    }
    if n == 0.0 || s.len() == 0 {
        return Ok(Value::str(sk(atom::EMPTY)));
    }
    if n * s.len() as f64 > MAX_STR_LEN as f64 {
        return Err(rt.range_err("Invalid string length"));
    }
    let total = n as usize * s.len();
    rt.check_str_len(total)?;
    rt.work(total)?;
    let mut b = match s.view() {
        View::L1(_) => StrBuf::with_capacity(total),
        View::U16(_) => StrBuf::U16(Vec::with_capacity(total)),
    };
    for _ in 0..n as usize {
        b.push_str(&s);
    }
    rt.finish_buf(b)
}
fn slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "slice")?;
    let len = s.len();
    let from = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let to = rt.rel_index(rt.arg(&a, 1), len, len)?;
    Ok(rt.substr(&s, from, to))
}
fn substring(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "substring")?;
    let len = s.len();
    let x = rt.rel_clamp(rt.arg(&a, 0), len, 0)?;
    let y = rt.rel_clamp(rt.arg(&a, 1), len, len)?;
    Ok(rt.substr(&s, x.min(y), x.max(y)))
}
fn substr(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "substr")?;
    let len = s.len();
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let l = rt.arg(&a, 1);
    let n = if l.is_undefined() { len - start } else { rt.to_integer(l)?.clamp(0.0, (len - start) as f64) as usize };
    Ok(rt.substr(&s, start, start + n))
}
/// toLowerCase (0) y toUpperCase (1).
/// toLocaleLowerCase y toLocaleUpperCase: ningun idioma incluido tiene reglas propias.
fn locale_change_case(rt: &mut Runtime, a: Args) -> Res<Value> {
    rt.this_str(&a, "toLocaleLowerCase")?;
    rt.canonical_locales(rt.arg(&a, 0))?;
    change_case(rt, a)
}
fn change_case(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (upper, _) = rt.fn_data(&a);
    let s = rt.this_str(&a, "toLowerCase")?;
    let v = s.view();
    rt.work(v.len())?;
    if let View::L1(b) = v
        && b.iter().all(|&c| c < 128)
    {
        if b.iter().all(|c| if upper == 1 { !c.is_ascii_lowercase() } else { !c.is_ascii_uppercase() }) {
            return rt.to_string(a.this);
        }
        rt.check_str_len(b.len())?;
        let conv = |c: &u8| if upper == 1 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
        // Las cortas (lo habitual) sin reservar memoria.
        let mut short = [0u8; 32];
        if let Some(dst) = short.get_mut(..b.len()) {
            dst.iter_mut().zip(b).for_each(|(d, c)| *d = conv(c));
            return Ok(rt.new_string(Str::from_l1(dst)));
        }
        let out: Vec<u8> = b.iter().map(conv).collect();
        return Ok(rt.new_string(Str::from_l1(&out)));
    }
    rt.check_str_len(v.len() * 3)?;
    let units = v.to_units();
    let mut b = StrBuf::with_capacity(units.len());
    // Los tramos bien formados se convierten como texto (incluye la sigma final).
    for chunk in char::decode_utf16(units.iter().copied()).fold(Vec::<Result<String, u16>>::new(), |mut acc, r| {
        match (r, acc.last_mut()) {
            (Ok(c), Some(Ok(s))) => s.push(c),
            (Ok(c), _) => acc.push(Ok(c.to_string())),
            (Err(e), _) => acc.push(Err(e.unpaired_surrogate())),
        }
        acc
    }) {
        match chunk {
            Ok(t) => {
                let conv = if upper == 1 { t.to_uppercase() } else { t.to_lowercase() };
                for c in conv.chars() {
                    b.push_char(c as u32);
                }
            }
            Err(u) => b.push(u),
        }
    }
    rt.finish_buf(b)
}
/// trim (0), trimStart (1), trimEnd (2).
fn trim(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = rt.this_str(&a, "trim")?;
    let t = crate::strings::trim(&s, which != 2, which != 1);
    if t.len() == s.len() {
        return rt.to_string(a.this);
    }
    Ok(rt.new_string(t))
}
fn iterator(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.this.is_nullish() {
        return Err(rt.type_err("String.prototype[Symbol.iterator] called on null or undefined"));
    }
    let s = rt.to_string(a.this)?;
    Ok(Value::obj(rt.new_iter(P::StringIter, IT_STRING, s, Value::UNDEFINED)))
}
fn is_well_formed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "isWellFormed")?;
    Ok(Value::boolean(match s.view() {
        View::L1(_) => true,
        View::U16(u) => char::decode_utf16(u.iter().copied()).all(|c| c.is_ok()),
    }))
}
fn to_well_formed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.this_str(&a, "toWellFormed")?;
    let View::U16(u) = s.view() else { return rt.to_string(a.this) };
    let mut b = StrBuf::with_capacity(u.len());
    for c in char::decode_utf16(u.iter().copied()) {
        b.push_char(c.map_or(0xFFFD, |c| c as u32));
    }
    rt.finish_buf(b)
}

fn split(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.this.is_nullish() {
        return Err(rt.type_err("String.prototype.split called on null or undefined"));
    }
    let (sep, limit) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if sep.is_object() {
        let m = rt.get_method(sep, sym::SPLIT)?;
        if !m.is_undefined() {
            return rt.call(m, sep, &[a.this, limit]);
        }
    }
    let s = rt.to_str(a.this)?;
    let lim = if limit.is_undefined() { u32::MAX } else { rt.to_uint32(limit)? } as usize;
    let sep_s = rt.to_str(sep)?;
    let out = rt.new_array(Vec::new());
    if lim == 0 {
        return Ok(Value::obj(out));
    }
    if sep.is_undefined() {
        let v = rt.to_string(a.this)?;
        rt.array_push(out, v)?;
        return Ok(Value::obj(out));
    }
    let (sv, pv) = (s.view(), sep_s.view());
    rt.work(sv.len())?;
    if pv.len() == 0 {
        for i in 0..sv.len().min(lim) {
            let c = rt.char_str(sv.at(i).unwrap_or(0));
            rt.array_push(out, c)?;
        }
        return Ok(Value::obj(out));
    }
    let mut start = 0;
    let mut count = 0;
    while let Some(i) = sv.find(pv, start) {
        let part = rt.substr(&s, start, i);
        rt.array_push(out, part)?;
        count += 1;
        if count >= lim {
            return Ok(Value::obj(out));
        }
        start = i + pv.len();
    }
    let part = rt.substr(&s, start, sv.len());
    rt.array_push(out, part)?;
    Ok(Value::obj(out))
}

/// replace (0) y replaceAll (1).
fn replace(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (all, _) = rt.fn_data(&a);
    if a.this.is_nullish() {
        return Err(rt.type_err("String.prototype.replace called on null or undefined"));
    }
    let (pat, rep) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if pat.is_object() {
        if all == 1 && is_regexp(rt, pat)? {
            let f = rt.get_v(pat, atom::FLAGS)?;
            if f.is_nullish() {
                return Err(rt.type_err("String.prototype.replaceAll called with a non-global RegExp argument"));
            }
            let fs = rt.to_str(f)?;
            if !fs.view().iter().any(|c| c == 103) {
                return Err(rt.type_err("replaceAll must be called with a global RegExp"));
            }
        }
        let m = rt.get_method(pat, sym::REPLACE)?;
        if !m.is_undefined() {
            return rt.call(m, pat, &[a.this, rep]);
        }
    }
    let this_s = rt.to_string(a.this)?;
    let s = rt.to_str(this_s)?;
    let p = rt.to_str(pat)?;
    let functional = rt.is_callable(rep);
    let rep_s = if functional { Str::EMPTY } else { rt.to_str(rep)? };
    let (sv, pv) = (s.view(), p.view());
    rt.work(sv.len())?;
    let mut positions = Vec::new();
    let mut from = 0;
    while let Some(i) = sv.find(pv, from) {
        positions.push(i);
        if all == 0 {
            break;
        }
        from = i + pv.len().max(1);
        if from > sv.len() {
            break;
        }
    }
    if positions.is_empty() {
        return Ok(this_s);
    }
    let mut out = StrBuf::new();
    let mut last = 0;
    for pos in positions {
        out.push_view(sv.slice(last, pos));
        if functional {
            let m = rt.new_string(p.clone());
            let r = rt.call(rep, Value::UNDEFINED, &[m, Value::number(pos as f64), this_s])?;
            let t = rt.to_str(r)?;
            out.push_str(&t);
        } else {
            rt.substitution(&mut out, pv, sv, pos, &[], Value::UNDEFINED, rep_s.view())?;
        }
        rt.check_str_len(out.len())?;
        last = pos + pv.len();
    }
    out.push_view(sv.slice(last, sv.len()));
    rt.finish_buf(out)
}

/// match (0), matchAll (1), search (2): delegan en el metodo simbolico del RegExp.
fn regexp_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let name = ["match", "matchAll", "search"][which as usize];
    if a.this.is_nullish() {
        return Err(rt.type_err(&format!("String.prototype.{name} called on null or undefined")));
    }
    let key = [sym::MATCH, sym::MATCH_ALL, sym::SEARCH][which as usize];
    let re = rt.arg(&a, 0);
    if re.is_object() {
        if which == 1 && is_regexp(rt, re)? {
            let f = rt.get_v(re, atom::FLAGS)?;
            if f.is_nullish() {
                return Err(rt.type_err("String.prototype.matchAll called with a non-global RegExp argument"));
            }
            let fs = rt.to_str(f)?;
            if !fs.view().iter().any(|c| c == 103) {
                return Err(rt.type_err("String.prototype.matchAll called with a non-global RegExp argument"));
            }
        }
        let m = rt.get_method(re, key)?;
        if !m.is_undefined() {
            return rt.call(m, re, &[a.this]);
        }
    }
    let s = rt.to_string(a.this)?;
    let pattern = if re.is_undefined() { Value::str(sk(atom::EMPTY)) } else { rt.to_string(re)? };
    let flags = if which == 1 { rt.intern("g") } else { sk(atom::EMPTY) };
    let source = pattern.as_str().unwrap_or(sk(atom::EMPTY));
    let re = rt.regex_for(source, flags)?;
    let rx = rt.regexp_object(re, source, flags);
    let m = rt.get_v(rx, key)?;
    rt.call(m, rx, &[s])
}

/// Metodos HTML del anexo B: `"x".bold()` etc.
fn html(rt: &mut Runtime, a: Args) -> Res<Value> {
    const TAGS: [(&str, &str); 13] = [
        ("a", "name"),
        ("big", ""),
        ("blink", ""),
        ("b", ""),
        ("tt", ""),
        ("font", "color"),
        ("font", "size"),
        ("i", ""),
        ("a", "href"),
        ("small", ""),
        ("strike", ""),
        ("sub", ""),
        ("sup", ""),
    ];
    let (which, _) = rt.fn_data(&a);
    let (tag, attr) = TAGS[which as usize];
    let s = rt.this_str(&a, tag)?;
    let mut b = StrBuf::new();
    b.push_ascii(&format!("<{tag}"));
    if !attr.is_empty() {
        let v = rt.to_str(rt.arg(&a, 0))?;
        b.push_ascii(&format!(" {attr}=\""));
        for c in v.view().iter() {
            if c == 34 {
                b.push_ascii("&quot;");
            } else {
                b.push(c);
            }
        }
        b.push_ascii("\"");
    }
    b.push_ascii(">");
    b.push_str(&s);
    b.push_ascii(&format!("</{tag}>"));
    rt.finish_buf(b)
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::String);
    rt.heap.obj_mut(p).kind = Kind::Prim(Value::str(sk(atom::EMPTY)));
    let c = rt.make_ctor("String", 1, string_ctor, p);
    rt.method(c, "fromCharCode", 1, from_char_code);
    rt.method(c, "fromCodePoint", 1, from_code_point);
    rt.method(c, "raw", 1, raw);
    rt.method_magic(p, "at", 1, char_at, 0);
    rt.method_magic(p, "charAt", 1, char_at, 1);
    rt.method_magic(p, "charCodeAt", 1, char_at, 2);
    rt.method_magic(p, "codePointAt", 1, char_at, 3);
    rt.method(p, "concat", 1, concat);
    rt.method_magic(p, "includes", 1, includes, 0);
    rt.method_magic(p, "startsWith", 1, includes, 1);
    rt.method_magic(p, "endsWith", 1, includes, 2);
    rt.method(p, "indexOf", 1, index_of);
    rt.method(p, "lastIndexOf", 1, last_index_of);
    rt.method(p, "localeCompare", 1, locale_compare);
    rt.method(p, "normalize", 0, normalize);
    rt.method_magic(p, "padStart", 1, pad, 0);
    rt.method_magic(p, "padEnd", 1, pad, 1);
    rt.method(p, "repeat", 1, repeat);
    rt.method(p, "slice", 2, slice);
    rt.method(p, "substring", 2, substring);
    rt.method(p, "substr", 2, substr);
    rt.method_magic(p, "toLowerCase", 0, change_case, 0);
    rt.method_magic(p, "toLocaleLowerCase", 0, locale_change_case, 0);
    rt.method_magic(p, "toUpperCase", 0, change_case, 1);
    rt.method_magic(p, "toLocaleUpperCase", 0, locale_change_case, 1);
    rt.method_magic(p, "trim", 0, trim, 0);
    let ts = rt.method_magic(p, "trimStart", 0, trim, 1);
    let te = rt.method_magic(p, "trimEnd", 0, trim, 2);
    let (k1, k2) = (rt.key("trimLeft"), rt.key("trimRight"));
    rt.def(p, k1, Value::obj(ts), A_WC);
    rt.def(p, k2, Value::obj(te), A_WC);
    rt.method(p, "toString", 0, value_of);
    rt.method(p, "valueOf", 0, value_of);
    rt.method_key(p, sym::ITERATOR, "[Symbol.iterator]", 0, iterator);
    rt.method(p, "isWellFormed", 0, is_well_formed);
    rt.method(p, "toWellFormed", 0, to_well_formed);
    rt.method(p, "split", 2, split);
    rt.method_magic(p, "replace", 2, replace, 0);
    rt.method_magic(p, "replaceAll", 2, replace, 1);
    rt.method_magic(p, "match", 1, regexp_method, 0);
    rt.method_magic(p, "matchAll", 1, regexp_method, 1);
    rt.method_magic(p, "search", 1, regexp_method, 2);
    for (i, n) in
        ["anchor", "big", "blink", "bold", "fixed", "fontcolor", "fontsize", "italics", "link", "small", "strike", "sub", "sup"].into_iter().enumerate()
    {
        let arity = if matches!(n, "anchor" | "fontcolor" | "fontsize" | "link") { 1 } else { 0 };
        rt.method_magic(p, n, arity, html, i as i32);
    }
}
