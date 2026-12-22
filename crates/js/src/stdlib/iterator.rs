//! `Iterator`: el constructor abstracto, los ayudantes de `Iterator.prototype`, `Iterator.from`,
//! `concat`, `zip` y `zipKeyed`.
//!
//! Los ayudantes perezosos (y los de `concat` y `zip`) son un objeto `Kind::Helper` con el estado de
//! un generador; `Iterator.from` usa la misma clase de objeto con su propio prototipo.

use super::*;

const MAP: u8 = 0;
const FILTER: u8 = 1;
const TAKE: u8 = 2;
const DROP: u8 = 3;
const FLAT_MAP: u8 = 4;
const CONCAT: u8 = 5;
const ZIP: u8 = 6;
const ZIP_KEYED: u8 = 7;
const WRAP: u8 = 8;

const START: u8 = 0;
const YIELD: u8 = 1;
const RUNNING: u8 = 2;
const DONE: u8 = 3;

// Modos de `zip`.
const SHORTEST: u8 = 0;
const LONGEST: u8 = 1;
const STRICT: u8 = 2;

// Metodos que consumen el iterador.
const REDUCE: i32 = 0;
const TO_ARRAY: i32 = 1;
const FOR_EACH: i32 = 2;
const SOME: i32 = 3;
const EVERY: i32 = 4;
const FIND: i32 = 5;
const NAMES: [&str; 6] = ["reduce", "toArray", "forEach", "some", "every", "find"];
const LAZY_NAMES: [&str; 5] = ["map", "filter", "take", "drop", "flatMap"];

/// Una cuenta finita que un doble ya no distingue de la siguiente (mayor que 2^53 - 1): la
/// especificacion la rechaza, con el mismo mensaje que las negativas (como V8).
fn unsafe_count(n: f64) -> bool {
    n.is_finite() && n > 9007199254740991.0
}

impl Runtime {
    fn new_helper(&mut self, proto: P, op: u8, mode: u8, count: f64, values: Vec<Value>) -> Res<Value> {
        self.charge(values.len() * 8 + 40)?;
        Ok(Value::obj(self.new_obj(proto, Kind::Helper(Box::new(HelperData { op, mode, state: START, count, values })))))
    }
    fn helper(&self, o: ObjId) -> Option<&HelperData> {
        match &self.heap.obj(o).kind {
            Kind::Helper(h) => Some(h),
            _ => None,
        }
    }
    /// El estado del ayudante `o`, ya comprobado que lo es.
    fn helper_mut(&mut self, o: ObjId) -> &mut HelperData {
        match &mut self.heap.obj_mut(o).kind {
            Kind::Helper(h) => h,
            _ => unreachable!("comprobado al entrar"),
        }
    }
    fn helper_value(&self, o: ObjId, i: usize) -> Value {
        self.helper(o).and_then(|h| h.values.get(i)).copied().unwrap_or(Value::EMPTY)
    }
    fn set_helper_value(&mut self, o: ObjId, i: usize, v: Value) {
        if let Some(x) = self.helper_mut(o).values.get_mut(i) {
            *x = v;
        }
    }

    /// GetIteratorDirect: el iterador y su `next`, que no tiene por que ser una funcion.
    fn iter_direct(&mut self, o: ObjId) -> Res<(Value, Value)> {
        let next = self.get_o(o, atom::NEXT)?;
        Ok((Value::obj(o), next))
    }

    /// GetIteratorFlattenable: un iterable o un iterador. Con `strings`, tambien una cadena.
    fn iter_flattenable(&mut self, v: Value, strings: bool, what: &str) -> Res<(Value, Value)> {
        if !v.is_object() && !(strings && v.is_string()) {
            // Los mensajes de V8: el de los elementos de `zip` no es el de `from`.
            let message = if what.starts_with("Iterator.zip") { format!("{} is not iterable", self.show(v)) } else { format!("{what} called on non-object") };
            return Err(self.type_err(&message));
        }
        let m = self.get_method(v, sym::ITERATOR)?;
        let it = if m.is_undefined() { v } else { self.call(m, v, &[])? };
        let Some(o) = it.as_obj() else {
            let s = self.show(it);
            return Err(self.type_err(&format!("{s} is not an object")));
        };
        self.iter_direct(o)
    }

