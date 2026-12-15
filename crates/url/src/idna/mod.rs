//! UTS #46 (IDNA) tal como lo usa el URL Standard: procesamiento no transicional,
//! CheckBidi y CheckJoiners activos; CheckHyphens, UseSTD3ASCIIRules y
//! VerifyDnsLength segun `be_strict`.

pub mod punycode;

mod nfc;
#[rustfmt::skip]
mod tables;

use crate::ParseError;
use tables::{BIDI, JOINING, MAPPING, MAPPING_POOL, MARKS};

/// Longitud maxima, en bytes, de un dominio que pasa por el procesamiento IDNA completo.
/// Los dominios ASCII sin etiquetas `xn--` no tienen este limite.
pub const MAX_IDNA_DOMAIN_LEN: usize = 64 * 1024;

enum Status {
    Valid,
    Ignored,
    Disallowed,
    Mapped(MappedTo),
}

enum MappedTo {
    Char(char),
    Str(&'static str),
}

fn lookup(c: char) -> Status {
    let cp = c as u32;
    let idx = MAPPING.partition_point(|e| e.0 <= cp);
    // La tabla empieza en 0, asi que idx >= 1.
    let (start, data) = MAPPING[idx.saturating_sub(1)];
    match data >> 29 {
        0 | 1 => Status::Valid,
        2 => Status::Ignored,
        4 => {
            // Delta con signo de 29 bits respecto a cp.
            let raw = data & 0x1FFF_FFFF;
            let delta = if raw & 0x1000_0000 != 0 {
                raw as i64 - (1 << 29)
            } else {
                raw as i64
            };
            let _ = start;
            match u32::try_from(cp as i64 + delta)
                .ok()
                .and_then(char::from_u32)
            {
                Some(m) => Status::Mapped(MappedTo::Char(m)),
                None => Status::Disallowed,
            }
        }
        5 => {
            let off = ((data >> 8) & 0x1F_FFFF) as usize;
            let len = (data & 0xFF) as usize;
            match MAPPING_POOL.get(off..off + len) {
                Some(s) => Status::Mapped(MappedTo::Str(s)),
                None => Status::Disallowed,
            }
        }
        _ => Status::Disallowed,
    }
}

fn is_valid_status(c: char) -> bool {
    matches!(lookup(c), Status::Valid)
}

fn is_mark(c: char) -> bool {
    let cp = c as u32;
    let idx = MARKS.partition_point(|e| e.0 <= cp);
    idx > 0 && cp <= MARKS[idx - 1].1
}

// Indices de BIDI_CLASSES en el generador.
const B_L: u8 = 0;
const B_R: u8 = 1;
const B_AL: u8 = 2;
const B_AN: u8 = 3;
const B_EN: u8 = 4;
const B_ES: u8 = 5;
const B_CS: u8 = 6;
const B_ET: u8 = 7;
const B_ON: u8 = 8;
const B_BN: u8 = 9;
const B_NSM: u8 = 10;

fn bidi_class(c: char) -> u8 {
    let cp = c as u32;
    let idx = BIDI.partition_point(|e| e.0 <= cp);
    BIDI[idx.saturating_sub(1)].1
}

const J_L: u8 = 1;
const J_D: u8 = 2;
const J_R: u8 = 3;
const J_T: u8 = 4;

fn joining_type(c: char) -> u8 {
    let cp = c as u32;
    let idx = JOINING.partition_point(|e| e.0 <= cp);
    if idx == 0 {
        return 0;
    }
    let (s, e, t) = JOINING[idx - 1];
    if cp >= s && cp <= e { t } else { 0 }
}

#[derive(Clone, Copy)]
struct Flags {
    check_hyphens: bool,
    std3: bool,
}

fn starts_with_xn(label: &[char]) -> bool {
    label.len() >= 4
        && label[0].eq_ignore_ascii_case(&'x')
        && label[1].eq_ignore_ascii_case(&'n')
        && label[2] == '-'
        && label[3] == '-'
}

fn check_joiners(label: &[char]) -> bool {
    for (i, &c) in label.iter().enumerate() {
        if c != '\u{200C}' && c != '\u{200D}' {
            continue;
        }
        if i > 0 && nfc::ccc(label[i - 1] as u32) == 9 {
            continue;
        }
        if c == '\u{200D}' {
            return false;
        }
        // (Joining_Type:{L,D})(Joining_Type:T)* ZWNJ (Joining_Type:T)*(Joining_Type:{R,D})
        let mut ok_left = false;
        for &p in label[..i].iter().rev() {
            match joining_type(p) {
                J_T => continue,
                J_L | J_D => ok_left = true,
                _ => {}
            }
            break;
        }
        let mut ok_right = false;
        for &n in &label[i + 1..] {
            match joining_type(n) {
                J_T => continue,
                J_R | J_D => ok_right = true,
                _ => {}
            }
            break;
        }
        if !(ok_left && ok_right) {
            return false;
        }
    }
    true
}

/// Regla bidi de RFC 5893, seccion 2.
fn check_bidi_label(label: &[char]) -> bool {
    let Some(&first) = label.first() else {
        return true;
    };
    let first = bidi_class(first);
    // Ultimo caracter que no sea NSM.
    let last = label
        .iter()
        .rev()
        .map(|&c| bidi_class(c))
        .find(|&b| b != B_NSM);
    if first == B_R || first == B_AL {
        let mut has_en = false;
        let mut has_an = false;
        for &c in label {
            match bidi_class(c) {
                B_R | B_AL | B_ES | B_CS | B_ET | B_ON | B_BN | B_NSM => {}
                B_EN => has_en = true,
                B_AN => has_an = true,
                _ => return false,
            }
        }
        if has_en && has_an {
            return false;
        }
        matches!(last, Some(B_R | B_AL | B_EN | B_AN))
    } else if first == B_L {
        for &c in label {
            match bidi_class(c) {
                B_L | B_EN | B_ES | B_CS | B_ET | B_ON | B_BN | B_NSM => {}
                _ => return false,
            }
        }
        matches!(last, Some(B_L | B_EN))
    } else {
        false
    }
}

fn validate(label: &[char], flags: Flags) -> bool {
    if !nfc::is_nfc(label) {
        return false;
    }
    if flags.check_hyphens {
        if label.len() >= 4 && label[2] == '-' && label[3] == '-' {
            return false;
        }
        if label.first() == Some(&'-') || label.last() == Some(&'-') {
            return false;
        }
    } else if starts_with_xn(label) {
        return false;
    }
    if label.contains(&'.') {
        return false;
    }
    if label.first().is_some_and(|&c| is_mark(c)) {
        return false;
    }
    for &c in label {
        if !is_valid_status(c) {
            return false;
        }
        if flags.std3 && c.is_ascii() && !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return false;
        }
    }
    check_joiners(label)
}

