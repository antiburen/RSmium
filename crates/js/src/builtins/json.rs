//! JSON.

use super::*;
use crate::numconv;
use std::collections::HashMap;
use std::rc::Rc;

/// Anidamiento maximo al analizar o serializar.
const MAX_DEPTH: usize = 2000;
/// Anidamiento maximo al recorrer el resultado con un `reviver`.
const MAX_REVIVE: usize = 400;

/// Un valor tal como salio del texto, para el `source` que recibe el `reviver`.
struct Source {
    value: Value,
    start: usize,
    end: usize,
    /// Los elementos de un array.
    elems: Vec<Source>,
    /// Las propiedades de un objeto; de una clave repetida, la ultima.
    props: HashMap<PropKey, Source>,
}

struct Parser<'a> {
    s: View<'a>,
    i: usize,
    /// Primera clave del ultimo objeto abierto a cada profundidad: la forma vacia tiene tantas
    /// transiciones que no guarda la ultima. Sigue viva mientras dure el analisis: la usa un
    /// objeto del resultado parcial, que esta en las raices temporales.
    first: Vec<PropKey>,
}

enum Frame {
    Arr(ObjId),
    Obj(ObjId, PropKey),
}

impl Parser<'_> {
    fn ws(&mut self) {
        while matches!(self.s.at(self.i), Some(32 | 9 | 10 | 13)) {
            self.i += 1;
        }
    }
    fn fail<T>(&self, rt: &mut Runtime) -> Res<T> {
        let msg = match self.s.at(self.i) {
            Some(c) => format!("Unexpected token '{}' in JSON at position {}", String::from_utf16_lossy(&[c]), self.i),
            None => "Unexpected end of JSON input".to_string(),
        };
        Err(rt.err(ErrKind::Syntax, &msg))
    }
    fn lit(&mut self, text: &str) -> bool {
        let ok = text.bytes().enumerate().all(|(k, b)| self.s.at(self.i + k) == Some(b as u16));
        if ok {
            self.i += text.len();
        }
        ok
    }
    fn string(&mut self, rt: &mut Runtime) -> Res<Str> {
        self.i += 1;
        let start = self.i;
        // Tramo sin escapes: se copia directamente.
        if let View::L1(b) = self.s {
            let run = b[start..].iter().position(|&c| c == 34 || c == 92 || c < 32).unwrap_or(b.len() - start);
            self.i += run;
            if b.get(self.i) == Some(&34) {
                self.i += 1;
                return Ok(Str::from_l1(&b[start..start + run]));
            }
        }
        loop {
            match self.s.at(self.i) {
                Some(34) => {
                    let r = Str::from_u16(&self.s.slice(start, self.i).to_units());
                    self.i += 1;
                    return Ok(r);
                }
                Some(92) => break,
                Some(c) if c >= 32 => self.i += 1,
                _ => return self.fail(rt),
            }
        }
        let mut b = StrBuf::new();
        b.push_view(self.s.slice(start, self.i));
        loop {
            let Some(c) = self.s.at(self.i) else { return self.fail(rt) };
            self.i += 1;
            match c {
                34 => return Ok(b.finish()),
                92 => {
                    let Some(e) = self.s.at(self.i) else { return self.fail(rt) };
                    self.i += 1;
                    b.push(match e {
                        34 | 92 | 47 => e,
                        98 => 8,
                        102 => 12,
                        110 => 10,
                        114 => 13,
                        116 => 9,
                        117 => {
                            let mut v = 0u32;
                            for _ in 0..4 {
                                let d = self.s.at(self.i).filter(|&c| c < 128).and_then(|c| (c as u8 as char).to_digit(16));
                                let Some(d) = d else { return self.fail(rt) };
                                v = v * 16 + d;
                                self.i += 1;
                            }
                            v as u16
                        }
                        _ => {
                            self.i -= 1;
                            return self.fail(rt);
                        }
                    });
                }
                c if c < 32 => {
                    self.i -= 1;
                    return self.fail(rt);
                }
                c => b.push(c),
            }
        }
    }
    /// Clave de una propiedad de `o`. Los objetos de una lista suelen repetir las mismas
    /// claves en el mismo orden: se prueba antes con la siguiente de la ultima vez.
    fn key(&mut self, rt: &mut Runtime, o: ObjId) -> Res<PropKey> {
        let guess = rt.heap.next_key(rt.heap.obj(o).shape);
        self.key_guess(rt, guess)
    }
    /// Primera clave de un objeto nuevo, a la profundidad `depth`.
    fn first_key(&mut self, rt: &mut Runtime, o: ObjId, depth: usize) -> Res<PropKey> {
        let mut guess = rt.heap.next_key(rt.heap.obj(o).shape);
        if guess.is_none() {
            guess = self.first.get(depth).copied();
        }
        let k = self.key_guess(rt, guess)?;
        if self.first.len() <= depth {
            self.first.resize(depth + 1, k);
        }
        self.first[depth] = k;
        Ok(k)
    }
    /// Lee una clave probando antes si es `guess`.
    fn key_guess(&mut self, rt: &mut Runtime, guess: Option<PropKey>) -> Res<PropKey> {
        if let Some(k) = guess
            && let PropKey::Str(id) = k
            && let (View::L1(b), Some(View::L1(t))) = (self.s, rt.heap.str_flat(id).map(|s| s.view()))
            && b[self.i + 1..].starts_with(t)
            && b.get(self.i + 1 + t.len()) == Some(&34)
            && !t.iter().any(|&c| c == 92 || c < 32)
        {
            self.i += t.len() + 2;
            return Ok(k);
        }
        let k = self.string(rt)?;
        Ok(rt.key_of_str(k))
    }
    fn number(&mut self, rt: &mut Runtime) -> Res<Value> {
        let start = self.i;
        // Enteros cortos.
        let (mut n, mut i) = (0i64, start);
        while let Some(c @ 48..=57) = self.s.at(i)
            && i - start < 15
        {
            n = n * 10 + (c - 48) as i64;
            i += 1;
        }
        if i > start && !matches!(self.s.at(i), Some(46 | 101 | 69 | 48..=57)) && (i == start + 1 || self.s.at(start) != Some(48)) {
            self.i = i;
            return Ok(Value::number(n as f64));
        }
        let digit = |p: &Self, i: usize| p.s.at(i).is_some_and(|c| (48..58).contains(&c));
        if self.s.at(self.i) == Some(45) {
            self.i += 1;
        }
        if self.s.at(self.i) == Some(48) {
            self.i += 1;
        } else if digit(self, self.i) {
            while digit(self, self.i) {
                self.i += 1;
            }
        } else {
            return self.fail(rt);
        }
        if self.s.at(self.i) == Some(46) {
            self.i += 1;
            if !digit(self, self.i) {
                return self.fail(rt);
            }
            while digit(self, self.i) {
                self.i += 1;
            }
        }
        if matches!(self.s.at(self.i), Some(101 | 69)) {
            self.i += 1;
            if matches!(self.s.at(self.i), Some(43 | 45)) {
                self.i += 1;
            }
            if !digit(self, self.i) {
                return self.fail(rt);
            }
            while digit(self, self.i) {
                self.i += 1;
            }
        }
        let text: Vec<u8> = self.s.slice(start, self.i).iter().map(|c| c as u8).collect();
        Ok(Value::number(numconv::parse_decimal(&text)))
    }

    /// Analiza un valor sin recursion nativa: los contenedores abiertos van en una pila.
    fn value(&mut self, rt: &mut Runtime) -> Res<Value> {
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            self.ws();
            // Fase 1: un valor (o la apertura de un contenedor).
            let mut v = match self.s.at(self.i) {
                Some(123) => {
                    self.i += 1;
                    self.ws();
                    let o = rt.new_object();
                    if self.s.at(self.i) == Some(125) {
                        self.i += 1;
                        Value::obj(o)
                    } else {
                        if self.s.at(self.i) != Some(34) {
                            return self.fail(rt);
                        }
                        let key = self.first_key(rt, o, stack.len())?;
                        self.ws();
                        if self.s.at(self.i) != Some(58) {
                            return self.fail(rt);
                        }
                        self.i += 1;
                        stack.push(Frame::Obj(o, key));
                        if stack.len() > MAX_DEPTH {
                            return Err(rt.range_err("JSON nesting is too deep"));
                        }
                        continue;
                    }
                }
                Some(91) => {
                    self.i += 1;
                    self.ws();
                    let a = rt.new_array(Vec::new());
                    if self.s.at(self.i) == Some(93) {
                        self.i += 1;
                        Value::obj(a)
                    } else {
                        stack.push(Frame::Arr(a));
                        if stack.len() > MAX_DEPTH {
                            return Err(rt.range_err("JSON nesting is too deep"));
                        }
                        continue;
                    }
                }
                Some(34) => {
                    let s = self.string(rt)?;
                    rt.heap.charge(s.len());
                    rt.new_string(s)
                }
                Some(116) if self.lit("true") => Value::TRUE,
                Some(102) if self.lit("false") => Value::FALSE,
                Some(110) if self.lit("null") => Value::NULL,
                Some(45 | 48..=57) => self.number(rt)?,
                _ => return self.fail(rt),
            };
            // Fase 2: se entrega el valor al contenedor abierto y se cierran los terminados.
            loop {
                let Some(top) = stack.last_mut() else { return Ok(v) };
                self.ws();
                match top {
                    Frame::Arr(a) => {
                        let a = *a;
                        rt.array_push(a, v)?;
                        match self.s.at(self.i) {
                            Some(44) => {
                                self.i += 1;
                                break;
                            }
                            Some(93) => {
                                self.i += 1;
                                stack.pop();
                                v = Value::obj(a);
                            }
                            _ => return self.fail(rt),
                        }
                    }
                    Frame::Obj(o, key) => {
                        let (o, k) = (*o, *key);
                        if matches!(k, PropKey::Index(_)) {
                            rt.def(o, k, v, A_WEC);
                        } else if rt.heap.add_by_transition(o, k, A_WEC, v) {
                            // Lo habitual: objetos con las mismas claves en el mismo orden.
                        } else if rt.heap.lookup(rt.heap.obj(o).shape, k).is_none() {
                            rt.heap.add_prop(o, k, A_WEC, v);
                        } else {
                            rt.def(o, k, v, A_WEC);
                        }
                        match self.s.at(self.i) {
                            Some(44) => {
                                self.i += 1;
                                self.ws();
                                if self.s.at(self.i) != Some(34) {
                                    return self.fail(rt);
                                }
                                let nk = self.key(rt, o)?;
                                self.ws();
                                if self.s.at(self.i) != Some(58) {
                                    return self.fail(rt);
                                }
                                self.i += 1;
                                if let Some(Frame::Obj(_, key)) = stack.last_mut() {
                                    *key = nk;
                                }
                                break;
                            }
                            Some(125) => {
                                self.i += 1;
                                stack.pop();
                                v = Value::obj(o);
                            }
                            _ => return self.fail(rt),
                        }
                    }
                }
            }
            rt.work(64)?;
            if !rt.heap.fits(0) {
                return Err(rt.oom());
            }
        }
    }
}

