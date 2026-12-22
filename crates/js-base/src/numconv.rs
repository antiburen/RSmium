//! Conversiones numero <-> cadena segun ECMAScript.

use crate::strings::{Str, View, trim};

/// Descompone en digitos decimales minimos (round-trip) y exponente `n` tal que
/// el valor es 0.d1d2d3... * 10^n.
fn shortest(x: f64) -> (Digits, i32) {
    // Sin reservas: `{:e}` se escribe en la pila y de ahi salen digitos y exponente.
    let mut w = Digits { b: [0; 32], n: 0 };
    let _ = std::fmt::Write::write_fmt(&mut w, format_args!("{x:e}"));
    let (mut d, mut exp, mut neg, mut in_exp) = (Digits { b: [0; 32], n: 0 }, 0i32, false, false);
    for &c in &w.b[..w.n] {
        match c {
            b'e' => in_exp = true,
            b'-' if in_exp => neg = true,
            b'0'..=b'9' if in_exp => exp = exp * 10 + (c - b'0') as i32,
            b'0'..=b'9' if d.n < d.b.len() => {
                d.b[d.n] = c;
                d.n += 1;
            }
            _ => {}
        }
    }
    (d, if neg { -exp } else { exp } + 1)
}

/// Digitos (o el texto de `{:e}`) de un double en la pila: como mucho 17 digitos y exponente.
struct Digits {
    b: [u8; 32],
    n: usize,
}

impl Digits {
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
}

impl std::fmt::Write for Digits {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.n + s.len();
        let dst = self.b.get_mut(self.n..end).ok_or(std::fmt::Error)?;
        dst.copy_from_slice(s.as_bytes());
        self.n = end;
        Ok(())
    }
}

fn split_exp(s: &str) -> (String, i32) {
    let (m, e) = s.split_once('e').unwrap_or((s, "0"));
    let digits: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
    (digits, e.parse::<i32>().unwrap_or(0) + 1)
}

fn zeros(out: &mut String, n: i32) {
    out.extend(std::iter::repeat_n('0', n.max(0) as usize));
}

#[doc(hidden)] // interno de rsm-js
pub fn num_to_string(x: f64) -> String {
    num_text(x).as_str().to_string()
}

/// Texto de un numero (Number::toString en base 10) en la pila: como mucho 25 caracteres.
#[doc(hidden)] // interno de rsm-js
pub struct NumText(Digits);

