//! RegExp: envoltorio del motor de `crate::regexp`.

use super::iter::IT_REGEXP;
use super::*;
use crate::regexp::{NONE, Regex};
use crate::runtime::clip_name;
use std::rc::Rc;

/// Cache de expresiones compiladas: entradas y bytes maximos por entrada (4 MiB en total).
const REGEX_CACHE: usize = 256;
const REGEX_CACHE_ITEM: usize = 16 << 10;

/// El `pattern` de un campo de formulario: si `value` entero casa, con la bandera `v`. Un
/// patron que no compila lo admite todo (Chrome). La busqueda tiene el mismo tope de pasos que
/// en un guion ([`crate::regexp::STEP_LIMIT`]): `None` si llega a el sin respuesta.
#[doc(hidden)] // interno de rsm-engine
pub fn pattern_matches(pattern: &str, value: &str) -> Option<bool> {
    let units = |s: &str| s.encode_utf16().collect::<Vec<_>>();
    let Ok(re) = crate::regexp::compile(&units(&format!("^(?:{pattern})$")), &units("v")) else { return Some(true) };
    let value = units(value);
    re.exec(crate::strings::View::U16(&value), 0, false, &mut crate::regexp::Scratch::default()).ok()
}

impl Runtime {
    fn compile_regex(&mut self, pattern: &Str, flags: &Str) -> Res<Rc<Regex>> {
        let key = (pattern.to_units(), flags.to_units());
        if let Some(r) = self.regex_cache.get(&key) {
            return Ok(r.clone());
        }
        self.work(key.0.len() * 4)?;
        match crate::regexp::compile(&key.0, &key.1) {
            Ok(r) => {
                self.charge(r.bytes())?;
                let r = Rc::new(r);
                if key.0.len() + r.bytes() < REGEX_CACHE_ITEM {
                    if self.regex_cache.len() >= REGEX_CACHE {
                        self.regex_cache.clear();
                    }
                    self.regex_cache.insert(key, r.clone());
                }
                Ok(r)
            }
            Err(e) => {
                let (p, f) = (clip_name(pattern.view()), clip_name(flags.view()));
                Err(self.err(ErrKind::Syntax, &format!("Invalid regular expression: /{p}/{f}: {e}")))
            }
        }
    }
    /// Expresion compilada para un patron y unas banderas.
    pub(crate) fn regex_for(&mut self, pattern: StrId, flags: StrId) -> Res<Rc<Regex>> {
        let (p, f) = (self.s(pattern), self.s(flags));
        self.compile_regex(&p, &f)
    }
    /// Objeto RegExp intrinseco.
    pub(crate) fn regexp_object(&mut self, re: Rc<Regex>, pattern: StrId, flags: StrId) -> Value {
        let proto = Value::obj(self.proto(P::RegExp));
        self.regexp_with(proto, re, pattern, flags)
    }
    fn regexp_with(&mut self, proto: Value, re: Rc<Regex>, pattern: StrId, flags: StrId) -> Value {
        let o = self.new_obj_proto(proto, Kind::RegExp(Box::new(RegExpData { re, source: pattern, flags })));
        self.heap.add_prop(o, atom::LAST_INDEX, A_W, Value::int(0));
        Value::obj(o)
    }
    fn regexp_alloc(&mut self, proto: Value, pattern: StrId, flags: StrId) -> Res<Value> {
        let re = self.regex_for(pattern, flags)?;
        Ok(self.regexp_with(proto, re, pattern, flags))
    }
    /// Expresion de `o` si ni el objeto ni RegExp.prototype se han modificado: entonces los
    /// pasos intermedios de la especificacion (flags, exec, lastIndex) no son observables.
    fn pristine_regex(&self, o: ObjId) -> Option<Rc<Regex>> {
        let (own, proto, exec) = self.regex_shapes?;
        let (ob, p) = (self.heap.obj(o), self.heap.obj(self.proto(P::RegExp)));
        let Kind::RegExp(d) = &ob.kind else { return None };
        let same = ob.shape == own
            && ob.proto.as_obj() == Some(self.proto(P::RegExp))
            && p.shape == proto
            && p.slots[exec as usize] == Value::obj(self.proto(P::RegExpExec))
            && ob.slots[0].is_number();
        same.then(|| d.re.clone())
    }
    /// Ejecuta la expresion sobre `s`; las capturas quedan en `regex_scratch`.
    fn regex_run(&mut self, re: &Regex, s: &Str, at: usize, sticky: bool) -> Res<bool> {
        match re.exec(s.view(), at, sticky, &mut self.regex_scratch) {
            Ok(hit) => {
                if hit {
                    let caps = &self.regex_scratch.caps[..(re.ncaps as usize * 2).min(self.regex_scratch.caps.len())];
                    match &mut self.legacy_match {
                        Some((t, c)) => {
                            *t = s.clone();
                            c.clear();
                            c.extend_from_slice(caps);
                        }
                        None => self.legacy_match = Some((s.clone(), caps.to_vec())),
                    }
                    self.legacy_input = None;
                }
                // Se paga el tramo recorrido.
                let end = if hit { self.regex_scratch.caps[1] } else { s.len() };
                self.work(end.saturating_sub(at) / 4 + 64)?;
                Ok(hit)
            }
            Err(_) => Err(self.err(ErrKind::Error, "Regular expression too complex: step limit exceeded")),
        }
    }
    /// Capturas de todas las coincidencias de una expresion global, seguidas.
    fn regex_all(&mut self, re: &Regex, s: &Str) -> Res<Vec<usize>> {
        let mut out = Vec::new();
        let mut at = 0;
        while at <= s.len() && self.regex_run(re, s, at, re.flags.sticky)? {
            let caps = &self.regex_scratch.caps;
            let (a, b) = (caps[0], caps[1]);
            out.extend_from_slice(caps);
            if out.len() == out.capacity() {
                self.charge(out.len() * 8)?;
            }
            at = if a == b { advance(s, b, re.flags.unicode) } else { b };
        }
        Ok(out)
    }
    fn capture(&mut self, s: &Str, caps: &[usize], i: usize) -> Value {
        let (a, b) = (caps[i * 2], caps[i * 2 + 1]);
        if a == NONE || b == NONE { Value::UNDEFINED } else { self.substr(s, a.min(b), a.max(b)) }
    }
    fn regex_of(&self, v: Value) -> Option<(ObjId, Rc<Regex>)> {
        let o = v.as_obj()?;
        match &self.heap.obj(o).kind {
            Kind::RegExp(d) => Some((o, d.re.clone())),
            _ => None,
        }
    }
    fn set_last_index(&mut self, o: ObjId, v: f64) -> Res<()> {
        // Camino directo: la propiedad ocupa la primera ranura si sigue siendo escribible.
        if let Own::Data(_, a) = self.own(o, atom::LAST_INDEX)
            && a & A_W != 0
            && matches!(self.heap.obj(o).kind, Kind::RegExp(_))
        {
            let shape = self.heap.obj(o).shape;
            if let Some((slot, _)) = self.heap.lookup(shape, atom::LAST_INDEX) {
                self.heap.obj_mut(o).slots[slot as usize] = Value::number(v);
                return Ok(());
            }
        }
        self.put(o, atom::LAST_INDEX, Value::number(v))
    }