impl Parser<'_> {
    /// Salta un valor (de un texto ya validado) sin recursion.
    fn skip_value(&mut self) {
        let mut depth = 0usize;
        while let Some(c) = self.s.at(self.i) {
            match c {
                34 => {
                    self.i += 1;
                    while let Some(c) = self.s.at(self.i)
                        && c != 34
                    {
                        self.i += if c == 92 { 2 } else { 1 };
                    }
                }
                91 | 123 => depth += 1,
                93 | 125 if depth == 0 => return,
                93 | 125 => depth -= 1,
                44 | 58 | 32 | 9 | 10 | 13 if depth == 0 => return,
                _ => {}
            }
            self.i += 1;
            if depth == 0 && matches!(c, 34 | 93 | 125) {
                return;
            }
        }
    }
    /// Donde esta en el texto cada parte de `v`, que es lo que salio de analizarlo. Los valores
    /// quedan en las raices temporales: el `reviver` puede soltarlos antes de compararlos.
    fn source(&mut self, rt: &mut Runtime, v: Value, depth: usize, bytes: &mut usize) -> Res<Source> {
        self.ws();
        let mut node = Source { value: v, start: self.i, end: self.i, elems: Vec::new(), props: HashMap::new() };
        if v.as_obj().is_some() || v.as_str().is_some() {
            rt.keep(v);
        }
        *bytes += 2 * std::mem::size_of::<Source>();
        if !rt.heap.fits(*bytes) {
            return Err(rt.oom());
        }
        rt.work(64)?;
        let open = self.s.at(self.i);
        // Una clave repetida puede dejar aqui texto de otro tipo que el valor: se salta.
        let walk = match v.as_obj() {
            Some(o) if depth <= MAX_REVIVE => match open {
                Some(91) => rt.is_array(v)?.then_some(o),
                Some(123) => (!rt.is_array(v)?).then_some(o),
                _ => None,
            },
            _ => None,
        };
        let Some(o) = walk else {
            self.skip_value();
            node.end = self.i;
            return Ok(node);
        };
        self.i += 1;
        loop {
            self.ws();
            match self.s.at(self.i) {
                Some(93 | 125) | None => break,
                Some(44) => {
                    self.i += 1;
                    continue;
                }
                _ => {}
            }
            if open == Some(91) {
                let child = rt.heap.elem(o, node.elems.len());
                let child = if child.is_empty() { Value::UNDEFINED } else { child };
                let child = self.source(rt, child, depth + 1, bytes)?;
                node.elems.push(child);
            } else {
                let name = self.string(rt)?;
                let k = rt.key_of_str(name);
                rt.keep_key(k);
                self.ws();
                self.i += 1;
                let child = rt.get_own(o, k)?.map_or(Value::UNDEFINED, |d| d.value);
                let child = self.source(rt, child, depth + 1, bytes)?;
                node.props.insert(k, child);
            }
        }
        self.i += 1;
        node.end = self.i;
        Ok(node)
    }
}