impl NumText {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// [`num_to_string`] sin reservar memoria.
#[doc(hidden)] // interno de rsm-js
pub fn num_text(x: f64) -> NumText {
    use std::fmt::Write;
    let mut out = Digits { b: [0; 32], n: 0 };
    let zeros = |out: &mut Digits, n: i32| {
        for _ in 0..n.max(0) {
            let _ = out.write_char('0');
        }
    };
    if x.is_nan() {
        let _ = out.write_str("NaN");
    } else if x.is_infinite() {
        let _ = out.write_str(if x > 0.0 { "Infinity" } else { "-Infinity" });
    } else if x.abs() < 9e15 && x.trunc() == x {
        let _ = write!(out, "{}", x as i64);
    } else {
        if x < 0.0 {
            let _ = out.write_char('-');
        }
        let (digits, n) = shortest(x.abs());
        let d = digits.as_str();
        let k = d.len() as i32;
        if k <= n && n <= 21 {
            let _ = out.write_str(d);
            zeros(&mut out, n - k);
        } else if 0 < n && n <= 21 {
            let _ = write!(out, "{}.{}", &d[..n as usize], &d[n as usize..]);
        } else if -6 < n && n <= 0 {
            let _ = out.write_str("0.");
            zeros(&mut out, -n);
            let _ = out.write_str(d);
        } else {
            let e = n - 1;
            let _ = out.write_str(&d[..1]);
            if d.len() > 1 {
                let _ = write!(out, ".{}", &d[1..]);
            }
            let _ = write!(out, "e{}{}", if e < 0 { '-' } else { '+' }, e.abs());
        }
    }
    NumText(out)
}

fn push_exp(out: &mut String, d: &str, e: i32) {
    out.push_str(&d[..1]);
    if d.len() > 1 {
        out.push('.');
        out.push_str(&d[1..]);
    }
    out.push('e');
    out.push(if e < 0 { '-' } else { '+' });
    out.push_str(&e.abs().to_string());
}

/// `x` (no negativo) con `f` decimales, redondeando los empates hacia arriba.
fn fixed_up(x: f64, f: usize) -> String {
    let s = format!("{x:.f$}");
    // Rust redondea empates al par: solo difiere si la expansion exacta acaba en 5 justo ahi.
    if !format!("{:.*}", f + 1, x).ends_with('5') {
        return s;
    }
    let exact = format!("{x:.1074}");
    let dot = exact.find('.').unwrap_or(0);
    if !exact[dot + f + 2..].bytes().all(|c| c == b'0') {
        return s;
    }
    inc_decimal(&exact[..if f == 0 { dot } else { dot + f + 1 }])
}

fn inc_decimal(s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    for c in b.iter_mut().rev() {
        if *c == b'.' {
            continue;
        }
        if *c == b'9' {
            *c = b'0';
        } else {
            *c += 1;
            return String::from_utf8(b).unwrap_or_default();
        }
    }
    format!("1{}", String::from_utf8(b).unwrap_or_default())
}

#[doc(hidden)] // interno de rsm-js
pub fn to_fixed(x: f64, f: usize) -> String {
    if x.abs() >= 1e21 || !x.is_finite() {
        return num_to_string(x);
    }
    let s = fixed_up(x.abs(), f);
    if x < 0.0 { format!("-{s}") } else { s }
}

/// `p` digitos significativos: (digitos, exponente cientifico).
fn sci_digits(x: f64, p: usize) -> (String, i32) {
    let (d, n) = split_exp(&format!("{:.*e}", p - 1, x));
    if split_exp(&format!("{x:.p$e}")).0.ends_with('5') {
        let (exact, n) = split_exp(&format!("{x:.1100e}"));
        if exact.as_bytes()[p + 1..].iter().all(|&c| c == b'0') {
            let up = inc_decimal(&exact[..p]);
            return if up.len() > p { (up[..p].to_string(), n) } else { (up, n - 1) };
        }
    }
    (d, n - 1)
}

#[doc(hidden)] // interno de rsm-js
pub fn to_exponential(x: f64, f: Option<usize>) -> String {
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    let a = x.abs();
    let (d, e) = match f {
        _ if a == 0.0 => ("0".repeat(f.unwrap_or(0) + 1), 0),
        Some(f) => sci_digits(a, f + 1),
        None => {
            let (d, n) = shortest(a);
            (d.as_str().to_string(), n - 1)
        }
    };
    push_exp(&mut out, &d, e);
    out
}

#[doc(hidden)] // interno de rsm-js
pub fn to_precision(x: f64, p: usize) -> String {
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    let a = x.abs();
    let (d, e) = if a == 0.0 { ("0".repeat(p), 0) } else { sci_digits(a, p) };
    if e < -6 || e >= p as i32 {
        push_exp(&mut out, &d, e);
    } else if e == p as i32 - 1 {
        out.push_str(&d);
    } else if e >= 0 {
        out.push_str(&d[..e as usize + 1]);
        out.push('.');
        out.push_str(&d[e as usize + 1..]);
    } else {
        out.push_str("0.");
        zeros(&mut out, -e - 1);
        out.push_str(&d);
    }
    out
}

#[doc(hidden)] // interno de rsm-js
pub fn digit_char(d: u32) -> char {
    char::from_digit(d, 36).unwrap_or('0')
}

/// Entero exacto (|x| < 2^53) en base `radix` (2 a 36), escrito al final de `buf`: lo
/// habitual, con division entera y sin reservas. `None` si `x` no es un entero exacto.
#[doc(hidden)] // interno de rsm-js
pub fn int_radix(x: f64, radix: u32, buf: &mut [u8; 65]) -> Option<&[u8]> {
    if x.trunc() != x || x.abs() >= 9_007_199_254_740_992.0 || !(2..=36).contains(&radix) {
        return None;
    }
    let (r, mut n) = (radix as u64, x.abs() as u64);
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % r) as usize];
        n /= r;
        if n == 0 {
            break;
        }
    }
    if x < 0.0 {
        i -= 1;
        buf[i] = b'-';
    }
    Some(&buf[i..])
}

#[doc(hidden)] // interno de rsm-js
pub fn to_radix(x: f64, radix: u32) -> String {
    if radix == 10 || !x.is_finite() || x == 0.0 {
        return num_to_string(x);
    }
    let mut buf = [0u8; 65];
    if let Some(b) = int_radix(x, radix, &mut buf) {
        return std::str::from_utf8(b).unwrap_or("").to_string();
    }
    let r = radix as f64;
    let a = x.abs();
    let mut int = a.floor();
    let mut frac = a - int;
    let mut out: Vec<char> = Vec::new();
    // Precision: media distancia al siguiente double representable.
    let next = f64::from_bits(a.to_bits() + 1);
    let mut delta = (0.5 * (next - a)).max(f64::from_bits(1));
    let mut fd: Vec<u32> = Vec::new();
    if frac >= delta {
        loop {
            frac *= r;
            delta *= r;
            let d = frac as u32;
            fd.push(d);
            frac -= d as f64;
            if (frac > 0.5 || (frac == 0.5 && d & 1 == 1)) && frac + delta > 1.0 {
                // Redondeo con acarreo.
                loop {
                    match fd.pop() {
                        None => {
                            int += 1.0;
                            break;
                        }
                        Some(d) if d + 1 < radix => {
                            fd.push(d + 1);
                            break;
                        }
                        _ => {}
                    }
                }
                break;
            }
            if frac < delta {
                break;
            }
        }
    }
    while int >= 9007199254740992.0 * r {
        int = (int / r).floor();
        out.push('0');
    }
    loop {
        let rem = int % r;
        out.push(digit_char(rem as u32));
        int = (int - rem) / r;
        if int <= 0.0 {
            break;
        }
    }
    if x < 0.0 {
        out.push('-');
    }
    out.reverse();
    if !fd.is_empty() {
        out.push('.');
        out.extend(fd.iter().map(|&d| digit_char(d)));
    }
    out.into_iter().collect()
}