    /// IteratorStep sin leer `value`: true si ha terminado.
    fn iter_skip(&mut self, it: Value, next: Value) -> Res<bool> {
        if let Some(io) = it.as_obj()
            && next == Value::obj(self.proto(P::ArrayIterNext))
            && let Some(r) = self.array_iter_fast(io)
        {
            return Ok(r.is_none());
        }
        let r = self.call(next, it, &[])?;
        let Some(ro) = r.as_obj() else {
            let s = self.show(r);
            return Err(self.type_err(&format!("Iterator result {s} is not an object")));
        };
        let done = self.get_o(ro, atom::DONE)?;
        Ok(self.truthy(done))
    }

    /// IteratorCloseAll: en orden inverso. Con `err`, se conserva y los errores de `return` se
    /// pierden; sin el, gana el primero que lance.
    fn close_all(&mut self, its: &[Value], mut err: Option<Value>) -> Res<()> {
        for &it in its.iter().rev() {
            match err {
                Some(e) => {
                    let r: Res<()> = self.iter_close_err(it, e);
                    if r == Err(Value::TERMINATE) {
                        return r;
                    }
                }
                None => {
                    if let Err(e) = self.iter_close(it) {
                        if e == Value::TERMINATE {
                            return Err(e);
                        }
                        err = Some(self.keep(e));
                    }
                }
            }
        }
        err.map_or(Ok(()), Err)
    }

    /// Los iteradores de un `zip` que siguen abiertos.
    fn zip_open(&mut self, h: ObjId) -> Vec<Value> {
        let Some(d) = self.helper(h) else { return Vec::new() };
        let open: Vec<Value> = (0..d.count as usize).map(|i| d.values[2 * i]).filter(|v| !v.is_empty()).collect();
        for &v in &open {
            self.keep(v);
        }
        open
    }

    fn zip_fail<T>(&mut self, h: ObjId, e: Value) -> Res<T> {
        let open = self.zip_open(h);
        self.keep(e);
        self.close_all(&open, Some(e))?;
        Err(e)
    }

    /// Una vuelta del cuerpo del ayudante: el valor que cede o `None` al terminar.
    fn helper_step(&mut self, h: ObjId) -> Res<Option<Value>> {
        let Some(d) = self.helper(h) else { return Ok(None) };
        let (op, mode, count) = (d.op, d.mode, d.count);
        let (it, next) = (self.helper_value(h, 0), self.helper_value(h, 1));
        match op {
            MAP => {
                let Some(v) = self.iter_step(it, next)? else { return Ok(None) };
                let f = self.helper_value(h, 2);
                let r = match self.call(f, Value::UNDEFINED, &[v, Value::number(count)]) {
                    Ok(r) => r,
                    Err(e) => return self.iter_close_err(it, e),
                };
                self.helper_mut(h).count = count + 1.0;
                Ok(Some(r))
            }
            FILTER => {
                let f = self.helper_value(h, 2);
                let mut i = count;
                let mark = self.tmp.len();
                loop {
                    self.tick()?;
                    let Some(v) = self.iter_step(it, next)? else { return Ok(None) };
                    self.keep(v);
                    let r = match self.call(f, Value::UNDEFINED, &[v, Value::number(i)]) {
                        Ok(r) => r,
                        Err(e) => return self.iter_close_err(it, e),
                    };
                    i += 1.0;
                    self.helper_mut(h).count = i;
                    if self.truthy(r) {
                        return Ok(Some(v));
                    }
                    self.tmp.truncate(mark);
                }
            }
            TAKE => {
                if count == 0.0 {
                    self.iter_close(it)?;
                    return Ok(None);
                }
                if count.is_finite() {
                    self.helper_mut(h).count = count - 1.0;
                }
                self.iter_step(it, next)
            }
            DROP => {
                let mut left = count;
                let mark = self.tmp.len();
                while left > 0.0 {
                    self.tick()?;
                    if left.is_finite() {
                        left -= 1.0;
                        self.helper_mut(h).count = left;
                    }
                    if self.iter_skip(it, next)? {
                        return Ok(None);
                    }
                    self.tmp.truncate(mark);
                }
                self.iter_step(it, next)
            }
            FLAT_MAP => {
                let mut i = count;
                let mark = self.tmp.len();
                loop {
                    self.tick()?;
                    let inner = self.helper_value(h, 3);
                    if !inner.is_empty() {
                        let inner_next = self.helper_value(h, 4);
                        match self.iter_step(inner, inner_next) {
                            Ok(Some(v)) => return Ok(Some(v)),
                            Ok(None) => self.set_helper_value(h, 3, Value::EMPTY),
                            Err(e) => return self.iter_close_err(it, e),
                        }
                        self.tmp.truncate(mark);
                        continue;
                    }
                    let Some(v) = self.iter_step(it, next)? else { return Ok(None) };
                    let f = self.helper_value(h, 2);
                    let r = self.call(f, Value::UNDEFINED, &[v, Value::number(i)]);
                    let (inner, inner_next) = match r.and_then(|m| self.iter_flattenable(m, false, "Iterator.prototype.flatMap")) {
                        Ok(x) => x,
                        Err(e) => return self.iter_close_err(it, e),
                    };
                    i += 1.0;
                    self.helper_mut(h).count = i;
                    self.set_helper_value(h, 3, inner);
                    self.set_helper_value(h, 4, inner_next);
                }
            }
            CONCAT => {
                let mut index = count as usize;
                let mark = self.tmp.len();
                loop {
                    self.tick()?;
                    let cur = self.helper_value(h, 0);
                    if cur.is_empty() {
                        let (open, iterable) = (self.helper_value(h, 2 + 2 * index), self.helper_value(h, 3 + 2 * index));
                        if open.is_empty() {
                            return Ok(None);
                        }
                        index += 1;
                        self.helper_mut(h).count = index as f64;
                        let r = self.call(open, iterable, &[])?;
                        let Some(o) = r.as_obj() else {
                            return Err(self.type_err("Result of the Symbol.iterator method is not an object"));
                        };
                        let (cur, cur_next) = self.iter_direct(o)?;
                        self.set_helper_value(h, 0, cur);
                        self.set_helper_value(h, 1, cur_next);
                        continue;
                    }
                    let cur_next = self.helper_value(h, 1);
                    match self.iter_step(cur, cur_next)? {
                        Some(v) => return Ok(Some(v)),
                        None => self.set_helper_value(h, 0, Value::EMPTY),
                    }
                    self.tmp.truncate(mark);
                }
            }
            _ => self.zip_step(h, count as usize, mode, op == ZIP_KEYED),
        }
    }