    /// RegExpBuiltinExec: array del resultado o null.
    fn regexp_builtin_exec(&mut self, o: ObjId, re: &Rc<Regex>, s: StrId) -> Res<Value> {
        let li = self.get_o(o, atom::LAST_INDEX)?;
        let mut last = self.to_length(li)?;
        let (global, sticky) = (re.flags.global, re.flags.sticky);
        if !global && !sticky {
            last = 0.0;
        }
        let st = self.s(s);
        if last > st.len() as f64 {
            if global || sticky {
                self.set_last_index(o, 0.0)?;
            }
            return Ok(Value::NULL);
        }
        if !self.regex_run(re, &st, last as usize, sticky)? {
            if global || sticky {
                self.set_last_index(o, 0.0)?;
            }
            return Ok(Value::NULL);
        }
        let caps = self.regex_scratch.caps.clone();
        if global || sticky {
            self.set_last_index(o, caps[1] as f64)?;
        }
        let n = re.ncaps as usize;
        let mut items = Vec::with_capacity(n);
        for i in 0..n {
            items.push(self.capture(&st, &caps, i));
        }
        let arr = self.new_array(items);
        self.heap.add_prop(arr, atom::INDEX, A_WEC, Value::number(caps[0] as f64));
        self.heap.add_prop(arr, atom::INPUT, A_WEC, Value::str(s));
        let groups = if re.names.is_empty() { Value::UNDEFINED } else { self.named_groups(re, arr) };
        self.heap.add_prop(arr, atom::GROUPS, A_WEC, groups);
        if re.flags.indices {
            let mut pairs = Vec::with_capacity(n);
            for i in 0..n {
                let (a, b) = (caps[i * 2], caps[i * 2 + 1]);
                pairs.push(if a == NONE || b == NONE {
                    Value::UNDEFINED
                } else {
                    Value::obj(self.new_array(vec![Value::number(a.min(b) as f64), Value::number(a.max(b) as f64)]))
                });
            }
            let ind = self.new_array(pairs);
            let ig = if re.names.is_empty() { Value::UNDEFINED } else { self.named_groups(re, ind) };
            self.heap.add_prop(ind, atom::GROUPS, A_WEC, ig);
            self.heap.add_prop(arr, atom::INDICES, A_WEC, Value::obj(ind));
        }
        Ok(Value::obj(arr))
    }

    /// El objeto `groups`: cada nombre con lo que hay en `from` en su grupo. Si el nombre se
    /// repite, con el del grupo que participa.
    fn named_groups(&mut self, re: &Regex, from: ObjId) -> Value {
        let g = self.new_obj_proto(Value::NULL, Kind::Plain);
        let mut done: Vec<PropKey> = Vec::new();
        for (name, idx) in &re.names {
            let k = self.key_of_str(Str::from_u16(name));
            if done.contains(&k) {
                continue;
            }
            let v = self.heap.obj(from).elems()[*idx as usize];
            if !v.is_undefined() {
                done.push(k);
            }
            self.def(g, k, v, A_WEC);
        }
        Value::obj(g)
    }

