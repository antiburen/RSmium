//! Literales numericos del formato de texto: enteros (decimales y hexadecimales, con `_`) y flotantes
//! (decimales, hexadecimales con redondeo al par mas cercano, `inf`, `nan` y `nan:0x...`).

fn strip(s: &str) -> Option<String> {
    // Los `_` solo pueden ir entre digitos.
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            let ok = i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_hexdigit() && b[i + 1].is_ascii_hexdigit();
            if !ok {
                return None;
            }
        }
    }
    Some(s.replace('_', ""))
}

/// Entero sin signo con su magnitud y signo.
fn parse_int(s: &str) -> Option<(bool, u128)> {
    let (neg, rest) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let rest = strip(rest)?;
    let v = if let Some(h) = rest.strip_prefix("0x") {
        if h.is_empty() || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(h, 16).ok()?
    } else {
        if rest.is_empty() || !rest.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        rest.parse::<u128>().ok()?
    };
    Some((neg, v))
}

pub fn parse_i32(s: &str) -> Option<i32> {
    let (neg, v) = parse_int(s)?;
    if neg {
        if v > 1 << 31 {
            return None;
        }
        Some((v as i64).wrapping_neg() as i32)
    } else {
        if v > u32::MAX as u128 {
            return None;
        }
        Some(v as u32 as i32)
    }
}

pub fn parse_i64(s: &str) -> Option<i64> {
    let (neg, v) = parse_int(s)?;
    if neg {
        if v > 1 << 63 {
            return None;
        }
        Some((v as i128).wrapping_neg() as i64)
    } else {
        if v > u64::MAX as u128 {
            return None;
        }
        Some(v as u64 as i64)
    }
}

pub fn parse_u32(s: &str) -> Option<u32> {
    let (neg, v) = parse_int(s)?;
    if neg || v > u32::MAX as u128 {
        return None;
    }
    Some(v as u32)
}

pub fn parse_u64(s: &str) -> Option<u64> {
    let (neg, v) = parse_int(s)?;
    if neg || v > u64::MAX as u128 {
        return None;
    }
    Some(v as u64)
}

/// Formato de un flotante: bits de mantisa y de exponente.
#[derive(Clone, Copy)]
struct Fmt {
    mant: u32,
    exp: u32,
}

const F32: Fmt = Fmt { mant: 23, exp: 8 };
const F64: Fmt = Fmt { mant: 52, exp: 11 };

fn parse_float(s: &str, f: Fmt) -> Option<u64> {
    let (neg, rest) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let sign = if neg { 1u64 << (f.mant + f.exp) } else { 0 };
    let exp_all = ((1u64 << f.exp) - 1) << f.mant;
    if rest == "inf" {
        return Some(sign | exp_all);
    }
    if rest == "nan" {
        return Some(sign | exp_all | (1u64 << (f.mant - 1)));
    }
    if let Some(p) = rest.strip_prefix("nan:0x") {
        let p = strip(p)?;
        let v = u64::from_str_radix(&p, 16).ok()?;
        if v == 0 || v >= 1u64 << f.mant {
            return None;
        }
        return Some(sign | exp_all | v);
    }
    let body = strip(rest)?;
    let bits = if let Some(h) = body.strip_prefix("0x") { parse_hex_float(h, f)? } else { parse_dec_float(&body, f)? };
    Some(sign | bits)
}