    /// IteratorZip: un valor de cada iterador. `values` es (iterador, next) por cada uno, luego el
    /// relleno y, en `zipKeyed`, las claves; un iterador ya terminado queda vacio.
    fn zip_step(&mut self, h: ObjId, n: usize, mode: u8, keyed: bool) -> Res<Option<Value>> {
        if n == 0 {
            return Ok(None);
        }
        let mut results = Vec::with_capacity(n);
        for i in 0..n {
            self.tick()?;
            let (it, next) = (self.helper_value(h, 2 * i), self.helper_value(h, 2 * i + 1));
            let v = if it.is_empty() {
                self.helper_value(h, 2 * n + i)
            } else {
                match self.iter_step(it, next) {
                    Ok(Some(v)) => v,
                    Err(e) => {
                        self.set_helper_value(h, 2 * i, Value::EMPTY);
                        return self.zip_fail(h, e);
                    }
                    Ok(None) => {
                        self.set_helper_value(h, 2 * i, Value::EMPTY);
                        match mode {
                            SHORTEST => {
                                let open = self.zip_open(h);
                                self.close_all(&open, None)?;
                                return Ok(None);
                            }
                            STRICT => return self.zip_strict_end(h, n, i).map(|()| None),
                            _ => {
                                if self.zip_open(h).is_empty() {
                                    return Ok(None);
                                }
                                self.helper_value(h, 2 * n + i)
                            }
                        }
                    }
                }
            };
            results.push(self.keep(v));
        }
        if !keyed {
            self.charge(results.len() * 8)?;
            return Ok(Some(Value::obj(self.new_array(results))));
        }
        let o = self.new_obj_proto(Value::NULL, Kind::Plain);
        for (i, v) in results.into_iter().enumerate() {
            let k = self.helper_value(h, 3 * n + i);
            let k = self.to_key(k)?;
            self.create_data(o, k, v)?;
        }
        Ok(Some(Value::obj(o)))
    }