impl Runtime {
    pub(crate) fn json_parse(&mut self, text: &Str) -> Res<Value> {
        let mut p = Parser { s: text.view(), i: 0, first: Vec::new() };
        // El resultado parcial queda protegido por las raices temporales.
        let v = p.value(self)?;
        p.ws();
        if p.i < p.s.len() {
            return p.fail(self);
        }
        Ok(v)
    }
}

fn parse(rt: &mut Runtime, a: Args) -> Res<Value> {
    let text = rt.to_str(rt.arg(&a, 0))?;
    let v = rt.json_parse(&text)?;
    let reviver = rt.arg(&a, 1);
    if !rt.is_callable(reviver) {
        return Ok(v);
    }
    let root = rt.new_object();
    rt.def(root, atom::EMPTY, v, A_WEC);
    rt.keep(Value::obj(root));
    // El texto original solo se busca si el `reviver` puede leer su tercer argumento.
    let source = if reads_context(rt, reviver)? { Some(Parser { s: text.view(), i: 0, first: Vec::new() }.source(rt, v, 0, &mut 0)?) } else { None };
    Reviver { text: &text, f: reviver, context: source.is_some() }.revive(rt, root, atom::EMPTY, source.as_ref(), 0)
}

/// Si `f` puede ver un tercer argumento. No puede una funcion del script con dos parametros o
/// menos, sin resto ni `arguments` (un `eval` directo lo crea): a esa no se le prepara.
fn reads_context(rt: &mut Runtime, f: Value) -> Res<bool> {
    let Some(o) = f.as_obj().filter(|&o| rt.heap.func(o).is_some()) else { return Ok(true) };
    rt.compile_lazy(o)?;
    Ok(rt.heap.func(o).is_none_or(|d| d.code.nparams > 2 || d.code.flags & (crate::bytecode::flags::HAS_REST | crate::bytecode::flags::HAS_ARGS) != 0))
}