fn parse_dec_float(s: &str, f: Fmt) -> Option<u64> {
    let b = s.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() {
        return None;
    }
    // Validar la forma: digitos [. digitos?] [e|E [+-] digitos]
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let st = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if st == i {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    let t = s.strip_suffix('.').unwrap_or(s);
    let t = t.replace(".e", "e").replace(".E", "E");
    if f.mant == 23 {
        let v: f32 = t.parse().ok()?;
        if v.is_infinite() {
            return None;
        }
        Some(v.to_bits() as u64)
    } else {
        let v: f64 = t.parse().ok()?;
        if v.is_infinite() {
            return None;
        }
        Some(v.to_bits())
    }
}

/// Flotante hexadecimal `h.hhh[p[+-]d]` con redondeo al par mas cercano.
fn parse_hex_float(s: &str, f: Fmt) -> Option<u64> {
    let (m, e) = match s.find(['p', 'P']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (ip, fp) = match m.find('.') {
        Some(i) => (&m[..i], &m[i + 1..]),
        None => (m, ""),
    };
    if ip.is_empty() || !ip.bytes().all(|c| c.is_ascii_hexdigit()) || !fp.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut exp: i64 = match e {
        Some(e) => {
            let (en, ed) = match e.as_bytes().first()? {
                b'-' => (true, &e[1..]),
                b'+' => (false, &e[1..]),
                _ => (false, e),
            };
            if ed.is_empty() || !ed.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let v: i64 = ed.parse().unwrap_or(i64::MAX / 4).min(1 << 40);
            if en { -v } else { v }
        }
        None => 0,
    };
    // Mantisa como entero grande (hasta 120 bits significativos) con bit pegajoso.
    let mut mant: u128 = 0;
    let mut sticky = false;
    let mut add = |d: u32, exp: &mut i64, frac: bool| {
        if mant >> 120 == 0 {
            mant = (mant << 4) | d as u128;
            if frac {
                *exp -= 4;
            }
        } else {
            if d != 0 {
                sticky = true;
            }
            if !frac {
                *exp += 4;
            }
        }
    };
    for c in ip.bytes() {
        add((c as char).to_digit(16)?, &mut exp, false);
    }
    for c in fp.bytes() {
        add((c as char).to_digit(16)?, &mut exp, true);
    }
    if mant == 0 {
        return Some(0);
    }
    // valor = mant * 2^exp: se redondea a la precision del formato (menor en los subnormales).
    let bits = 128 - mant.leading_zeros() as i64;
    let bias = (1i64 << (f.exp - 1)) - 1;
    let mut e2 = exp + bits - 1; // exponente del bit mas alto
    let min_exp = 1 - bias;
    let prec = if e2 >= min_exp { f.mant as i64 + 1 } else { f.mant as i64 + 1 - (min_exp - e2) };
    if prec < 0 {
        return Some(0);
    }
    let shift = bits - prec;
    let mut q: u128 = if shift > 0 {
        let sh = shift as u32;
        let q = if sh >= 128 { 0 } else { mant >> sh };
        let rem = if sh >= 128 { mant } else { mant & ((1u128 << sh) - 1) };
        let half = 1u128 << (sh - 1).min(127);
        if rem > half || (rem == half && (sticky || q & 1 == 1)) { q + 1 } else { q }
    } else {
        mant << (-shift) as u32
    };
    if e2 < min_exp {
        // Subnormal: q ya esta alineado con la mantisa; si el redondeo llega al menor normal, el patron es el mismo.
        return Some(q as u64);
    }
    if q >> prec != 0 {
        q >>= 1;
        e2 += 1;
    }
    if e2 > bias {
        return None;
    }
    Some((((e2 + bias) as u64) << f.mant) | ((q as u64) & ((1u64 << f.mant) - 1)))
}

pub fn parse_f32(s: &str) -> Option<u32> {
    parse_float(s, F32).map(|b| b as u32)
}

pub fn parse_f64(s: &str) -> Option<u64> {
    parse_float(s, F64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats() {
        assert_eq!(parse_f32("0x1p0"), Some(1.0f32.to_bits()));
        assert_eq!(parse_f32("0x1.fffffep127"), Some(f32::MAX.to_bits()));
        assert_eq!(parse_f32("0x1p-149"), Some(1));
        assert_eq!(parse_f32("0x1p-150"), Some(0));
        assert_eq!(parse_f32("0x1.000002p-150"), Some(1));
        assert_eq!(parse_f64("0x1p-1074"), Some(1));
        assert_eq!(parse_f32("0x1.fffffefffp127"), Some(f32::MAX.to_bits()));
        assert_eq!(parse_f32("0x1.ffffffp127"), None);
        assert_eq!(parse_f32("0x1.00000100000000000p-50"), Some(0x26800000));
        assert_eq!(parse_f32("0x1.000001p-50"), Some(0x26800000));
        assert_eq!(parse_f32("0x1.000003p-50"), Some(0x26800002));
        assert_eq!(parse_f32("-nan:0x200000"), Some(0xffa00000));
        assert_eq!(parse_f64("1e10"), Some(1e10f64.to_bits()));
    }
}