    /// Modo `strict`: el iterador `i` ha terminado, asi que han de terminar todos a la vez.
    fn zip_strict_end(&mut self, h: ObjId, n: usize, i: usize) -> Res<()> {
        let uneven = |rt: &mut Runtime| rt.type_err("Iterators passed to Iterator.zip in 'strict' mode must have the same length");
        if i != 0 {
            let e = uneven(self);
            return self.zip_fail(h, e);
        }
        for k in 1..n {
            let (it, next) = (self.helper_value(h, 2 * k), self.helper_value(h, 2 * k + 1));
            match self.iter_skip(it, next) {
                Err(e) => {
                    self.set_helper_value(h, 2 * k, Value::EMPTY);
                    return self.zip_fail(h, e);
                }
                Ok(true) => self.set_helper_value(h, 2 * k, Value::EMPTY),
                Ok(false) => {
                    let e = uneven(self);
                    return self.zip_fail(h, e);
                }
            }
        }
        Ok(())
    }

    /// El `return` de un ayudante sin terminar: cierra lo que tenga abierto.
    fn helper_close(&mut self, h: ObjId) -> Res<()> {
        let Some(d) = self.helper(h) else { return Ok(()) };
        let (op, state) = (d.op, d.state);
        let first = self.helper_value(h, 0);
        match op {
            MAP | FILTER | TAKE | DROP => self.iter_close(first),
            FLAT_MAP => {
                let inner = self.helper_value(h, 3);
                if !inner.is_empty()
                    && let Err(e) = self.iter_close(inner)
                {
                    return self.iter_close_err(first, e);
                }
                self.iter_close(first)
            }
            CONCAT if state != START && !first.is_empty() => self.iter_close(first),
            CONCAT => Ok(()),
            _ => {
                let open = self.zip_open(h);
                self.close_all(&open, None)
            }
        }
    }

    fn helper_finish(&mut self, h: ObjId) {
        let d = self.helper_mut(h);
        d.state = DONE;
        d.values = Vec::new();
    }
}

/// El `this` de `next` o `return` de un ayudante: su estado.
fn this_helper(rt: &mut Runtime, v: Value, method: &str) -> Res<(ObjId, u8)> {
    if let Some(o) = v.as_obj()
        && let Some(d) = rt.helper(o)
        && d.op != WRAP
    {
        return match d.state {
            RUNNING => Err(rt.type_err("Generator is already running")),
            s => Ok((o, s)),
        };
    }
    Err(rt.type_err(&format!("Iterator Helper.prototype.{method} called on incompatible receiver")))
}

fn helper_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (h, state) = this_helper(rt, a.this, "next")?;
    if state == DONE {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    rt.helper_mut(h).state = RUNNING;
    match rt.helper_step(h) {
        Ok(Some(v)) => {
            rt.helper_mut(h).state = YIELD;
            Ok(rt.iter_result(v, false))
        }
        Ok(None) => {
            rt.helper_finish(h);
            Ok(rt.iter_result(Value::UNDEFINED, true))
        }
        Err(e) => {
            rt.keep(e);
            rt.helper_finish(h);
            Err(e)
        }
    }
}

fn helper_return(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (h, state) = this_helper(rt, a.this, "return")?;
    if state != DONE {
        // Sin haber empezado, ya esta terminado mientras se cierra lo que envuelve.
        rt.helper_mut(h).state = if state == START { DONE } else { RUNNING };
        if state == START && rt.helper(h).is_some_and(|d| d.op == CONCAT) {
            rt.helper_finish(h);
        } else {
            let r = rt.helper_close(h);
            if let Err(e) = r {
                rt.keep(e);
            }
            rt.helper_finish(h);
            r?;
        }
    }
    Ok(rt.iter_result(Value::UNDEFINED, true))
}

/// `this` de un metodo de `Iterator.prototype`, que ha de ser un objeto.
fn this_iterator(rt: &mut Runtime, v: Value, method: &str) -> Res<ObjId> {
    match v.as_obj() {
        Some(o) => Ok(o),
        None => Err(rt.type_err(&format!("Iterator.prototype.{method} called on non-object"))),
    }
}

