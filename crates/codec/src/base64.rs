//! Base64 (RFC 4648): codificacion, decodificacion estricta, "forgiving-base64" de WHATWG y base64url.

const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(data: &[u8], alpha: &[u8; 64], pad: bool) -> String {
    let mut o = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        o.push(alpha[(n >> 18) as usize & 63]);
        o.push(alpha[(n >> 12) as usize & 63]);
        if c.len() > 1 {
            o.push(alpha[(n >> 6) as usize & 63]);
        } else if pad {
            o.push(b'=');
        }
        if c.len() > 2 {
            o.push(alpha[n as usize & 63]);
        } else if pad {
            o.push(b'=');
        }
    }
    String::from_utf8(o).unwrap_or_default()
}

/// Base64 estandar con relleno `=`.
pub fn encode(data: &[u8]) -> String {
    encode_with(data, STD, true)
}

/// Base64url (`-_`), con o sin relleno.
pub fn encode_url(data: &[u8], pad: bool) -> String {
    encode_with(data, URL, pad)
}

const fn rev(alpha: &[u8; 64]) -> [u8; 256] {
    let mut t = [255u8; 256];
    let mut i = 0;
    while i < 64 {
        t[alpha[i] as usize] = i as u8;
        i += 1;
    }
    t
}
static REV_STD: [u8; 256] = rev(STD);
static REV_URL: [u8; 256] = rev(URL);

/// Decodifica un cuerpo ya sin relleno. `strict`: los bits sobrantes deben ser 0.
fn decode_body(body: &[u8], rv: &[u8; 256], strict: bool) -> Option<Vec<u8>> {
    if body.len() % 4 == 1 {
        return None;
    }
    let mut o = Vec::with_capacity(body.len() / 4 * 3 + 2);
    let (mut acc, mut n) = (0u32, 0u32);
    for &c in body {
        let v = rv[c as usize];
        if v == 255 {
            return None;
        }
        acc = acc << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((acc >> n) as u8);
            acc &= (1 << n) - 1;
        }
    }
    if strict && acc != 0 {
        return None;
    }
    Some(o)
}

/// Decodificacion estricta (RFC 4648 seccion 4): alfabeto estandar, relleno
/// obligatorio, sin espacios y con bits finales a cero.
pub fn decode_strict(s: &[u8]) -> Option<Vec<u8>> {
    if s.len() % 4 != 0 {
        return None;
    }
    let pad = s.iter().rev().take(2).take_while(|&&c| c == b'=').count();
    decode_body(&s[..s.len() - pad], &REV_STD, true)
}

/// "forgiving-base64 decode" de WHATWG Infra: quita espacios ASCII, admite
/// relleno omitido, rechaza longitudes imposibles y caracteres fuera del alfabeto.
pub fn decode_forgiving(s: &[u8]) -> Option<Vec<u8>> {
    let mut v: Vec<u8> = s.iter().copied().filter(|c| !matches!(c, b' ' | b'\t' | b'\n' | 0x0c | b'\r')).collect();
    if v.len() % 4 == 0 {
        for _ in 0..2 {
            if v.last() == Some(&b'=') {
                v.pop();
            }
        }
    }
    if v.len() % 4 == 1 {
        return None;
    }
    decode_body(&v, &REV_STD, false)
}

/// Base64url: acepta el relleno opcional; los bits finales deben ser 0.
pub fn decode_url(s: &[u8]) -> Option<Vec<u8>> {
    let pad = s.iter().rev().take(2).take_while(|&&c| c == b'=').count();
    if pad > 0 && s.len() % 4 != 0 {
        return None;
    }
    decode_body(&s[..s.len() - pad], &REV_URL, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_rules() {
        for n in 0..40usize {
            let d: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            let e = encode(&d);
            assert_eq!(decode_strict(e.as_bytes()).unwrap(), d);
            assert_eq!(decode_forgiving(e.as_bytes()).unwrap(), d);
            let u = encode_url(&d, false);
            assert_eq!(decode_url(u.as_bytes()).unwrap(), d);
            assert_eq!(decode_url(encode_url(&d, true).as_bytes()).unwrap(), d);
        }
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
        assert!(decode_strict(b"TWE").is_none());
        assert!(decode_strict(b"TWF=").is_none());
        assert_eq!(decode_forgiving(b" T WE ").unwrap(), b"Ma");
        assert!(decode_forgiving(b"T").is_none());
        assert!(decode_forgiving(b"TW=E").is_none());
        assert!(decode_forgiving(b"TWE===").is_none());
        assert_eq!(decode_forgiving(b"TQ==").unwrap(), b"M");
    }
}