struct Reviver<'a> {
    text: &'a Str,
    f: Value,
    context: bool,
}

impl Reviver<'_> {
    fn revive(&self, rt: &mut Runtime, holder: ObjId, key: PropKey, source: Option<&Source>, depth: usize) -> Res<Value> {
        if depth > MAX_REVIVE {
            return Err(rt.range_err("JSON nesting is too deep"));
        }
        let v = rt.get_o(holder, key)?;
        rt.keep(v);
        // Si el valor ya no es el que salio del texto, no hay `source` ni para el ni para lo que
        // contiene.
        let source = source.filter(|s| rt.same_value(s.value, v));
        let context = if self.context { Some(self.make_context(rt, v, source)) } else { None };
        if let Some(o) = v.as_obj() {
            let array = rt.is_array(v)?;
            let keys = if array {
                let n = rt.length_of(o)?;
                (0..n).map(|i| rt.index_key(i)).collect()
            } else {
                rt.enum_keys(o)?
            };
            for &k in &keys {
                rt.keep_key(k);
            }
            for (i, k) in keys.into_iter().enumerate() {
                let child = source.and_then(|s| if array { s.elems.get(i) } else { s.props.get(&k) });
                let mark = rt.tmp.len();
                let nv = self.revive(rt, o, k, child, depth + 1)?;
                rt.tmp.truncate(mark);
                rt.keep(nv);
                if nv.is_undefined() {
                    rt.delete(o, k)?;
                } else {
                    rt.define(o, k, Desc::data(nv, A_WEC))?;
                }
            }
        }
        let kv = rt.key_value(key);
        let args = [kv, v, context.unwrap_or(Value::UNDEFINED)];
        rt.call(self.f, Value::obj(holder), &args[..2 + usize::from(context.is_some())])
    }
    /// El tercer argumento: un objeto, con `source` si `v` es un primitivo tal como se leyo.
    fn make_context(&self, rt: &mut Runtime, v: Value, source: Option<&Source>) -> Value {
        let context = rt.new_object();
        rt.keep(Value::obj(context));
        if let Some(s) = source
            && v.as_obj().is_none()
        {
            let raw = rt.substr(self.text, s.start, s.end);
            let k = rt.key("source");
            rt.def(context, k, raw, A_WEC);
        }
        Value::obj(context)
    }
}