    /// RegExpExec: usa el `exec` del objeto si lo han sustituido.
    fn regexp_exec(&mut self, r: Value, s: StrId) -> Res<Value> {
        let Some(ro) = r.as_obj() else { return Err(self.type_err("RegExp method called on incompatible receiver")) };
        let exec = self.get_o(ro, atom::EXEC)?;
        if exec != Value::obj(self.proto(P::RegExpExec)) && self.is_callable(exec) {
            let res = self.call(exec, r, &[Value::str(s)])?;
            if !res.is_object() && !res.is_null() {
                return Err(self.type_err("object null or function expected as result of exec"));
            }
            return Ok(res);
        }
        match self.regex_of(r) {
            Some((o, re)) => self.regexp_builtin_exec(o, &re, s),
            None => Err(self.type_err("RegExp.prototype.exec called on incompatible receiver")),
        }
    }
    fn flag_set(&mut self, r: ObjId, flag: u16) -> Res<bool> {
        let f = self.get_o(r, atom::FLAGS)?;
        let fs = self.to_str(f)?;
        Ok(fs.view().iter().any(|c| c == flag))
    }
}

fn advance(s: &Str, i: usize, unicode: bool) -> usize {
    if unicode { i + s.view().code_point(i).map_or(1, |x| x.1) } else { i + 1 }
}

fn regexp_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (pattern, flags) = (rt.arg(&a, 0), rt.arg(&a, 1));
    let pattern_is_regexp = match pattern.as_obj() {
        Some(o) => {
            let m = rt.get_o(o, sym::MATCH)?;
            if m.is_undefined() { matches!(rt.heap.obj(o).kind, Kind::RegExp(_)) } else { rt.truthy(m) }
        }
        None => false,
    };
    let mut nt = a.new_target;
    if nt.is_empty() {
        nt = Value::obj(a.callee);
        if pattern_is_regexp
            && flags.is_undefined()
            && let Some(o) = pattern.as_obj()
        {
            let c = rt.get_o(o, atom::CONSTRUCTOR)?;
            if c == nt {
                return Ok(pattern);
            }
        }
    }
    let (p, f) = if let Some(o) = pattern.as_obj()
        && let Kind::RegExp(d) = &rt.heap.obj(o).kind
    {
        let (src, fl) = (Value::str(d.source), Value::str(d.flags));
        // `compile` puede cambiar los del original mientras se convierten.
        rt.keep(src);
        rt.keep(fl);
        (src, if flags.is_undefined() { fl } else { flags })
    } else if pattern_is_regexp && let Some(o) = pattern.as_obj() {
        let src = rt.get_o(o, atom::SOURCE)?;
        let fl = if flags.is_undefined() { rt.get_o(o, atom::FLAGS)? } else { flags };
        (src, fl)
    } else {
        (pattern, flags)
    };
    let p = if p.is_undefined() { sk(atom::EMPTY) } else { rt.to_str_id(p)? };
    let f = if f.is_undefined() { sk(atom::EMPTY) } else { rt.to_str_id(f)? };
    let proto = rt.proto_from_ctor(nt, P::RegExp)?;
    rt.regexp_alloc(proto, p, f)
}

