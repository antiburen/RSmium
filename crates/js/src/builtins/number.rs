//! Number, Boolean y BigInt.

use super::*;
use crate::bigint::Big;
use crate::numconv;

fn this_number(rt: &mut Runtime, v: Value) -> Res<f64> {
    match v.v() {
        V::Num(n) => Ok(n),
        V::Obj(o) => match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.is_number() => Ok(p.as_number().unwrap_or(0.0)),
            _ => Err(rt.type_err("Number.prototype method called on incompatible receiver")),
        },
        _ => Err(rt.type_err("Number.prototype method called on incompatible receiver")),
    }
}

fn number_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let n = if a.argc == 0 {
        0.0
    } else {
        let p = rt.to_numeric(rt.arg(&a, 0))?;
        match p.v() {
            V::Big(b) => rt.big(b).to_f64(),
            _ => p.as_number().unwrap_or(f64::NAN),
        }
    };
    if a.new_target.is_empty() {
        return Ok(Value::number(n));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::Number)?;
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::Prim(Value::number(n)))))
}
/// isFinite (0), isInteger (1), isNaN (2), isSafeInteger (3).
fn number_test(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let Some(n) = rt.arg(&a, 0).as_number() else { return Ok(Value::FALSE) };
    Ok(Value::boolean(match which {
        0 => n.is_finite(),
        1 => n.is_finite() && n.trunc() == n,
        2 => n.is_nan(),
        _ => n.is_finite() && n.trunc() == n && n.abs() <= 9007199254740991.0,
    }))
}
fn digits_arg(rt: &mut Runtime, v: Value, min: f64, max: f64, what: &str) -> Res<usize> {
    let d = rt.to_integer(v)?;
    if !(min..=max).contains(&d) {
        return Err(rt.range_err(&format!("{what} argument must be between {min} and {max}")));
    }
    Ok(d as usize)
}
fn to_fixed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = this_number(rt, a.this)?;
    let d = rt.to_integer(rt.arg(&a, 0))?;
    if !d.is_finite() || !(0.0..=100.0).contains(&d) {
        return Err(rt.range_err("toFixed() digits argument must be between 0 and 100"));
    }
    Ok(rt.str(&numconv::to_fixed(x, d as usize)))
}
fn to_exponential(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = this_number(rt, a.this)?;
    let v = rt.arg(&a, 0);
    let d = rt.to_integer(v)?;
    if !x.is_finite() {
        return Ok(rt.str(&numconv::num_to_string(x)));
    }
    if !(0.0..=100.0).contains(&d) {
        return Err(rt.range_err("toExponential() argument must be between 0 and 100"));
    }
    Ok(rt.str(&numconv::to_exponential(x, if v.is_undefined() { None } else { Some(d as usize) })))
}
fn to_precision(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = this_number(rt, a.this)?;
    let v = rt.arg(&a, 0);
    if v.is_undefined() {
        return Ok(rt.num_to_str(x));
    }
    let p = rt.to_integer(v)?;
    if !x.is_finite() {
        return Ok(rt.str(&numconv::num_to_string(x)));
    }
    let p = digits_arg(rt, Value::number(p), 1.0, 100.0, "toPrecision()")?;
    Ok(rt.str(&numconv::to_precision(x, p)))
}
fn radix_arg(rt: &mut Runtime, v: Value) -> Res<u32> {
    if v.is_undefined() {
        return Ok(10);
    }
    let r = rt.to_integer(v)?;
    if !(2.0..=36.0).contains(&r) {
        return Err(rt.range_err("toString() radix must be between 2 and 36"));
    }
    Ok(r as u32)
}
fn number_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = this_number(rt, a.this)?;
    let r = radix_arg(rt, rt.arg(&a, 0))?;
    if r == 10 {
        return Ok(rt.num_to_str(x));
    }
    let mut buf = [0u8; 65];
    if let Some(b) = numconv::int_radix(x, r, &mut buf) {
        return Ok(rt.new_string(Str::from_l1(b)));
    }
    Ok(rt.str(&numconv::to_radix(x, r)))
}
fn number_to_locale_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = this_number(rt, a.this)?;
    crate::intl::number::to_locale_string(rt, Value::number(x), rt.arg(&a, 0), rt.arg(&a, 1))
}
fn number_value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::number(this_number(rt, a.this)?))
}

fn this_bool(rt: &mut Runtime, v: Value) -> Res<bool> {
    match v.v() {
        V::Bool(b) => Ok(b),
        V::Obj(o) => match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.as_bool().is_some() => Ok(p == Value::TRUE),
            _ => Err(rt.type_err("Boolean.prototype method called on incompatible receiver")),
        },
        _ => Err(rt.type_err("Boolean.prototype method called on incompatible receiver")),
    }
}
fn boolean_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = Value::boolean(rt.truthy(rt.arg(&a, 0)));
    if a.new_target.is_empty() {
        return Ok(b);
    }
    let proto = rt.proto_from_ctor(a.new_target, P::Boolean)?;
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::Prim(b))))
}
fn boolean_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_bool(rt, a.this)?;
    Ok(Value::str(sk(if b { atom::TRUE } else { atom::FALSE })))
}
fn boolean_value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(this_bool(rt, a.this)?))
}