/// `map`, `filter`, `take`, `drop` y `flatMap` (selector: el ayudante).
fn lazy_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (op, _) = rt.fn_data(&a);
    let op = op as u8;
    let o = this_iterator(rt, a.this, LAZY_NAMES[op as usize])?;
    let arg = rt.arg(&a, 0);
    let mut count = 0.0;
    // Un argumento no valido cierra el iterador antes de lanzar.
    if op == TAKE || op == DROP {
        let n = match rt.to_number(arg) {
            Ok(n) => n,
            Err(e) => return rt.iter_close_err(a.this, e),
        };
        let int = n.trunc() + 0.0;
        if n.is_nan() || int < 0.0 || unsafe_count(int) {
            let shown = crate::numconv::num_to_string(n);
            let e = rt.range_err(&format!("{shown} must be positive"));
            return rt.iter_close_err(a.this, e);
        }
        count = int;
    } else if !rt.is_callable(arg) {
        let e = rt.not_fn(arg);
        return rt.iter_close_err(a.this, e);
    }
    let (it, next) = rt.iter_direct(o)?;
    let values = match op {
        TAKE | DROP => vec![it, next],
        FLAT_MAP => vec![it, next, arg, Value::EMPTY, Value::EMPTY],
        _ => vec![it, next, arg],
    };
    rt.new_helper(P::IteratorHelper, op, 0, count, values)
}

/// `reduce`, `toArray`, `forEach`, `some`, `every` y `find`.
fn consuming_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = this_iterator(rt, a.this, NAMES[which as usize])?;
    let f = rt.arg(&a, 0);
    if which != TO_ARRAY && !rt.is_callable(f) {
        let e = rt.not_fn(f);
        return rt.iter_close_err(a.this, e);
    }
    let (it, next) = rt.iter_direct(o)?;
    rt.keep(next);
    let mut i = 0.0;
    let mut acc = Value::UNDEFINED;
    if which == REDUCE {
        if a.argc > 1 {
            acc = rt.arg(&a, 1);
        } else {
            let Some(v) = rt.iter_step(it, next)? else {
                return Err(rt.type_err("Reduce of a done iterator with no initial value"));
            };
            acc = v;
            i = 1.0;
        }
        rt.keep(acc);
    }
    let out = if which == TO_ARRAY { Some(rt.new_array(Vec::new())) } else { None };
    let mut len = 0;
    let mark = rt.tmp.len();
    loop {
        rt.tick()?;
        let Some(v) = rt.iter_step(it, next)? else {
            return Ok(match which {
                REDUCE => acc,
                TO_ARRAY => out.map_or(Value::UNDEFINED, Value::obj),
                SOME => Value::FALSE,
                EVERY => Value::TRUE,
                _ => Value::UNDEFINED,
            });
        };
        rt.keep(v);
        if let Some(arr) = out {
            let k = rt.index_key(len);
            rt.create_data(arr, k, v)?;
            len += 1;
            rt.tmp.truncate(mark);
            rt.work(64)?;
            continue;
        }
        let index = Value::number(i);
        let r = if which == REDUCE { rt.call(f, Value::UNDEFINED, &[acc, v, index]) } else { rt.call(f, Value::UNDEFINED, &[v, index]) };
        let r = match r {
            Ok(r) => r,
            Err(e) => return rt.iter_close_err(it, e),
        };
        i += 1.0;
        let found = match which {
            SOME if rt.truthy(r) => Some(Value::TRUE),
            EVERY if !rt.truthy(r) => Some(Value::FALSE),
            FIND if rt.truthy(r) => Some(v),
            _ => None,
        };
        if let Some(x) = found {
            rt.iter_close(it)?;
            return Ok(x);
        }
        rt.tmp.truncate(mark);
        if which == REDUCE {
            acc = r;
            rt.keep(acc);
        }
    }
}

fn join(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = this_iterator(rt, a.this, "join")?;
    let s = rt.arg(&a, 0);
    let sep = if s.is_undefined() {
        Str::from_l1(b",")
    } else {
        match rt.to_str(s) {
            Ok(s) => s,
            Err(e) => return rt.iter_close_err(a.this, e),
        }
    };
    let (it, next) = rt.iter_direct(o)?;
    rt.keep(next);
    let mut buf = StrBuf::new();
    let mut first = true;
    let mark = rt.tmp.len();
    loop {
        rt.tick()?;
        let Some(v) = rt.iter_step(it, next)? else { return rt.finish_buf(buf) };
        if !first {
            buf.push_str(&sep);
        }
        first = false;
        if !v.is_nullish() {
            rt.keep(v);
            match rt.to_str(v) {
                Ok(s) => buf.push_str(&s),
                Err(e) => return rt.iter_close_err(it, e),
            }
        }
        if let Err(e) = rt.check_str_len(buf.len()) {
            return rt.iter_close_err(it, e);
        }
        rt.work(64)?;
        rt.tmp.truncate(mark);
    }
}