fn raw_json(rt: &mut Runtime, a: Args) -> Res<Value> {
    let text = rt.to_str(rt.arg(&a, 0))?;
    let edge = |i: usize| matches!(text.view().at(i), Some(9 | 10 | 13 | 32));
    if text.len() == 0 || edge(0) || edge(text.len() - 1) {
        return Err(rt.err(ErrKind::Syntax, "Invalid value for JSON.rawJSON"));
    }
    if matches!(text.view().at(0), Some(91 | 123)) {
        return Err(rt.err(ErrKind::Syntax, "JSON.rawJSON only accepts primitive values"));
    }
    rt.json_parse(&text)?;
    let o = rt.new_obj_proto(Value::NULL, Kind::RawJson);
    let raw = rt.new_string(text);
    let k = rt.key("rawJSON");
    rt.def(o, k, raw, A_E);
    rt.heap.obj_mut(o).flags &= !oflags::EXTENSIBLE;
    Ok(Value::obj(o))
}

fn is_raw_json(rt: &mut Runtime, a: Args) -> Res<Value> {
    let raw = rt.arg(&a, 0).as_obj().is_some_and(|o| matches!(rt.heap.obj(o).kind, Kind::RawJson));
    Ok(Value::boolean(raw))
}

pub(crate) fn quote(out: &mut StrBuf, s: View<'_>) {
    out.push(34);
    let n = s.len();
    if let (StrBuf::L1(out), View::L1(b)) = (&mut *out, s)
        && !b.iter().any(|&c| c < 32 || c == 34 || c == 92)
    {
        out.extend_from_slice(b);
        out.push(34);
        return;
    }
    for i in 0..n {
        let c = s.at(i).unwrap_or(0);
        match c {
            34 => out.push_ascii("\\\""),
            92 => out.push_ascii("\\\\"),
            8 => out.push_ascii("\\b"),
            12 => out.push_ascii("\\f"),
            10 => out.push_ascii("\\n"),
            13 => out.push_ascii("\\r"),
            9 => out.push_ascii("\\t"),
            0..=31 => out.push_ascii(&format!("\\u{c:04x}")),
            0xD800..=0xDBFF if s.at(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(&d)) => out.push(c),
            0xDC00..=0xDFFF if i > 0 && s.at(i - 1).is_some_and(|d| (0xD800..0xDC00).contains(&d)) => out.push(c),
            0xD800..=0xDFFF => out.push_ascii(&format!("\\u{c:04x}")),
            _ => out.push(c),
        }
    }
    out.push(34);
}

struct Ser {
    out: StrBuf,
    replacer: Value,
    allow: Option<Vec<PropKey>>,
    gap: Str,
    stack: Vec<ObjId>,
    /// Claves enumerables, ya entrecomilladas, de las formas vistas.
    shapes: IdMap<ShapeId, Rc<Vec<(PropKey, StrBuf)>>>,
    /// Recoleccion en la que se llenaron: despues los identificadores se reutilizan.
    gc: u64,
    /// Prototipos cuya cadena no tiene `toJSON`, con la version de esa clave al comprobarlo.
    no_to_json: Vec<(ObjId, u32)>,
    /// Recoleccion en la que se lleno `no_to_json`: tras otra, el identificador de un prototipo
    /// liberado puede ser ya el de otro objeto.
    no_to_json_gc: u64,
    /// Elementos escritos desde la ultima vez que se miro el limite del heap.
    steps: u32,
}

