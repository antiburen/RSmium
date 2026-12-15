//! Percent-encoding por conjuntos (URL Standard, seccion 1.3).

/// Conjunto de bytes ASCII que se codifican. Los bytes no ASCII se codifican siempre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsciiSet {
    mask: [u32; 4],
}

impl AsciiSet {
    const fn empty() -> AsciiSet {
        AsciiSet { mask: [0; 4] }
    }

    /// Anade un byte ASCII al conjunto.
    pub const fn add(&self, b: u8) -> AsciiSet {
        let mut mask = self.mask;
        if b < 128 {
            mask[(b / 32) as usize] |= 1 << (b % 32);
        }
        AsciiSet { mask }
    }

    const fn add_range(&self, from: u8, to: u8) -> AsciiSet {
        let mut s = *self;
        let mut b = from;
        while b <= to {
            s = s.add(b);
            b += 1;
        }
        s
    }

    /// Indica si el byte debe codificarse con este conjunto.
    #[inline]
    pub const fn contains(&self, b: u8) -> bool {
        b >= 128 || (self.mask[(b / 32) as usize] & (1 << (b % 32))) != 0
    }
}

/// Controles C0 y todo lo mayor que U+007E.
pub const C0_CONTROL: &AsciiSet = &AsciiSet::empty().add_range(0x00, 0x1F).add(0x7F);
/// Conjunto de fragmento.
pub const FRAGMENT: &AsciiSet = &C0_CONTROL.add(b' ').add(b'"').add(b'<').add(b'>').add(b'`');
/// Conjunto de consulta.
pub const QUERY: &AsciiSet = &C0_CONTROL.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>');
/// Conjunto de consulta especial (esquemas especiales).
pub const SPECIAL_QUERY: &AsciiSet = &QUERY.add(b'\'');
/// Conjunto de ruta.
pub const PATH: &AsciiSet = &QUERY.add(b'?').add(b'^').add(b'`').add(b'{').add(b'}');
/// Conjunto de usuario y contrasena.
pub const USERINFO: &AsciiSet = &PATH
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'=')
    .add(b'@')
    .add_range(b'[', b'^')
    .add(b'|');
/// Conjunto de componente (encodeURIComponent).
pub const COMPONENT: &AsciiSet = &USERINFO.add_range(b'$', b'&').add(b'+').add(b',');
/// Conjunto application/x-www-form-urlencoded.
pub const FORM_URLENCODED: &AsciiSet = &COMPONENT.add(b'!').add_range(b'\'', b')').add(b'~');

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Anade `input` codificado con `set` a `out`.
pub fn percent_encode_into(input: &[u8], set: &AsciiSet, out: &mut String) {
    for &b in input {
        if set.contains(b) {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        } else {
            out.push(b as char);
        }
    }
}

/// Codifica `input` con `set`.
pub fn percent_encode(input: &[u8], set: &AsciiSet) -> String {
    let mut out = String::with_capacity(input.len());
    percent_encode_into(input, set, &mut out);
    out
}

/// Codifica una cadena UTF-8 con `set`.
pub fn utf8_percent_encode(input: &str, set: &AsciiSet) -> String {
    percent_encode(input.as_bytes(), set)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodifica secuencias `%XX`; las secuencias invalidas se copian tal cual.
pub fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let b = input[i];
        if b == b'%'
            && i + 2 < input.len()
            && let (Some(h), Some(l)) = (hex_val(input[i + 1]), hex_val(input[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b);
        i += 1;
    }
    out
}

/// Decodifica y convierte a UTF-8 sin BOM, sustituyendo secuencias invalidas.
pub fn percent_decode_str(input: &str) -> String {
    String::from_utf8_lossy(&percent_decode(input.as_bytes())).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets() {
        assert!(C0_CONTROL.contains(0x7F));
        assert!(!C0_CONTROL.contains(b' '));
        assert!(FRAGMENT.contains(b'`'));
        assert!(SPECIAL_QUERY.contains(b'\''));
        assert!(!QUERY.contains(b'\''));
        assert!(USERINFO.contains(b'|'));
        assert!(COMPONENT.contains(b'+'));
        assert!(FORM_URLENCODED.contains(b'~'));
        assert!(!FORM_URLENCODED.contains(b'*'));
        assert!(PATH.contains(0xC3));
    }

    #[test]
    fn encode_decode() {
        assert_eq!(utf8_percent_encode("a b\u{e9}", PATH), "a%20b%C3%A9");
        assert_eq!(percent_decode(b"%41%zz%4"), b"A%zz%4");
        assert_eq!(percent_decode(b"%"), b"%");
        assert_eq!(percent_decode(b"%4a"), b"J");
        assert_eq!(percent_decode_str("%FF"), "\u{FFFD}");
    }
}