fn exec(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some((o, re)) = rt.regex_of(a.this) else { return Err(rt.type_err("RegExp.prototype.exec called on incompatible receiver")) };
    let s = rt.to_str_id(rt.arg(&a, 0))?;
    rt.regexp_builtin_exec(o, &re, s)
}
fn test(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !a.this.is_object() {
        return Err(rt.type_err("RegExp.prototype.test called on incompatible receiver"));
    }
    let s = rt.to_str_id(rt.arg(&a, 0))?;
    if let Some(o) = a.this.as_obj()
        && let Some(re) = rt.pristine_regex(o)
        && !re.flags.global
        && !re.flags.sticky
    {
        let st = rt.s(s);
        return Ok(Value::boolean(rt.regex_run(&re, &st, 0, false)?));
    }
    Ok(Value::boolean(!rt.regexp_exec(a.this, s)?.is_null()))
}
fn to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype.toString")?;
    let src = rt.get_o(o, atom::SOURCE)?;
    let src = rt.to_str(src)?;
    let fl = rt.get_o(o, atom::FLAGS)?;
    let fl = rt.to_str(fl)?;
    let mut b = StrBuf::new();
    b.push(47);
    b.push_str(&src);
    b.push(47);
    b.push_str(&fl);
    rt.finish_buf(b)
}
fn compile(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some((o, _)) = rt.regex_of(a.this) else { return Err(rt.type_err("RegExp.prototype.compile called on incompatible receiver")) };
    let (pattern, flags) = (rt.arg(&a, 0), rt.arg(&a, 1));
    let (p, f) = if let Some((_, _)) = rt.regex_of(pattern) {
        if !flags.is_undefined() {
            return Err(rt.type_err("Invalid flags supplied to RegExp.prototype.compile"));
        }
        match &rt.heap.obj(pattern.as_obj().unwrap_or(o)).kind {
            Kind::RegExp(d) => (d.source, d.flags),
            _ => (sk(atom::EMPTY), sk(atom::EMPTY)),
        }
    } else {
        let p = if pattern.is_undefined() { sk(atom::EMPTY) } else { rt.to_str_id(pattern)? };
        let f = if flags.is_undefined() { sk(atom::EMPTY) } else { rt.to_str_id(flags)? };
        (p, f)
    };
    let (ps, fs) = (rt.s(p), rt.s(f));
    let re = rt.compile_regex(&ps, &fs)?;
    rt.heap.obj_mut(o).kind = Kind::RegExp(Box::new(RegExpData { re, source: p, flags: f }));
    rt.put(o, atom::LAST_INDEX, Value::int(0))?;
    Ok(a.this)
}
fn get_source(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = a.this.as_obj() else { return Err(rt.type_err("RegExp.prototype.source getter called on non-object")) };
    let src = match &rt.heap.obj(o).kind {
        Kind::RegExp(d) => d.source,
        _ if o == rt.proto(P::RegExp) => return Ok(rt.str("(?:)")),
        _ => return Err(rt.type_err("RegExp.prototype.source getter called on incompatible receiver")),
    };
    let s = rt.s(src);
    if s.len() == 0 {
        return Ok(rt.str("(?:)"));
    }
    // Se escapan las barras fuera de clase y los fines de linea.
    let v = s.view();
    let mut b = StrBuf::with_capacity(v.len());
    let (mut in_class, mut i) = (false, 0);
    let mut changed = false;
    while let Some(c) = v.at(i) {
        match c {
            92 => {
                b.push(c);
                i += 1;
                if let Some(n) = v.at(i) {
                    match n {
                        10 => b.push_ascii("n"),
                        13 => b.push_ascii("r"),
                        0x2028 => b.push_ascii("u2028"),
                        0x2029 => b.push_ascii("u2029"),
                        _ => b.push(n),
                    }
                    changed |= crate::strings::is_newline(n);
                }
            }
            91 => {
                in_class = true;
                b.push(c);
            }
            93 => {
                in_class = false;
                b.push(c);
            }
            47 if !in_class => {
                b.push_ascii("\\/");
                changed = true;
            }
            10 => {
                b.push_ascii("\\n");
                changed = true;
            }
            13 => {
                b.push_ascii("\\r");
                changed = true;
            }
            0x2028 | 0x2029 => {
                b.push_ascii(&format!("\\u{c:04x}"));
                changed = true;
            }
            _ => b.push(c),
        }
        i += 1;
    }
    if !changed {
        return Ok(Value::str(src));
    }
    rt.finish_buf(b)
}
fn get_flags(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype.flags getter")?;
    let mut s = String::new();
    for (key, ch) in [
        (atom::HAS_INDICES, 'd'),
        (atom::GLOBAL, 'g'),
        (atom::IGNORE_CASE, 'i'),
        (atom::MULTILINE, 'm'),
        (atom::DOT_ALL, 's'),
        (atom::UNICODE, 'u'),
        (atom::UNICODE_SETS, 'v'),
        (atom::STICKY, 'y'),
    ] {
        let v = rt.get_o(o, key)?;
        if rt.truthy(v) {
            s.push(ch);
        }
    }
    Ok(rt.str(&s))
}
fn get_flag(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let Some(o) = a.this.as_obj() else { return Err(rt.type_err("RegExp flag getter called on non-object")) };
    let f = match &rt.heap.obj(o).kind {
        Kind::RegExp(d) => d.re.flags,
        _ if o == rt.proto(P::RegExp) => return Ok(Value::UNDEFINED),
        _ => return Err(rt.type_err("RegExp flag getter called on incompatible receiver")),
    };
    Ok(Value::boolean(match which {
        0 => f.indices,
        1 => f.global,
        2 => f.icase,
        3 => f.multiline,
        4 => f.dot_all,
        5 => f.unicode && !f.sets,
        6 => f.sets,
        _ => f.sticky,
    }))
}

