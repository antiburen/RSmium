//! Punycode (RFC 3492) con comprobacion de desbordamientos y limites de longitud.

const BASE: u32 = 36;
const T_MIN: u32 = 1;
const T_MAX: u32 = 26;
const SKEW: u32 = 38;
const DAMP: u32 = 700;
const INITIAL_BIAS: u32 = 72;
const INITIAL_N: u32 = 128;

/// Maximo de puntos de codigo por etiqueta. El algoritmo es cuadratico y la entrada es hostil.
pub const MAX_LABEL_CODE_POINTS: usize = 1024;

fn adapt(mut delta: u32, num_points: u32, first: bool) -> u32 {
    delta /= if first { DAMP } else { 2 };
    delta += delta / num_points;
    let mut k = 0;
    while delta > ((BASE - T_MIN) * T_MAX) / 2 {
        delta /= BASE - T_MIN;
        k += BASE;
    }
    k + (((BASE - T_MIN + 1) * delta) / (delta + SKEW))
}

fn threshold(k: u32, bias: u32) -> u32 {
    if k <= bias {
        T_MIN
    } else if k >= bias + T_MAX {
        T_MAX
    } else {
        k - bias
    }
}

fn digit_value(b: u8) -> Option<u32> {
    match b {
        b'a'..=b'z' => Some(u32::from(b - b'a')),
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'0'..=b'9' => Some(u32::from(b - b'0') + 26),
        _ => None,
    }
}

fn digit_char(d: u32) -> char {
    // d < 36 por construccion.
    if d < 26 {
        char::from(b'a' + d as u8)
    } else {
        char::from(b'0' + (d - 26) as u8)
    }
}

/// Decodifica una etiqueta Punycode (sin el prefijo `xn--`).
pub fn decode(input: &str) -> Option<Vec<char>> {
    if !input.is_ascii() || input.len() > MAX_LABEL_CODE_POINTS * 8 {
        return None;
    }
    let (basic, ext) = match input.rfind('-') {
        Some(p) => (&input[..p], &input[p + 1..]),
        None => ("", input),
    };
    let mut output: Vec<char> = basic.chars().collect();
    if output.len() > MAX_LABEL_CODE_POINTS {
        return None;
    }
    let mut n = INITIAL_N;
    let mut i: u32 = 0;
    let mut bias = INITIAL_BIAS;
    let bytes = ext.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let old_i = i;
        let mut w: u32 = 1;
        let mut k = BASE;
        loop {
            let b = *bytes.get(pos)?;
            pos += 1;
            let digit = digit_value(b)?;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = threshold(k, bias);
            if digit < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k = k.checked_add(BASE)?;
        }
        let len = u32::try_from(output.len()).ok()? + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        if n < 0x80 {
            return None;
        }
        let c = char::from_u32(n)?;
        if output.len() >= MAX_LABEL_CODE_POINTS {
            return None;
        }
        output.insert(i as usize, c);
        i += 1;
    }
    Some(output)
}

/// Codifica una etiqueta en Punycode (sin anadir `xn--`).
pub fn encode(input: &[char]) -> Option<String> {
    if input.len() > MAX_LABEL_CODE_POINTS {
        return None;
    }
    let mut output = String::with_capacity(input.len() * 2);
    for &c in input {
        if c.is_ascii() {
            output.push(c);
        }
    }
    let b = u32::try_from(output.len()).ok()?;
    let mut h = b;
    if b > 0 {
        output.push('-');
    }
    let total = u32::try_from(input.len()).ok()?;
    let mut n = INITIAL_N;
    let mut delta: u32 = 0;
    let mut bias = INITIAL_BIAS;
    while h < total {
        let m = input.iter().map(|&c| c as u32).filter(|&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in input {
            let c = c as u32;
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = threshold(k, bias);
                    if q < t {
                        break;
                    }
                    output.push(digit_char(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit_char(q));
                bias = adapt(delta, h + 1, h == b);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(s: &str) -> String {
        encode(&s.chars().collect::<Vec<_>>()).unwrap()
    }

    fn dec(s: &str) -> Option<String> {
        decode(s).map(|v| v.into_iter().collect())
    }

    #[test]
    fn rfc_samples() {
        assert_eq!(enc("b\u{fc}cher"), "bcher-kva");
        assert_eq!(enc("m\u{fc}nchen"), "mnchen-3ya");
        assert_eq!(
            enc("\u{4ed6}\u{4eec}\u{4e3a}\u{4ec0}\u{4e48}\u{4e0d}\u{8bf4}\u{4e2d}\u{6587}"),
            "ihqwcrb4cv8a8dqg056pqjye"
        );
        assert_eq!(dec("bcher-kva").as_deref(), Some("b\u{fc}cher"));
        assert_eq!(
            dec("ihqwcrb4cv8a8dqg056pqjye").as_deref(),
            Some("\u{4ed6}\u{4eec}\u{4e3a}\u{4ec0}\u{4e48}\u{4e0d}\u{8bf4}\u{4e2d}\u{6587}")
        );
        assert_eq!(enc("abc"), "abc-");
        assert_eq!(dec("abc-").as_deref(), Some("abc"));
        assert_eq!(dec("").as_deref(), Some(""));
    }

    #[test]
    fn hostile() {
        assert!(dec("99999999999999999").is_none());
        assert!(dec("a-\u{e9}").is_none());
        let long: String = "a".repeat(MAX_LABEL_CODE_POINTS * 9);
        assert!(dec(&long).is_none());
        let big: Vec<char> = vec!['\u{e9}'; MAX_LABEL_CODE_POINTS + 1];
        assert!(encode(&big).is_none());
    }
}