impl Ser {
    fn new(rt: &Runtime) -> Ser {
        Ser {
            out: StrBuf::new(),
            replacer: Value::UNDEFINED,
            allow: None,
            gap: Str::EMPTY,
            stack: Vec::new(),
            shapes: IdMap::default(),
            gc: rt.heap.gc_count,
            no_to_json: Vec::new(),
            no_to_json_gc: rt.heap.gc_count,
            steps: 0,
        }
    }
    /// Claves de un objeto corriente con forma compartida y solo propiedades de datos
    /// enumerables, en el orden de sus ranuras.
    fn shape_keys(&mut self, rt: &mut Runtime, o: ObjId) -> Option<Rc<Vec<(PropKey, StrBuf)>>> {
        let ob = rt.heap.obj(o);
        let shape = ob.shape;
        if self.allow.is_some() || !matches!(ob.kind, Kind::Plain) || rt.heap.is_dict(shape) {
            return None;
        }
        if self.gc != rt.heap.gc_count {
            self.gc = rt.heap.gc_count;
            self.shapes.clear();
        }
        if let Some(k) = self.shapes.get(&shape) {
            return Some(k.clone());
        }
        let keys = rt.heap.own_shape_keys(o);
        if !keys.iter().all(|(k, a)| matches!(k, PropKey::Str(_)) && a & (A_E | A_ACC) == A_E) {
            return None;
        }
        // El codigo que corre al serializar puede borrarlas y la lista se sigue usando.
        for &(k, _) in &keys {
            rt.keep_key(k);
        }
        let quoted = keys.into_iter().map(|(k, _)| {
            let mut b = StrBuf::new();
            quote(&mut b, rt.s(sk(k)).view());
            (k, b)
        });
        let list = Rc::new(quoted.collect::<Vec<_>>());
        if self.shapes.len() < 256 {
            self.shapes.insert(shape, list.clone());
        }
        Some(list)
    }
    /// `toJSON` no esta en `o` ni en su cadena de prototipos: lo habitual, y asi no se busca en
    /// cada objeto. Solo objetos corrientes y arrays; los prototipos comprobados quedan vigilados,
    /// de modo que anadirles `toJSON` (o cambiar su prototipo) cambia la version de la clave.
    fn lacks_to_json(&mut self, rt: &mut Runtime, o: ObjId) -> bool {
        let ob = rt.heap.obj(o);
        if !matches!(ob.kind, Kind::Plain | Kind::Array(_)) {
            return false;
        }
        let (shape, proto) = (ob.shape, ob.proto.as_obj());
        if rt.heap.lookup(shape, atom::TO_JSON).is_some() {
            return false;
        }
        let Some(p) = proto else { return true };
        if self.no_to_json_gc != rt.heap.gc_count {
            self.no_to_json_gc = rt.heap.gc_count;
            self.no_to_json.clear();
        }
        let epoch = rt.heap.epoch_of(atom::TO_JSON);
        if self.no_to_json.iter().any(|&(q, e)| q == p && e == epoch) {
            return true;
        }
        let mut chain = Some(p);
        for _ in 0..32 {
            let Some(q) = chain else {
                if self.no_to_json.len() >= 4 {
                    self.no_to_json.remove(0);
                }
                self.no_to_json.push((p, epoch));
                return true;
            };
            let x = rt.heap.obj(q);
            if !matches!(x.kind, Kind::Plain | Kind::Array(_)) || rt.heap.lookup(x.shape, atom::TO_JSON).is_some() {
                return false;
            }
            rt.heap.obj_mut(q).flags |= oflags::WATCHED;
            chain = rt.heap.obj(q).proto.as_obj();
        }
        false
    }
    fn newline(&mut self) {
        if self.gap.len() > 0 {
            self.out.push(10);
            for _ in 0..self.stack.len() {
                self.out.push_str(&self.gap);
            }
        }
    }
    /// Serializa `holder[key]`; devuelve false si el valor no produce texto.
    fn prop(&mut self, rt: &mut Runtime, holder: ObjId, key: PropKey) -> Res<bool> {
        let v = rt.get_o(holder, key)?;
        self.emit(rt, holder, key, v)
    }
    /// Serializa `v`, leido de `holder[key]`.
    fn emit(&mut self, rt: &mut Runtime, holder: ObjId, key: PropKey, mut v: Value) -> Res<bool> {
        if v.is_bigint() || v.as_obj().is_some_and(|o| !self.lacks_to_json(rt, o)) {
            let f = rt.get_v(v, atom::TO_JSON)?;
            if rt.is_callable(f) {
                let kv = rt.key_value(key);
                v = rt.call(f, v, &[kv])?;
            }
        }
        if !self.replacer.is_undefined() {
            let kv = rt.key_value(key);
            v = rt.call(self.replacer, Value::obj(holder), &[kv, v])?;
        }
        if let Some(o) = v.as_obj() {
            match rt.heap.obj(o).kind {
                Kind::RawJson => {
                    // Esta congelado y su texto es un primitivo ya validado.
                    let k = rt.key("rawJSON");
                    let raw = rt.get_o(o, k)?;
                    let raw = rt.to_str(raw)?;
                    self.out.push_str(&raw);
                    self.room_now(rt)?;
                    rt.check_str_len(self.out.len())?;
                    return Ok(true);
                }
                Kind::Prim(p) if p.is_number() => v = Value::number(rt.to_number(v)?),
                Kind::Prim(p) if p.is_string() => v = rt.to_string(v)?,
                Kind::Prim(p) if p.as_bool().is_some() || p.is_bigint() => v = p,
                _ => {}
            }
        }
        match v.v() {
            V::Null => self.out.push_ascii("null"),
            V::Bool(b) => self.out.push_ascii(if b { "true" } else { "false" }),
            V::Num(n) => {
                if n.trunc() == n && n.abs() < 1e15 {
                    self.out.push_str(&Str::from_int(n as i64));
                } else if n.is_finite() {
                    self.out.push_ascii(numconv::num_text(n).as_str());
                } else {
                    self.out.push_ascii("null");
                }
            }
            V::Str(s) => {
                let st = rt.s(s);
                let long = st.len() > 1024;
                quote(&mut self.out, st.view());
                if long {
                    self.room_now(rt)?;
                }
            }
            V::Big(_) => return Err(rt.type_err("Do not know how to serialize a BigInt")),
            V::Obj(o) if !rt.is_callable(v) => {
                if self.stack.contains(&o) {
                    return Err(rt.type_err("Converting circular structure to JSON"));
                }
                if self.stack.len() > MAX_DEPTH.min(rt.limits.native_depth as usize * 4) {
                    return Err(rt.range_err("JSON nesting is too deep"));
                }
                self.stack.push(o);
                let r = rt.with_pinned([v], |rt| if rt.is_array(v)? { self.array(rt, o) } else { self.object(rt, o) });
                self.stack.pop();
                r?;
            }
            _ => return Ok(false),
        }
        rt.check_str_len(self.out.len())?;
        Ok(true)
    }
    fn array(&mut self, rt: &mut Runtime, o: ObjId) -> Res<()> {
        let n = rt.length_of(o)?;
        self.out.push(91);
        for i in 0..n {
            if i > 0 {
                self.out.push(44);
            }
            self.newline();
            let k = rt.index_key(i);
            let direct = rt.heap.elem(o, i);
            let some = if direct.is_empty() { self.prop(rt, o, k)? } else { self.emit(rt, o, k, direct)? };
            if !some {
                self.out.push_ascii("null");
            }
            rt.work(64)?;
            self.room(rt)?;
        }
        if n > 0 {
            self.stack.pop();
            self.newline();
            self.stack.push(o);
        }
        self.out.push(93);
        Ok(())
    }
    fn object(&mut self, rt: &mut Runtime, o: ObjId) -> Res<()> {
        if let Some(keys) = self.shape_keys(rt, o) {
            let (shape, gc) = (rt.heap.obj(o).shape, rt.heap.gc_count);
            self.out.push(123);
            let mut any = false;
            for (i, (k, text)) in keys.iter().enumerate() {
                let mark = self.out.len();
                if any {
                    self.out.push(44);
                }
                self.newline();
                self.out.push_buf(text);
                self.out.push(58);
                if self.gap.len() > 0 {
                    self.out.push(32);
                }
                // Serializar un valor puede ejecutar codigo que altere el objeto.
                let ob = rt.heap.obj(o);
                let some = if ob.shape == shape && rt.heap.gc_count == gc {
                    let v = ob.slots[i];
                    self.emit(rt, o, *k, v)?
                } else {
                    self.prop(rt, o, *k)?
                };
                if some {
                    any = true;
                } else {
                    self.truncate(mark);
                }
                rt.work(64)?;
                self.room(rt)?;
            }
            self.close(o, any);
            return Ok(());
        }
        let keys = match &self.allow {
            Some(k) => k.clone(),
            None => rt.enum_keys(o)?,
        };
        for &k in &keys {
            rt.keep_key(k);
        }
        self.out.push(123);
        let mut any = false;
        for k in keys {
            let mark = self.out.len();
            if any {
                self.out.push(44);
            }
            self.newline();
            let kv = rt.key_value(k);
            let ks = rt.to_str(kv)?;
            quote(&mut self.out, ks.view());
            self.out.push(58);
            if self.gap.len() > 0 {
                self.out.push(32);
            }
            if self.prop(rt, o, k)? {
                any = true;
            } else {
                self.truncate(mark);
            }
            rt.work(64)?;
            self.room(rt)?;
        }
        self.close(o, any);
        Ok(())
    }
    /// El texto que se va escribiendo ocupa memoria antes de ser cadena: cuenta para el limite
    /// del heap (sin esto, `JSON.stringify(Array(1e8))` escribiria medio GB antes de fallar).
    /// Se mira cada 64 elementos (y tras cada cadena larga): entre medias crece poco.
    #[inline]
    fn room(&mut self, rt: &mut Runtime) -> Res<()> {
        self.steps += 1;
        if self.steps < 64 { Ok(()) } else { self.room_now(rt) }
    }
    #[inline(never)]
    fn room_now(&mut self, rt: &mut Runtime) -> Res<()> {
        self.steps = 0;
        let bytes = match &self.out {
            StrBuf::L1(v) => v.len(),
            StrBuf::U16(v) => v.len() * 2,
        };
        if !rt.heap.fits(bytes) { Err(rt.oom()) } else { Ok(()) }
    }
    fn close(&mut self, o: ObjId, any: bool) {
        if any {
            self.stack.pop();
            self.newline();
            self.stack.push(o);
        }
        self.out.push(125);
    }
    fn truncate(&mut self, n: usize) {
        match &mut self.out {
            StrBuf::L1(v) => v.truncate(n),
            StrBuf::U16(v) => v.truncate(n),
        }
    }
}