/// Procesamiento UTS #46. Devuelve las etiquetas y si hubo algun error.
fn process(domain: &str, flags: Flags) -> (Vec<Vec<char>>, bool) {
    let mut error = false;
    let mut mapped: Vec<char> = Vec::with_capacity(domain.len());
    for c in domain.chars() {
        match lookup(c) {
            Status::Valid => mapped.push(c),
            Status::Ignored => {}
            Status::Disallowed => mapped.push(c),
            Status::Mapped(MappedTo::Char(m)) => mapped.push(m),
            Status::Mapped(MappedTo::Str(s)) => mapped.extend(s.chars()),
        }
    }
    let normalized = nfc::nfc(&mapped);
    let mut labels: Vec<Vec<char>> = normalized
        .split(|&c| c == '.')
        .map(<[char]>::to_vec)
        .collect();
    for label in &mut labels {
        if starts_with_xn(label) {
            if label.iter().any(|c| !c.is_ascii()) {
                error = true;
                continue;
            }
            let rest: String = label[4..].iter().collect();
            match punycode::decode(&rest) {
                Some(decoded) => {
                    if decoded.is_empty() || decoded.iter().all(char::is_ascii) {
                        error = true;
                    }
                    if !validate(&decoded, flags) {
                        error = true;
                    }
                    *label = decoded;
                }
                None => error = true,
            }
        } else if !validate(label, flags) {
            error = true;
        }
    }
    let is_bidi_domain = labels
        .iter()
        .flatten()
        .any(|&c| matches!(bidi_class(c), B_R | B_AL | B_AN));
    if is_bidi_domain && !labels.iter().all(|l| check_bidi_label(l)) {
        error = true;
    }
    (labels, error)
}

fn has_xn_label(domain: &str) -> bool {
    domain
        .split('.')
        .any(|l| l.len() >= 4 && l[..4].eq_ignore_ascii_case("xn--"))
}

