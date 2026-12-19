//! Math.

use super::*;

fn num(rt: &mut Runtime, a: &Args, i: usize) -> Res<f64> {
    let v = rt.arg(a, i);
    match v.as_number() {
        Some(n) => Ok(n),
        None => rt.to_number(v),
    }
}

/// Redondeo de Math.round: empates hacia +infinito.
fn round(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= 4503599627370496.0 {
        return x;
    }
    let f = x.floor();
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    if r == 0.0 && x.is_sign_negative() { -0.0 } else { r }
}

fn unary(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let x = num(rt, &a, 0)?;
    Ok(Value::number(match which {
        0 => x.abs(),
        1 => x.acos(),
        2 => x.acosh(),
        3 => x.asin(),
        4 => x.asinh(),
        5 => x.atan(),
        6 => x.atanh(),
        7 => x.cbrt(),
        8 => x.ceil(),
        9 => (crate::numconv::to_int32(x) as u32).leading_zeros() as f64,
        10 => x.cos(),
        11 => x.cosh(),
        12 => x.exp(),
        13 => x.exp_m1(),
        14 => x.floor(),
        15 => (x as f32) as f64,
        16 => x.ln(),
        17 => x.ln_1p(),
        18 => x.log10(),
        19 => x.log2(),
        20 => round(x),
        21 => {
            if x.is_nan() || x == 0.0 {
                x
            } else {
                x.signum()
            }
        }
        22 => x.sin(),
        23 => x.sinh(),
        24 => x.sqrt(),
        25 => x.tan(),
        26 => x.tanh(),
        _ => x.trunc(),
    }))
}
fn atan2(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (y, x) = (num(rt, &a, 0)?, num(rt, &a, 1)?);
    Ok(Value::number(y.atan2(x)))
}
fn pow(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (x, y) = (num(rt, &a, 0)?, num(rt, &a, 1)?);
    Ok(Value::number(crate::ops::num_pow(x, y)))
}
fn imul(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (x, y) = (rt.to_int32(rt.arg(&a, 0))?, rt.to_int32(rt.arg(&a, 1))?);
    Ok(Value::int(x.wrapping_mul(y)))
}
/// max (0) y min (1).
fn max_min(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let mut r = if which == 0 { f64::NEG_INFINITY } else { f64::INFINITY };
    let mut nan = false;
    for i in 0..a.argc as usize {
        let x = num(rt, &a, i)?;
        if x.is_nan() {
            nan = true;
        } else if which == 0 {
            if x > r || (x == 0.0 && r == 0.0 && !x.is_sign_negative()) {
                r = x;
            }
        } else if x < r || (x == 0.0 && r == 0.0 && x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::number(if nan { f64::NAN } else { r }))
}
fn hypot(rt: &mut Runtime, a: Args) -> Res<Value> {
    let mut vals = Vec::with_capacity(a.argc as usize);
    for i in 0..a.argc as usize {
        vals.push(num(rt, &a, i)?);
    }
    if vals.iter().any(|x| x.is_infinite()) {
        return Ok(Value::number(f64::INFINITY));
    }
    if vals.iter().any(|x| x.is_nan()) {
        return Ok(Value::number(f64::NAN));
    }
    // Escalado por el maximo para no desbordar.
    let m = vals.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    if m == 0.0 {
        return Ok(Value::number(0.0));
    }
    let s: f64 = vals.iter().map(|x| (x / m) * (x / m)).sum();
    Ok(Value::number(m * s.sqrt()))
}
fn random(rt: &mut Runtime, _: Args) -> Res<Value> {
    Ok(Value::number(rt.random()))
}

pub(super) fn init(rt: &mut Runtime) {
    let m = rt.new_object();
    for (i, n) in [
        "abs", "acos", "acosh", "asin", "asinh", "atan", "atanh", "cbrt", "ceil", "clz32", "cos", "cosh", "exp", "expm1", "floor", "fround", "log", "log1p",
        "log10", "log2", "round", "sign", "sin", "sinh", "sqrt", "tan", "tanh", "trunc",
    ]
    .into_iter()
    .enumerate()
    {
        rt.method_magic(m, n, 1, unary, i as i32);
    }
    rt.method(m, "atan2", 2, atan2);
    rt.method(m, "pow", 2, pow);
    rt.method(m, "imul", 2, imul);
    rt.method_magic(m, "max", 2, max_min, 0);
    rt.method_magic(m, "min", 2, max_min, 1);
    rt.method(m, "hypot", 2, hypot);
    rt.method(m, "random", 0, random);
    for (n, v) in [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ] {
        rt.constant(m, n, Value::number(v));
    }
    rt.tag(m, "Math");
    let (g, k) = (rt.global, rt.key("Math"));
    rt.def(g, k, Value::obj(m), A_WC);
}