fn stringify(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (value, replacer, space) = (rt.arg(&a, 0), rt.arg(&a, 1), rt.arg(&a, 2));
    let mut ser = Ser::new(rt);
    if rt.is_callable(replacer) {
        ser.replacer = replacer;
    } else if rt.is_array(replacer)?
        && let Some(ro) = replacer.as_obj()
    {
        let n = rt.length_of(ro)?;
        let mut list: Vec<PropKey> = Vec::new();
        for i in 0..n {
            let v = rt.elem(ro, i)?;
            let item = match v.v() {
                V::Str(_) | V::Num(_) => Some(v),
                V::Obj(o) if matches!(rt.heap.obj(o).kind, Kind::Prim(p) if p.is_string() || p.is_number()) => Some(v),
                _ => None,
            };
            if let Some(v) = item {
                let s = rt.to_string(v)?;
                let k = rt.to_key(s)?;
                if !list.contains(&k) {
                    rt.keep_key(k);
                    list.push(k);
                }
            }
        }
        ser.allow = Some(list);
    }
    let mut space = space;
    if let Some(o) = space.as_obj() {
        match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.is_number() => space = Value::number(rt.to_number(space)?),
            Kind::Prim(p) if p.is_string() => space = rt.to_string(space)?,
            _ => {}
        }
    }
    if let Some(n) = space.as_number() {
        let n = n.clamp(0.0, 10.0) as usize;
        ser.gap = Str::from_l1(&b"          "[..n]);
    } else if let Some(s) = space.as_str() {
        let st = rt.s(s);
        ser.gap = st.sub(0, st.len().min(10));
    }
    let holder = rt.new_object();
    rt.keep(Value::obj(holder));
    rt.def(holder, atom::EMPTY, value, A_WEC);
    if !ser.prop(rt, holder, atom::EMPTY)? {
        return Ok(Value::UNDEFINED);
    }
    rt.finish_buf(ser.out)
}