fn sym_match(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype[Symbol.match]")?;
    let s = rt.to_str_id(rt.arg(&a, 0))?;
    if let Some(re) = rt.pristine_regex(o)
        && re.flags.global
    {
        let st = rt.s(s);
        let all = rt.regex_all(&re, &st)?;
        rt.heap.obj_mut(o).slots[0] = Value::int(0);
        if all.is_empty() {
            return Ok(Value::NULL);
        }
        let out = rt.new_array(Vec::new());
        let mark = rt.tmp.len();
        for m in all.chunks(re.ncaps as usize * 2) {
            let v = rt.capture(&st, m, 0);
            rt.array_push(out, v)?;
            rt.tmp.truncate(mark);
        }
        return Ok(Value::obj(out));
    }
    if !rt.flag_set(o, 103)? {
        return rt.regexp_exec(a.this, s);
    }
    let unicode = rt.flag_set(o, 117)? || rt.flag_set(o, 118)?;
    rt.put(o, atom::LAST_INDEX, Value::int(0))?;
    let out = rt.new_array(Vec::new());
    let st = rt.s(s);
    let mark = rt.tmp.len();
    loop {
        rt.tmp.truncate(mark);
        let r = rt.regexp_exec(a.this, s)?;
        let Some(ro) = r.as_obj() else { break };
        let m = rt.elem(ro, 0)?;
        let m = rt.to_string(m)?;
        rt.array_push(out, m)?;
        if m.as_str().is_some_and(|x| rt.heap.str_len(x) == 0) {
            let li = rt.get_o(o, atom::LAST_INDEX)?;
            let li = rt.to_length(li)? as usize;
            rt.put(o, atom::LAST_INDEX, Value::number(advance(&st, li, unicode) as f64))?;
        }
    }
    Ok(if rt.heap.obj(out).len == 0 { Value::NULL } else { Value::obj(out) })
}
fn sym_match_all(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype[Symbol.matchAll]")?;
    let s = rt.to_string(rt.arg(&a, 0))?;
    let default = Value::obj(rt.proto(P::RegExpCtor));
    let c = rt.species_ctor(o, default)?;
    let f = rt.get_o(o, atom::FLAGS)?;
    let flags = rt.to_string(f)?;
    let matcher = rt.construct(c, &[a.this, flags], c)?;
    let li = rt.get_o(o, atom::LAST_INDEX)?;
    let li = rt.to_length(li)?;
    let Some(mo) = matcher.as_obj() else { return Err(rt.type_err("matcher is not an object")) };
    rt.put(mo, atom::LAST_INDEX, Value::number(li))?;
    let fs = rt.to_str(flags)?;
    let has = |c: u16| fs.view().iter().any(|x| x == c);
    let bits = has(103) as usize | ((has(117) || has(118)) as usize) << 1;
    let it = rt.new_iter(P::RegExpIter, IT_REGEXP, matcher, s);
    if let Kind::Iter(d) = &mut rt.heap.obj_mut(it).kind {
        d.index = bits;
    }
    Ok(Value::obj(it))
}
fn regexp_iter_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let io = match a.this.as_obj() {
        Some(o) if matches!(&rt.heap.obj(o).kind, Kind::Iter(i) if i.kind == IT_REGEXP) => o,
        _ => return Err(rt.type_err("next method called on incompatible receiver")),
    };
    let Kind::Iter(d) = &rt.heap.obj(io).kind else { return Ok(Value::UNDEFINED) };
    let (matcher, s, bits) = (d.target, d.extra, d.index);
    if bits & 4 != 0 {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    let finish = |rt: &mut Runtime| {
        if let Kind::Iter(d) = &mut rt.heap.obj_mut(io).kind {
            d.index |= 4;
        }
    };
    let Some(sid) = s.as_str() else { return Ok(rt.iter_result(Value::UNDEFINED, true)) };
    let r = rt.regexp_exec(matcher, sid)?;
    let Some(ro) = r.as_obj() else {
        finish(rt);
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    };
    if bits & 1 == 0 {
        finish(rt);
        return Ok(rt.iter_result(r, false));
    }
    let m = rt.elem(ro, 0)?;
    let m = rt.to_str(m)?;
    if m.len() == 0
        && let Some(mo) = matcher.as_obj()
    {
        let li = rt.get_o(mo, atom::LAST_INDEX)?;
        let li = rt.to_length(li)? as usize;
        let st = rt.s(sid);
        rt.put(mo, atom::LAST_INDEX, Value::number(advance(&st, li, bits & 2 != 0) as f64))?;
    }
    Ok(rt.iter_result(r, false))
}