fn includes(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = this_iterator(rt, a.this, "includes")?;
    let target = rt.arg(&a, 0);
    let skip = rt.arg(&a, 1);
    let skip = if skip.is_undefined() {
        0.0
    } else {
        match skip.as_number() {
            Some(n) if n.is_infinite() || n.trunc() == n => n,
            _ => {
                let e = rt.type_err("skippedElements argument must be undefined or an integer");
                return rt.iter_close_err(a.this, e);
            }
        }
    };
    if skip < 0.0 || unsafe_count(skip) {
        let shown = crate::numconv::num_to_string(skip);
        let e = rt.range_err(&format!("{shown} must be positive"));
        return rt.iter_close_err(a.this, e);
    }
    let (it, next) = rt.iter_direct(o)?;
    rt.keep(next);
    let mut skipped = 0.0;
    let mark = rt.tmp.len();
    loop {
        rt.tick()?;
        let Some(v) = rt.iter_step(it, next)? else { return Ok(Value::FALSE) };
        if skipped < skip {
            skipped += 1.0;
        } else if rt.same_value_zero(v, target) {
            rt.iter_close(it)?;
            return Ok(Value::TRUE);
        }
        rt.tmp.truncate(mark);
    }
}

fn iterator_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Iterator requires 'new'"));
    }
    if a.new_target == Value::obj(a.callee) {
        return Err(rt.type_err("Abstract class Iterator not directly constructable"));
    }
    let p = rt.proto_from_ctor(a.new_target, P::Iterator)?;
    Ok(Value::obj(rt.new_obj_proto(p, Kind::Plain)))
}

/// `constructor` y `@@toStringTag` de `Iterator.prototype` son accesores (selector 0 y 1).
fn proto_get(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, ctor) = rt.fn_data(&a);
    Ok(if which == 0 { ctor } else { rt.str("Iterator") })
}

/// SetterThatIgnoresPrototypeProperties: define la propiedad propia en quien hereda.
fn proto_set(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let key = if which == 0 { atom::CONSTRUCTOR } else { sym::TO_STRING_TAG };
    let v = rt.arg(&a, 0);
    let Some(o) = a.this.as_obj() else { return Err(rt.type_err("Iterator setter called on non-object")) };
    if o == rt.proto(P::Iterator) {
        return Err(rt.readonly_err(key));
    }
    if rt.get_own(o, key)?.is_none() {
        rt.create_data(o, key, v)?;
    } else {
        rt.put(o, key, v)?;
    }
    Ok(Value::UNDEFINED)
}

fn from(rt: &mut Runtime, a: Args) -> Res<Value> {
    let v = rt.arg(&a, 0);
    let (it, next) = rt.iter_flattenable(v, true, "Iterator.from")?;
    rt.keep(next);
    // Lo que ya hereda de `Iterator.prototype` se devuelve tal cual.
    let base = rt.proto(P::Iterator);
    let Some(o) = it.as_obj() else { return Ok(it) };
    let mut p = o;
    loop {
        rt.tick()?;
        match rt.get_proto(p)?.as_obj() {
            Some(x) if x == base => return Ok(it),
            Some(x) => p = x,
            None => break,
        }
    }
    rt.new_helper(P::WrapIterator, WRAP, 0, 0.0, vec![it, next])
}

/// `next` (0) y `return` (1) del envoltorio de `Iterator.from`.
fn wrap_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (it, next) = match a.this.as_obj().and_then(|o| rt.helper(o)) {
        Some(d) if d.op == WRAP => (d.values[0], d.values[1]),
        _ => return Err(rt.type_err("Iterator wrapper method called on incompatible receiver")),
    };
    if which == 0 {
        return rt.call(next, it, &[]);
    }
    let m = rt.get_method(it, atom::RETURN)?;
    if m.is_undefined() {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    rt.call(m, it, &[])
}