pub(super) fn init(rt: &mut Runtime) {
    let j = rt.new_object();
    rt.method(j, "parse", 2, parse);
    rt.method(j, "stringify", 3, stringify);
    rt.method(j, "rawJSON", 1, raw_json);
    rt.method(j, "isRawJSON", 1, is_raw_json);
    rt.tag(j, "JSON");
    let (g, k) = (rt.global, rt.key("JSON"));
    rt.def(g, k, Value::obj(j), A_WC);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El cache de prototipos sin `toJSON` no sobrevive a una recoleccion completa: el
    /// identificador de un prototipo liberado puede ser despues el de otro objeto, con `toJSON`.
    #[test]
    fn cache_de_tojson_tras_recoleccion() {
        let mut rt = Runtime::new(crate::Limits::default());
        let p = rt.new_object();
        let a = rt.new_object();
        let con = rt.new_object();
        let _vivos = [rt.root(Value::obj(p)), rt.root(Value::obj(a)), rt.root(Value::obj(con))];
        rt.heap.obj_mut(a).proto = Value::obj(p).into();
        rt.heap.add_prop(con, atom::TO_JSON, A_WEC, Value::TRUE);
        let mut ser = Ser::new(&rt);
        assert!(ser.lacks_to_json(&mut rt, a));
        // Otra cadena tras el mismo identificador sin pasar por quien cambia las versiones, como
        // si otro objeto ocupara el sitio de `p`: solo la recoleccion obliga a mirarla de nuevo.
        rt.heap.obj_mut(p).proto = Value::obj(con).into();
        assert!(ser.lacks_to_json(&mut rt, a), "sin recoleccion vale lo recordado");
        rt.collect_garbage();
        assert!(!ser.lacks_to_json(&mut rt, a));
    }
}