fn sym_replace(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype[Symbol.replace]")?;
    let sid = rt.to_str_id(rt.arg(&a, 0))?;
    let s = rt.s(sid);
    let rep = rt.arg(&a, 1);
    let functional = rt.is_callable(rep);
    let rep_s = if functional { Str::EMPTY } else { rt.to_str(rep)? };
    if let Some(re) = rt.pristine_regex(o)
        && re.names.is_empty()
        && (re.flags.global || !re.flags.sticky)
    {
        return fast_replace(rt, o, &re, sid, &s, if functional { Ok(rep) } else { Err(rep_s) });
    }
    let global = rt.flag_set(o, 103)?;
    let mut unicode = false;
    if global {
        unicode = rt.flag_set(o, 117)? || rt.flag_set(o, 118)?;
        rt.put(o, atom::LAST_INDEX, Value::int(0))?;
    }
    let mut results = Vec::new();
    loop {
        let r = rt.regexp_exec(a.this, sid)?;
        let Some(ro) = r.as_obj() else { break };
        results.push(ro);
        if !global {
            break;
        }
        let m = rt.elem(ro, 0)?;
        let m = rt.to_str(m)?;
        if m.len() == 0 {
            let li = rt.get_o(o, atom::LAST_INDEX)?;
            let li = rt.to_length(li)? as usize;
            rt.put(o, atom::LAST_INDEX, Value::number(advance(&s, li, unicode) as f64))?;
        }
    }
    if results.is_empty() {
        return Ok(Value::str(sid));
    }
    let sv = s.view();
    let mut out = StrBuf::new();
    let mut next = 0usize;
    for ro in results {
        let ncaps = rt.length_of(ro)?.max(1) - 1;
        let m = rt.elem(ro, 0)?;
        let matched = rt.to_str(m)?;
        let pos = rt.get_o(ro, atom::INDEX)?;
        let pos = rt.to_integer(pos)?.clamp(0.0, sv.len() as f64) as usize;
        let mut caps = Vec::with_capacity(ncaps);
        for i in 1..=ncaps {
            let c = rt.elem(ro, i)?;
            caps.push(if c.is_undefined() { c } else { rt.to_string(c)? });
        }
        let groups = rt.get_o(ro, atom::GROUPS)?;
        let mut piece = StrBuf::new();
        if functional {
            let mut args = vec![rt.new_string(matched.clone())];
            args.extend(caps.iter().copied());
            args.push(Value::number(pos as f64));
            args.push(Value::str(sid));
            if !groups.is_undefined() {
                args.push(groups);
            }
            let r = rt.call(rep, Value::UNDEFINED, &args)?;
            piece.push_str(&rt.to_str(r)?);
        } else {
            let g = if groups.is_undefined() { groups } else { Value::obj(rt.to_object(groups)?) };
            rt.substitution(&mut piece, matched.view(), sv, pos, &caps, g, rep_s.view())?;
        }
        if pos >= next {
            out.push_view(sv.slice(next, pos));
            out.push_str(&piece.finish());
            next = pos + matched.len();
        }
        rt.check_str_len(out.len())?;
    }
    out.push_view(sv.slice(next.min(sv.len()), sv.len()));
    rt.finish_buf(out)
}
/// Sustitucion con una expresion sin modificar ni grupos con nombre. `rep`: funcion o plantilla.
fn fast_replace(rt: &mut Runtime, o: ObjId, re: &Regex, sid: StrId, s: &Str, rep: Result<Value, Str>) -> Res<Value> {
    let all = if re.flags.global {
        let all = rt.regex_all(re, s)?;
        rt.heap.obj_mut(o).slots[0] = Value::int(0);
        all
    } else if rt.regex_run(re, s, 0, false)? {
        rt.regex_scratch.caps.clone()
    } else {
        Vec::new()
    };
    if all.is_empty() {
        return Ok(Value::str(sid));
    }
    let sv = s.view();
    let literal = rep.as_ref().is_err_and(|t| !t.view().iter().any(|c| c == 36));
    let mut out = StrBuf::with_capacity(s.len());
    let mut next = 0;
    let mark = rt.tmp.len();
    let mut args = Vec::new();
    for m in all.chunks(re.ncaps as usize * 2) {
        let (a, b) = (m[0], m[1]);
        out.push_view(sv.slice(next, a));
        next = b;
        match &rep {
            Err(t) if literal => out.push_str(t),
            _ => {
                args.clear();
                for i in 0..re.ncaps as usize {
                    args.push(rt.capture(s, m, i));
                }
                match &rep {
                    Ok(f) => {
                        args.push(Value::number(a as f64));
                        args.push(Value::str(sid));
                        let r = rt.call(*f, Value::UNDEFINED, &args)?;
                        out.push_str(&rt.to_str(r)?);
                    }
                    Err(t) => rt.substitution(&mut out, sv.slice(a, b), sv, a, &args[1..], Value::UNDEFINED, t.view())?,
                }
                rt.tmp.truncate(mark);
            }
        }
        rt.check_str_len(out.len())?;
    }
    out.push_view(sv.slice(next, sv.len()));
    rt.finish_buf(out)
}
fn sym_search(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype[Symbol.search]")?;
    let s = rt.to_str_id(rt.arg(&a, 0))?;
    let prev = rt.get_o(o, atom::LAST_INDEX)?;
    if !rt.same_value(prev, Value::int(0)) {
        rt.put(o, atom::LAST_INDEX, Value::int(0))?;
    }
    let r = rt.regexp_exec(a.this, s)?;
    let cur = rt.get_o(o, atom::LAST_INDEX)?;
    if !rt.same_value(cur, prev) {
        rt.put(o, atom::LAST_INDEX, prev)?;
    }
    match r.as_obj() {
        Some(ro) => rt.get_o(ro, atom::INDEX),
        None => Ok(Value::int(-1)),
    }
}
fn sym_split(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "RegExp.prototype[Symbol.split]")?;
    let sid = rt.to_str_id(rt.arg(&a, 0))?;
    let s = rt.s(sid);
    let default = Value::obj(rt.proto(P::RegExpCtor));
    let c = rt.species_ctor(o, default)?;
    let f = rt.get_o(o, atom::FLAGS)?;
    let flags = rt.to_str(f)?;
    let unicode = flags.view().iter().any(|c| c == 117 || c == 118);
    let new_flags = if flags.view().iter().any(|c| c == 121) {
        rt.new_string(flags.clone())
    } else {
        let mut b = StrBuf::new();
        b.push_str(&flags);
        b.push(121);
        rt.finish_buf(b)?
    };
    let splitter = rt.construct(c, &[a.this, new_flags], c)?;
    let Some(so) = splitter.as_obj() else { return Err(rt.type_err("splitter is not an object")) };
    let out = rt.new_array(Vec::new());
    let limit = rt.arg(&a, 1);
    let lim = if limit.is_undefined() { u32::MAX } else { rt.to_uint32(limit)? };
    if lim == 0 {
        return Ok(Value::obj(out));
    }
    let size = s.len();
    if size == 0 {
        if rt.regexp_exec(splitter, sid)?.is_null() {
            rt.array_push(out, Value::str(sid))?;
        }
        return Ok(Value::obj(out));
    }
    let (mut p, mut q) = (0usize, 0usize);
    let mark = rt.tmp.len();
    if let Some(re) = rt.pristine_regex(so) {
        // Busqueda directa de la siguiente coincidencia en vez de probar cada posicion.
        while q < size && rt.regex_run(&re, &s, q, false)? {
            let caps = rt.regex_scratch.caps.clone();
            let (a, e) = (caps[0], caps[1].min(size));
            if a >= size {
                break;
            }
            if e == p {
                q = advance(&s, q, unicode);
                continue;
            }
            for i in 0..re.ncaps as usize {
                let part = if i == 0 { rt.substr(&s, p, a) } else { rt.capture(&s, &caps, i) };
                rt.array_push(out, part)?;
                if rt.heap.obj(out).len >= lim {
                    return Ok(Value::obj(out));
                }
            }
            rt.tmp.truncate(mark);
            p = e;
            q = p;
        }
        let part = rt.substr(&s, p, size);
        rt.array_push(out, part)?;
        return Ok(Value::obj(out));
    }
    while q < size {
        rt.tmp.truncate(mark);
        rt.put(so, atom::LAST_INDEX, Value::number(q as f64))?;
        let z = rt.regexp_exec(splitter, sid)?;
        let Some(zo) = z.as_obj() else {
            q = advance(&s, q, unicode);
            continue;
        };
        let li = rt.get_o(so, atom::LAST_INDEX)?;
        let e = (rt.to_length(li)? as usize).min(size);
        if e == p {
            q = advance(&s, q, unicode);
            continue;
        }
        let part = rt.substr(&s, p, q);
        rt.array_push(out, part)?;
        if rt.heap.obj(out).len >= lim {
            return Ok(Value::obj(out));
        }
        p = e;
        let ncaps = rt.length_of(zo)?.max(1) - 1;
        for i in 1..=ncaps {
            let cap = rt.elem(zo, i)?;
            rt.array_push(out, cap)?;
            if rt.heap.obj(out).len >= lim {
                return Ok(Value::obj(out));
            }
        }
        q = p;
    }
    let part = rt.substr(&s, p, size);
    rt.array_push(out, part)?;
    Ok(Value::obj(out))
}