fn concat(rt: &mut Runtime, a: Args) -> Res<Value> {
    let mut values = vec![Value::EMPTY, Value::EMPTY];
    for i in 0..a.argc as usize {
        rt.tick()?;
        let item = rt.arg(&a, i);
        if !item.is_object() {
            return Err(rt.type_err("Iterator.concat called on non-object"));
        }
        let m = rt.get_method(item, sym::ITERATOR)?;
        if m.is_undefined() {
            let s = rt.show(item);
            return Err(rt.type_err(&format!("{s} is not iterable")));
        }
        rt.keep(m);
        values.push(m);
        values.push(item);
    }
    rt.new_helper(P::IteratorHelper, CONCAT, 0, 0.0, values)
}

/// El objeto de opciones de `zip` y `zipKeyed`: el modo y, con `longest`, el relleno.
fn zip_options(rt: &mut Runtime, v: Value) -> Res<(u8, Value)> {
    if v.is_undefined() {
        return Ok((SHORTEST, Value::UNDEFINED));
    }
    let Some(o) = v.as_obj() else { return Err(rt.type_err("Iterator.zip options must be an object")) };
    let k = rt.key("mode");
    let m = rt.get_o(o, k)?;
    let mode = if m.is_undefined() {
        SHORTEST
    } else {
        let name = if m.is_string() { Some(rt.to_rust_string(m)?) } else { None };
        match name.as_deref() {
            Some("shortest") => SHORTEST,
            Some("longest") => LONGEST,
            Some("strict") => STRICT,
            _ => return Err(rt.type_err("Iterator.zip mode must be 'shortest', 'longest' or 'strict'")),
        }
    };
    let mut padding = Value::UNDEFINED;
    if mode == LONGEST {
        let k = rt.key("padding");
        padding = rt.get_o(o, k)?;
        if !padding.is_undefined() && !padding.is_object() {
            return Err(rt.type_err("Iterator.zip padding must be an object"));
        }
        rt.keep(padding);
    }
    Ok((mode, padding))
}

/// Cierra los iteradores ya abiertos por un fallo al preparar un `zip`.
fn zip_abort<T>(rt: &mut Runtime, its: &[(Value, Value)], e: Value) -> Res<T> {
    let open: Vec<Value> = its.iter().map(|x| x.0).collect();
    rt.keep(e);
    rt.close_all(&open, Some(e))?;
    Err(e)
}

fn zip(rt: &mut Runtime, a: Args) -> Res<Value> {
    let iterables = rt.arg(&a, 0);
    if !iterables.is_object() {
        return Err(rt.type_err("Iterator.zip called on non-object"));
    }
    let options = rt.arg(&a, 1);
    let (mode, padding_option) = zip_options(rt, options)?;
    let (input, input_next) = rt.get_iterator(iterables)?;
    rt.keep(input);
    rt.keep(input_next);
    let mut its: Vec<(Value, Value)> = Vec::new();
    loop {
        rt.tick()?;
        let v = match rt.iter_step(input, input_next) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) => return zip_abort(rt, &its, e),
        };
        rt.keep(v);
        match rt.iter_flattenable(v, false, "Iterator.zip") {
            Ok((it, next)) => {
                rt.keep(it);
                rt.keep(next);
                its.push((it, next));
            }
            Err(e) => {
                let mut all = vec![(input, input_next)];
                all.extend_from_slice(&its);
                return zip_abort(rt, &all, e);
            }
        }
        rt.charge(16)?;
    }
    let n = its.len();
    let mut padding = vec![Value::UNDEFINED; n];
    if mode == LONGEST && !padding_option.is_undefined() {
        let (pad, pad_next) = match rt.get_iterator(padding_option) {
            Ok(x) => x,
            Err(e) => return zip_abort(rt, &its, e),
        };
        rt.keep(pad);
        rt.keep(pad_next);
        let mut more = true;
        for slot in &mut padding {
            if !more {
                break;
            }
            match rt.iter_step(pad, pad_next) {
                Ok(Some(v)) => *slot = rt.keep(v),
                Ok(None) => more = false,
                Err(e) => return zip_abort(rt, &its, e),
            }
        }
        if more && let Err(e) = rt.iter_close(pad) {
            return zip_abort(rt, &its, e);
        }
    }
    let mut values = Vec::with_capacity(3 * n);
    for (it, next) in its {
        values.extend_from_slice(&[it, next]);
    }
    values.extend_from_slice(&padding);
    rt.new_helper(P::IteratorHelper, ZIP, mode, n as f64, values)
}

