//! Propiedades y funciones del objeto global.

use super::*;
use crate::numconv;

fn global_eval(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = rt.arg(&a, 0);
    let Some(src) = rt.code_for_eval(x) else { return Ok(x) };
    rt.check_compile(Value::str(src), crate::runtime::Compile { function: false, trusted: x.is_object() })?;
    let f = rt.compile_eval(src, None, Box::default())?;
    rt.call(Value::obj(f), Value::UNDEFINED, &[])
}

/// El `eval` de [`Runtime::unguarded_compilers`]: el anfitrion ya decidio que ese texto se compila.
pub(super) fn unguarded_eval(rt: &mut Runtime, a: Args) -> Res<Value> {
    let x = rt.arg(&a, 0);
    let Some(src) = rt.code_for_eval(x) else { return Ok(x) };
    let f = rt.compile_eval(src, None, Box::default())?;
    rt.call(Value::obj(f), Value::UNDEFINED, &[])
}

pub(crate) fn parse_int(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    let mut radix = rt.to_int32(rt.arg(&a, 1))?;
    let s = crate::strings::trim(&s, true, false);
    let v = s.view();
    let mut i = 0;
    let mut neg = false;
    match v.at(0) {
        Some(45) => {
            neg = true;
            i = 1;
        }
        Some(43) => i = 1,
        _ => {}
    }
    let mut strip = true;
    if radix != 0 {
        if !(2..=36).contains(&radix) {
            return Ok(Value::number(f64::NAN));
        }
        strip = radix == 16;
    } else {
        radix = 10;
    }
    if strip && v.at(i) == Some(48) && matches!(v.at(i + 1), Some(120 | 88)) {
        i += 2;
        radix = 16;
    }
    let mut digits: Vec<u8> = Vec::new();
    while let Some(c) = v.at(i) {
        if c > 127 || !(c as u8 as char).is_digit(radix as u32) {
            break;
        }
        digits.push(c as u8);
        i += 1;
    }
    if digits.is_empty() {
        return Ok(Value::number(f64::NAN));
    }
    let n = numconv::parse_radix(&digits, radix as u32);
    Ok(Value::number(if neg { -n } else { n }))
}
pub(crate) fn parse_float(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    let s = crate::strings::trim(&s, true, false);
    // Solo importan los caracteres ASCII del prefijo.
    let bytes: Vec<u8> = s.view().iter().take_while(|&c| c < 128).take(2048).map(|c| c as u8).collect();
    let n = numconv::decimal_prefix(&bytes);
    Ok(Value::number(if n == 0 { f64::NAN } else { numconv::parse_decimal(&bytes[..n]) }))
}
fn is_nan(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(rt.to_number(rt.arg(&a, 0))?.is_nan()))
}
fn is_finite(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(rt.to_number(rt.arg(&a, 0))?.is_finite()))
}

const URI_RESERVED: &[u8] = b";/?:@&=+$,#";
const URI_MARK: &[u8] = b"-_.!~*'()";

/// encodeURI (0) y encodeURIComponent (1).
fn encode(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = rt.to_str(rt.arg(&a, 0))?;
    let v = s.view();
    let mut out = StrBuf::with_capacity(v.len());
    let mut i = 0;
    while let Some((c, n)) = v.code_point(i) {
        i += n;
        let keep = c < 128 && ((c as u8).is_ascii_alphanumeric() || URI_MARK.contains(&(c as u8)) || (which == 0 && URI_RESERVED.contains(&(c as u8))));
        if keep {
            out.push(c as u16);
            continue;
        }
        let Some(ch) = char::from_u32(c) else { return Err(rt.err(ErrKind::Uri, "URI malformed")) };
        let mut buf = [0u8; 4];
        for b in ch.encode_utf8(&mut buf).bytes() {
            out.push_ascii(&format!("%{b:02X}"));
        }
    }
    rt.finish_buf(out)
}
/// decodeURI (0) y decodeURIComponent (1).
fn decode(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = rt.to_str(rt.arg(&a, 0))?;
    let v = s.view();
    let mut out = StrBuf::with_capacity(v.len());
    let hex = |i: usize| -> Option<u32> {
        let d = |c: u16| (c < 128).then(|| (c as u8 as char).to_digit(16)).flatten();
        Some(d(v.at(i)?)? * 16 + d(v.at(i + 1)?)?)
    };
    let bad = |rt: &mut Runtime| rt.err(ErrKind::Uri, "URI malformed");
    let mut i = 0;
    while let Some(c) = v.at(i) {
        if c != 37 {
            out.push(c);
            i += 1;
            continue;
        }
        let start = i;
        let Some(b) = hex(i + 1) else { return Err(bad(rt)) };
        i += 3;
        if b < 128 {
            if which == 0 && URI_RESERVED.contains(&(b as u8)) {
                out.push_view(v.slice(start, i));
            } else {
                out.push(b as u16);
            }
            continue;
        }
        let n = match b {
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => return Err(bad(rt)),
        };
        let mut bytes = vec![b as u8];
        for _ in 0..n {
            if v.at(i) != Some(37) {
                return Err(bad(rt));
            }
            let Some(x) = hex(i + 1) else { return Err(bad(rt)) };
            bytes.push(x as u8);
            i += 3;
        }
        match std::str::from_utf8(&bytes).ok().and_then(|s| s.chars().next()) {
            Some(ch) => out.push_char(ch as u32),
            None => return Err(bad(rt)),
        }
    }
    rt.finish_buf(out)
}
fn escape(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    let mut out = StrBuf::new();
    for c in s.view().iter() {
        if c < 128 && ((c as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(c as u8))) {
            out.push(c);
        } else if c < 256 {
            out.push_ascii(&format!("%{c:02X}"));
        } else {
            out.push_ascii(&format!("%u{c:04X}"));
        }
    }
    rt.finish_buf(out)
}
fn unescape(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    let v = s.view();
    let mut out = StrBuf::new();
    let hex = |i: usize, n: usize| -> Option<u32> {
        (0..n).try_fold(0, |acc, k| {
            let c = v.at(i + k)?;
            Some(acc * 16 + (c < 128).then(|| (c as u8 as char).to_digit(16)).flatten()?)
        })
    };
    let mut i = 0;
    while let Some(c) = v.at(i) {
        if c == 37 {
            if v.at(i + 1) == Some(117)
                && let Some(x) = hex(i + 2, 4)
            {
                out.push(x as u16);
                i += 6;
                continue;
            }
            if let Some(x) = hex(i + 1, 2) {
                out.push(x as u16);
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    rt.finish_buf(out)
}

pub(super) fn init(rt: &mut Runtime) {
    let g = rt.global;
    rt.def(g, atom::GLOBAL_THIS, Value::obj(g), A_WC);
    rt.constant(g, "NaN", Value::number(f64::NAN));
    rt.constant(g, "Infinity", Value::number(f64::INFINITY));
    rt.constant(g, "undefined", Value::UNDEFINED);
    let e = rt.method(g, "eval", 1, global_eval);
    rt.protos[P::EvalFn as usize] = e;
    rt.method(g, "isNaN", 1, is_nan);
    rt.method(g, "isFinite", 1, is_finite);
    rt.method_magic(g, "encodeURI", 1, encode, 0);
    rt.method_magic(g, "encodeURIComponent", 1, encode, 1);
    rt.method_magic(g, "decodeURI", 1, decode, 0);
    rt.method_magic(g, "decodeURIComponent", 1, decode, 1);
    rt.method(g, "escape", 1, escape);
    rt.method(g, "unescape", 1, unescape);
}