fn legacy_get(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let empty = Value::str(sk(atom::EMPTY));
    if which == 10
        && let Some(s) = rt.legacy_input.clone()
    {
        let n = s.len();
        return Ok(rt.substr(&s, 0, n));
    }
    let Some((s, caps)) = rt.legacy_match.clone() else { return Ok(empty) };
    let n = caps.len() / 2;
    let v = match which {
        1..=9 if (which as usize) < n => rt.capture(&s, &caps, which as usize),
        10 => {
            let l = s.len();
            rt.substr(&s, 0, l)
        }
        11 => rt.capture(&s, &caps, 0),
        12 if n > 1 => rt.capture(&s, &caps, n - 1),
        13 => rt.substr(&s, 0, caps[0]),
        14 => {
            let l = s.len();
            rt.substr(&s, caps[1].min(l), l)
        }
        _ => empty,
    };
    Ok(if v.is_undefined() { empty } else { v })
}
/// Como en V8, `$1` y compania tienen un setter que no hace nada.
fn legacy_ignore(_: &mut Runtime, _: Args) -> Res<Value> {
    Ok(Value::UNDEFINED)
}

/// Escapa `s` para usarlo literalmente en una expresion regular (`RegExp.escape`).
fn escape(rt: &mut Runtime, a: Args) -> Res<Value> {
    let v = rt.arg(&a, 0);
    let Some(id) = v.as_str() else { return Err(rt.type_err("input argument must be a string")) };
    let s = rt.s(id);
    let mut out = StrBuf::new();
    let mut i = 0;
    while let Some((cp, n)) = s.view().code_point(i) {
        let c = char::from_u32(cp);
        match c {
            // Al principio, una letra o cifra podria alargar un escape anterior (`\c`, `\1`).
            Some(c) if i == 0 && c.is_ascii_alphanumeric() => push_hex(&mut out, cp),
            Some(c @ ('^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/')) => {
                out.push(u16::from(b'\\'));
                out.push(c as u16);
            }
            Some('\t') => out.push_ascii("\\t"),
            Some('\n') => out.push_ascii("\\n"),
            Some('\x0B') => out.push_ascii("\\v"),
            Some('\x0C') => out.push_ascii("\\f"),
            Some('\r') => out.push_ascii("\\r"),
            Some(c) if ",-=<>#&!%:;@~'`\"".contains(c) || u16::try_from(cp).is_ok_and(crate::strings::is_space) => push_hex(&mut out, cp),
            // Un sustituto suelto.
            None => push_hex(&mut out, cp),
            Some(_) => {
                for k in 0..n {
                    out.push(s.at(i + k).unwrap_or(0));
                }
            }
        }
        i += n;
        rt.check_str_len(out.len())?;
        rt.work(16)?;
    }
    rt.finish_buf(out)
}