fn zip_keyed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let iterables = rt.arg(&a, 0);
    let Some(source) = iterables.as_obj() else { return Err(rt.type_err("Iterator.zipKeyed called on non-object")) };
    let options = rt.arg(&a, 1);
    let (mode, padding_option) = zip_options(rt, options)?;
    let all = rt.own_keys(source)?;
    for &k in &all {
        rt.keep_key(k);
    }
    let mut keys = Vec::new();
    let mut its: Vec<(Value, Value)> = Vec::new();
    for k in all {
        rt.tick()?;
        let step: Res<Option<(Value, Value)>> = (|| {
            let Some(d) = rt.get_own(source, k)? else { return Ok(None) };
            if d.attrs & A_E == 0 {
                return Ok(None);
            }
            let v = rt.get_o(source, k)?;
            if v.is_undefined() {
                return Ok(None);
            }
            rt.iter_flattenable(v, false, "Iterator.zipKeyed").map(Some)
        })();
        match step {
            Ok(Some((it, next))) => {
                rt.keep(it);
                rt.keep(next);
                its.push((it, next));
                let key = rt.key_value(k);
                keys.push(rt.keep(key));
            }
            Ok(None) => {}
            Err(e) => return zip_abort(rt, &its, e),
        }
        rt.charge(24)?;
    }
    let n = its.len();
    let mut padding = vec![Value::UNDEFINED; n];
    if let Some(p) = padding_option.as_obj()
        && mode == LONGEST
    {
        for (slot, &key) in padding.iter_mut().zip(&keys) {
            let v = rt.to_key(key).and_then(|k| rt.get_o(p, k));
            match v {
                Ok(v) => *slot = rt.keep(v),
                Err(e) => return zip_abort(rt, &its, e),
            }
        }
    }
    let mut values = Vec::with_capacity(4 * n);
    for (it, next) in its {
        values.extend_from_slice(&[it, next]);
    }
    values.extend_from_slice(&padding);
    values.extend_from_slice(&keys);
    rt.new_helper(P::IteratorHelper, ZIP_KEYED, mode, n as f64, values)
}

pub(crate) fn init(rt: &mut Runtime) {
    let ip = rt.proto(P::Iterator);
    let ctor = rt.native_fn("Iterator", 0, iterator_ctor);
    rt.heap.obj_mut(ctor).flags |= oflags::CTOR;
    rt.heap.add_prop(ctor, atom::PROTOTYPE, 0, Value::obj(ip));
    let k = rt.key("Iterator");
    let g = rt.global;
    rt.def(g, k, Value::obj(ctor), A_WC);
    for (which, key, name) in [(0, atom::CONSTRUCTOR, "constructor"), (1, sym::TO_STRING_TAG, "[Symbol.toStringTag]")] {
        let get = rt.native_data(&format!("get {name}"), 0, proto_get, which, Value::obj(ctor));
        let set = rt.native_data(&format!("set {name}"), 1, proto_set, which, Value::UNDEFINED);
        let _ = rt.define(ip, key, Desc::accessor(Value::obj(get), Value::obj(set), A_C));
    }
    for which in [REDUCE, TO_ARRAY, FOR_EACH, SOME, EVERY, FIND] {
        let len = u32::from(which != TO_ARRAY);
        rt.method_magic(ip, NAMES[which as usize], len, consuming_method, which);
    }
    for op in [MAP, FILTER, TAKE, DROP, FLAT_MAP] {
        rt.method_magic(ip, LAZY_NAMES[op as usize], 1, lazy_method, i32::from(op));
    }
    rt.method(ip, "join", 1, join);
    rt.method(ip, "includes", 1, includes);
    rt.method(ctor, "from", 1, from);
    rt.method(ctor, "concat", 0, concat);
    rt.method(ctor, "zip", 1, zip);
    rt.method(ctor, "zipKeyed", 1, zip_keyed);

    let hp = rt.proto(P::IteratorHelper);
    rt.heap.obj_mut(hp).proto = Value::obj(ip).into();
    rt.method(hp, "next", 0, helper_next);
    rt.method(hp, "return", 0, helper_return);
    rt.tag(hp, "Iterator Helper");
    let wp = rt.proto(P::WrapIterator);
    rt.heap.obj_mut(wp).proto = Value::obj(ip).into();
    rt.method_magic(wp, "next", 0, wrap_op, 0);
    rt.method_magic(wp, "return", 0, wrap_op, 1);
}