/// "domain to ASCII" del URL Standard.
pub fn domain_to_ascii(domain: &str, be_strict: bool) -> Result<String, ParseError> {
    if !be_strict && domain.is_ascii() {
        // El URL Standard no pasa los dominios ASCII por UTS #46 en modo no estricto.
        if domain.is_empty() {
            return Err(ParseError::InvalidDomain);
        }
        return Ok(domain.to_ascii_lowercase());
    }
    if domain.len() > MAX_IDNA_DOMAIN_LEN {
        return Err(ParseError::InvalidDomain);
    }
    let flags = Flags {
        check_hyphens: be_strict,
        std3: be_strict,
    };
    let (labels, error) = process(domain, flags);
    if error {
        return Err(ParseError::InvalidDomain);
    }
    let mut out = String::with_capacity(domain.len());
    for (i, label) in labels.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        if label.iter().all(char::is_ascii) {
            out.extend(label.iter());
        } else {
            out.push_str("xn--");
            out.push_str(&punycode::encode(label).ok_or(ParseError::InvalidDomain)?);
        }
    }
    if be_strict {
        let trimmed = out.strip_suffix('.').unwrap_or(&out);
        if trimmed.is_empty()
            || trimmed.len() > 253
            || trimmed.split('.').any(|l| l.is_empty() || l.len() > 63)
        {
            return Err(ParseError::InvalidDomain);
        }
    }
    if out.is_empty() {
        return Err(ParseError::InvalidDomain);
    }
    Ok(out)
}

/// "domain to Unicode" del URL Standard: los errores no impiden devolver un resultado.
pub fn domain_to_unicode(domain: &str) -> String {
    if domain.len() > MAX_IDNA_DOMAIN_LEN {
        return domain.to_string();
    }
    if domain.is_ascii() && !has_xn_label(domain) {
        return domain.to_ascii_lowercase();
    }
    let (labels, _) = process(
        domain,
        Flags {
            check_hyphens: false,
            std3: false,
        },
    );
    let mut out = String::with_capacity(domain.len());
    for (i, label) in labels.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        out.extend(label.iter());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_ascii() {
        assert_eq!(
            domain_to_ascii("EXAMPLE.com", false).unwrap(),
            "example.com"
        );
        assert_eq!(
            domain_to_ascii("fa\u{df}.de", false).unwrap(),
            "xn--fa-hia.de"
        );
        assert_eq!(
            domain_to_ascii("B\u{fc}cher.de", false).unwrap(),
            "xn--bcher-kva.de"
        );
        assert_eq!(domain_to_ascii("\u{ff21}.com", false).unwrap(), "a.com");
        assert_eq!(domain_to_ascii("a\u{ad}b", false).unwrap(), "ab");
        assert_eq!(domain_to_ascii("XN--a", false).unwrap(), "xn--a");
        assert!(domain_to_ascii("xn--", true).is_err());
        assert!(domain_to_ascii("xn--a", true).is_err());
        assert!(domain_to_ascii("\u{300}a", false).is_err());
        assert!(domain_to_ascii("", false).is_err());
        assert!(domain_to_ascii("\u{ad}", false).is_err());
        // Joiner sin contexto.
        assert!(domain_to_ascii("a\u{200d}b", false).is_err());
        // Bidi: etiqueta RTL que acaba en L.
        assert!(domain_to_ascii("\u{5d0}a", false).is_err());
        assert_eq!(
            domain_to_ascii("\u{5d0}\u{5d1}", false).unwrap(),
            "xn--4dbc"
        );
    }

    #[test]
    fn to_unicode() {
        assert_eq!(domain_to_unicode("xn--fa-hia.de"), "fa\u{df}.de");
        assert_eq!(domain_to_unicode("Example.COM"), "example.com");
    }

    #[test]
    fn strict() {
        assert!(domain_to_ascii("a_b.com", true).is_err());
        assert!(domain_to_ascii("-a.com", true).is_err());
        assert!(domain_to_ascii(&"a".repeat(64), true).is_err());
        assert!(domain_to_ascii("a_b.com", false).is_ok());
    }

    #[test]
    fn hostile_lengths() {
        let long = "\u{e9}".repeat(MAX_IDNA_DOMAIN_LEN);
        assert!(domain_to_ascii(&long, false).is_err());
        let label = "\u{e9}".repeat(punycode::MAX_LABEL_CODE_POINTS + 1);
        assert!(domain_to_ascii(&label, false).is_err());
    }
}