/// `\xHH` hasta 0xFF; `\uXXXX` por unidad UTF-16 en los demas.
fn push_hex(out: &mut StrBuf, cp: u32) {
    if cp <= 0xFF {
        out.push_ascii(&format!("\\x{cp:02x}"));
        return;
    }
    // Un sustituto suelto es una sola unidad; fuera del plano basico, dos.
    let mut units = [cp as u16, 0];
    let n = char::from_u32(cp).map_or(1, |c| c.encode_utf16(&mut units).len());
    for u in &units[..n] {
        out.push_ascii(&format!("\\u{u:04x}"));
    }
}

fn legacy_set_input(rt: &mut Runtime, a: Args) -> Res<Value> {
    let v = rt.arg(&a, 0);
    let id = rt.to_str_id(v)?;
    rt.legacy_input = Some(rt.s(id));
    Ok(Value::UNDEFINED)
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::RegExp);
    let c = rt.make_ctor("RegExp", 2, regexp_ctor, p);
    rt.protos[P::RegExpCtor as usize] = c;
    rt.species_getter(c);
    // Propiedades heredadas de la ultima coincidencia, que muchas bibliotecas aun usan.
    let legacy: [(&str, i32); 17] = [
        ("$1", 1),
        ("$2", 2),
        ("$3", 3),
        ("$4", 4),
        ("$5", 5),
        ("$6", 6),
        ("$7", 7),
        ("$8", 8),
        ("$9", 9),
        ("lastMatch", 11),
        ("$&", 11),
        ("lastParen", 12),
        ("$+", 12),
        ("leftContext", 13),
        ("$`", 13),
        ("rightContext", 14),
        ("$'", 14),
    ];
    for (n, m) in legacy {
        let g = rt.native_data(&format!("get {n}"), 0, legacy_get, m, Value::UNDEFINED);
        let s = rt.native_fn(&format!("set {n}"), 1, legacy_ignore);
        let k = rt.key(n);
        let _ = rt.define(c, k, crate::object::Desc::accessor(Value::obj(g), Value::obj(s), A_C));
    }
    rt.method(c, "escape", 1, escape);
    for n in ["input", "$_"] {
        let g = rt.native_data(&format!("get {n}"), 0, legacy_get, 10, Value::UNDEFINED);
        let s = rt.native_fn(&format!("set {n}"), 1, legacy_set_input);
        let k = rt.key(n);
        let _ = rt.define(c, k, crate::object::Desc::accessor(Value::obj(g), Value::obj(s), A_C));
    }
    let e = rt.method(p, "exec", 1, exec);
    rt.protos[P::RegExpExec as usize] = e;
    rt.method(p, "test", 1, test);
    rt.method(p, "toString", 0, to_string);
    rt.method(p, "compile", 2, compile);
    rt.getter(p, "source", get_source);
    rt.getter(p, "flags", get_flags);
    for (i, n) in ["hasIndices", "global", "ignoreCase", "multiline", "dotAll", "unicode", "unicodeSets", "sticky"].into_iter().enumerate() {
        rt.getter_magic(p, n, get_flag, i as i32);
    }
    rt.method_key(p, sym::MATCH, "[Symbol.match]", 1, sym_match);
    rt.method_key(p, sym::MATCH_ALL, "[Symbol.matchAll]", 1, sym_match_all);
    rt.method_key(p, sym::REPLACE, "[Symbol.replace]", 2, sym_replace);
    rt.method_key(p, sym::SEARCH, "[Symbol.search]", 1, sym_search);
    rt.method_key(p, sym::SPLIT, "[Symbol.split]", 2, sym_split);
    let empty = sk(atom::EMPTY);
    if let Ok(r) = rt.regexp_alloc(Value::obj(p), empty, empty)
        && let Some(ro) = r.as_obj()
        && let shape = rt.heap.obj(p).shape
        && let Some((slot, _)) = rt.heap.lookup(shape, atom::EXEC)
    {
        rt.regex_shapes = Some((rt.heap.obj(ro).shape, shape, slot));
    }
    let ip = rt.proto(P::RegExpIter);
    rt.method(ip, "next", 0, regexp_iter_next);
    rt.tag(ip, "RegExp String Iterator");
}