impl Runtime {
    /// ToBigInt.
    pub(crate) fn to_bigint(&mut self, v: Value) -> Res<Big> {
        let p = self.to_primitive(v, 1)?;
        match p.v() {
            V::Big(b) => Ok(self.big(b).clone()),
            V::Bool(b) => Ok(Big::from_u64(b as u64)),
            V::Str(s) => match self.str_to_big(s) {
                Some(b) => Ok(b),
                None => {
                    let t = self.show(p);
                    Err(self.err(ErrKind::Syntax, &format!("Cannot convert {t} to a BigInt")))
                }
            },
            _ => {
                let t = self.show(p);
                Err(self.type_err(&format!("Cannot convert {t} to a BigInt")))
            }
        }
    }
}
fn this_bigint(rt: &mut Runtime, v: Value) -> Res<Big> {
    match v.v() {
        V::Big(b) => Ok(rt.big(b).clone()),
        V::Obj(o) => match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.is_bigint() => this_bigint(rt, p),
            _ => Err(rt.type_err("BigInt.prototype method called on incompatible receiver")),
        },
        _ => Err(rt.type_err("BigInt.prototype method called on incompatible receiver")),
    }
}
fn bigint_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !a.new_target.is_empty() {
        return Err(rt.type_err("BigInt is not a constructor"));
    }
    let p = rt.to_primitive(rt.arg(&a, 0), 1)?;
    if let Some(n) = p.as_number() {
        if !n.is_finite() || n.trunc() != n {
            let s = numconv::num_to_string(n);
            return Err(rt.range_err(&format!("The number {s} cannot be converted to a BigInt because it is not an integer")));
        }
        return rt.new_big(Big::from_f64(n));
    }
    let b = rt.to_bigint(p)?;
    rt.new_big(b)
}
/// asIntN (0) y asUintN (1).
fn bigint_as_n(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let bits = rt.to_index(rt.arg(&a, 0))?;
    let b = rt.to_bigint(rt.arg(&a, 1))?;
    if bits > crate::bigint::MAX_LIMBS * 32 {
        if which == 1 && b.neg {
            return Err(rt.range_err("Maximum BigInt size exceeded"));
        }
        return rt.new_big(b);
    }
    rt.new_big(if which == 0 { b.as_int_n(bits) } else { b.as_uint_n(bits) })
}
fn bigint_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_bigint(rt, a.this)?;
    let (which, _) = rt.fn_data(&a);
    if which == 1 {
        let v = rt.new_big(b)?;
        return crate::intl::number::to_locale_string(rt, v, rt.arg(&a, 0), rt.arg(&a, 1));
    }
    let r = radix_arg(rt, rt.arg(&a, 0))?;
    rt.work(b.mag.len() * b.mag.len())?;
    Ok(rt.str(&b.to_string_radix(r)))
}
fn bigint_value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_bigint(rt, a.this)?;
    rt.new_big(b)
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::Number);
    rt.heap.obj_mut(p).kind = Kind::Prim(Value::int(0));
    let c = rt.make_ctor("Number", 1, number_ctor, p);
    rt.method_magic(c, "isFinite", 1, number_test, 0);
    rt.method_magic(c, "isInteger", 1, number_test, 1);
    rt.method_magic(c, "isNaN", 1, number_test, 2);
    rt.method_magic(c, "isSafeInteger", 1, number_test, 3);
    let g = rt.global;
    for (name, len, f) in [("parseFloat", 1, super::global::parse_float as NativeFn), ("parseInt", 2, super::global::parse_int)] {
        let func = rt.method(g, name, len, f);
        let k = rt.key(name);
        rt.def(c, k, Value::obj(func), A_WC);
    }
    for (n, v) in [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ] {
        rt.constant(c, n, Value::number(v));
    }
    rt.method(p, "toExponential", 1, to_exponential);
    rt.method(p, "toFixed", 1, to_fixed);
    rt.method(p, "toPrecision", 1, to_precision);
    rt.method(p, "toString", 1, number_to_string);
    rt.method(p, "toLocaleString", 0, number_to_locale_string);
    rt.method(p, "valueOf", 0, number_value_of);

    let p = rt.proto(P::Boolean);
    rt.heap.obj_mut(p).kind = Kind::Prim(Value::FALSE);
    rt.make_ctor("Boolean", 1, boolean_ctor, p);
    rt.method(p, "toString", 0, boolean_to_string);
    rt.method(p, "valueOf", 0, boolean_value_of);

    let p = rt.proto(P::BigInt);
    let c = rt.make_ctor("BigInt", 1, bigint_ctor, p);
    rt.method_magic(c, "asIntN", 2, bigint_as_n, 0);
    rt.method_magic(c, "asUintN", 2, bigint_as_n, 1);
    rt.method_magic(p, "toString", 0, bigint_to_string, 0);
    rt.method_magic(p, "toLocaleString", 0, bigint_to_string, 1);
    rt.method(p, "valueOf", 0, bigint_value_of);
    rt.tag(p, "BigInt");
}