/// Entero en base `radix`, con redondeo correcto en base 10 y potencias de dos.
#[doc(hidden)] // interno de rsm-js
pub fn parse_radix(digits: &[u8], radix: u32) -> f64 {
    let val = |c: u8| (c as char).to_digit(36).unwrap_or(0);
    if radix == 10 {
        return std::str::from_utf8(digits).ok().and_then(|s| s.parse().ok()).unwrap_or(f64::NAN);
    }
    if !radix.is_power_of_two() {
        return digits.iter().fold(0.0, |a, &c| a * radix as f64 + val(c) as f64);
    }
    let bits = radix.trailing_zeros();
    let (mut m, mut exp, mut sticky) = (0u64, 0i32, false);
    for &c in digits {
        let d = val(c) as u64;
        for b in (0..bits).rev() {
            let bit = d >> b & 1;
            if m >> 54 != 0 {
                exp = exp.saturating_add(1);
                sticky |= bit == 1;
            } else {
                m = m << 1 | bit;
            }
        }
    }
    if exp == 0 && m < 1 << 53 {
        return m as f64;
    }
    // m tiene como mucho 55 bits: con el bit pegajoso el cast redondea bien.
    let v = (m << 1 | sticky as u64) as f64;
    v * 2f64.powi(exp.min(2000) - 1)
}

/// StringToNumber.
#[doc(hidden)] // interno de rsm-js
pub fn str_to_num(s: &Str) -> f64 {
    let t = trim(s, true, true);
    let View::L1(b) = t.view() else { return f64::NAN };
    if b.is_empty() {
        return 0.0;
    }
    if b.len() == 1 && b[0].is_ascii_digit() {
        return (b[0] - b'0') as f64;
    }
    if b.len() > 2 && b[0] == b'0' {
        let radix = match b[1] | 32 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 10,
        };
        if radix != 10 {
            let d = &b[2..];
            return if d.iter().all(|c| (*c as char).is_digit(radix)) { parse_radix(d, radix) } else { f64::NAN };
        }
    }
    if decimal_prefix(b) != b.len() {
        return f64::NAN;
    }
    parse_decimal(b)
}

#[doc(hidden)] // interno de rsm-js
pub fn parse_decimal(b: &[u8]) -> f64 {
    match b {
        b"Infinity" | b"+Infinity" => f64::INFINITY,
        b"-Infinity" => f64::NEG_INFINITY,
        _ => std::str::from_utf8(b).ok().and_then(|s| s.parse().ok()).unwrap_or(f64::NAN),
    }
}

/// Longitud del prefijo que forma un StrDecimalLiteral valido (0 si no hay).
#[doc(hidden)] // interno de rsm-js
pub fn decimal_prefix(b: &[u8]) -> usize {
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    if b[i..].starts_with(b"Infinity") {
        return i + 8;
    }
    let run = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let a = run(i);
    let mut digits = a - i;
    let mut end = a;
    if b.get(a) == Some(&b'.') {
        let f = run(a + 1);
        digits += f - a - 1;
        end = f;
    }
    if digits == 0 {
        return 0;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut j = end + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let k = run(j);
        if k > j {
            end = k;
        }
    }
    end
}

#[inline]
#[doc(hidden)] // interno de rsm-js
pub fn to_int32(n: f64) -> i32 {
    let i = n as i32;
    if i as f64 == n {
        return i;
    }
    to_uint64(n) as u32 as i32
}

/// Modulo 2^64 de un f64 (NaN e infinitos dan 0).
#[doc(hidden)] // interno de rsm-js
pub fn to_uint64(n: f64) -> u64 {
    if !n.is_finite() {
        return 0;
    }
    let b = n.to_bits();
    let exp = ((b >> 52) & 0x7FF) as i32 - 1075;
    let m = (b & ((1 << 52) - 1)) | 1 << 52;
    let v = if exp <= -53 {
        0
    } else if exp < 0 {
        m >> -exp
    } else if exp < 64 {
        m << exp
    } else {
        0
    };
    if n < 0.0 { v.wrapping_neg() } else { v }
}
