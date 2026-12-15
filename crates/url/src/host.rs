//! Hosts: dominios, IPv4, IPv6, opacos y vacios (URL Standard, seccion 3).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::ParseError;
use crate::idna;
use crate::percent::{self, C0_CONTROL};

/// Host de una URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    /// Dominio ASCII ya pasado por IDNA.
    Domain(String),
    /// Direccion IPv4.
    Ipv4(Ipv4Addr),
    /// Direccion IPv6.
    Ipv6(Ipv6Addr),
    /// Host opaco (esquemas no especiales), ya codificado.
    Opaque(String),
    /// Host vacio.
    Empty,
}

pub(crate) fn is_forbidden_host_code_point(c: char) -> bool {
    matches!(
        c,
        '\0' | '\t'
            | '\n'
            | '\r'
            | ' '
            | '#'
            | '/'
            | ':'
            | '<'
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '|'
    )
}

fn is_forbidden_domain_code_point(c: char) -> bool {
    is_forbidden_host_code_point(c) || c <= '\u{1F}' || c == '%' || c == '\u{7F}'
}

impl Host {
    /// Analizador de hosts. `is_opaque` es "url no es especial".
    pub fn parse(input: &str, is_opaque: bool) -> Result<Host, ParseError> {
        if let Some(rest) = input.strip_prefix('[') {
            let inner = rest
                .strip_suffix(']')
                .ok_or(ParseError::InvalidIpv6Address)?;
            return parse_ipv6(inner).map(Host::Ipv6);
        }
        if is_opaque {
            return parse_opaque(input);
        }
        if input.is_empty() {
            return Err(ParseError::EmptyHost);
        }
        let domain = percent::percent_decode_str(input);
        let ascii = idna::domain_to_ascii(&domain, false)?;
        if ascii.chars().any(is_forbidden_domain_code_point) {
            return Err(ParseError::InvalidDomain);
        }
        if ends_in_a_number(&ascii) {
            return parse_ipv4(&ascii).map(Host::Ipv4);
        }
        Ok(Host::Domain(ascii))
    }

    /// La direccion IP, si el host es una.
    pub fn ip(&self) -> Option<IpAddr> {
        match self {
            Host::Ipv4(a) => Some(IpAddr::V4(*a)),
            Host::Ipv6(a) => Some(IpAddr::V6(*a)),
            _ => None,
        }
    }

    /// El dominio, si el host es uno.
    pub fn domain(&self) -> Option<&str> {
        match self {
            Host::Domain(d) => Some(d),
            _ => None,
        }
    }

    /// Serializacion del host (IPv6 entre corchetes).
    pub fn serialize(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(d) | Host::Opaque(d) => f.write_str(d),
            Host::Ipv4(a) => write!(f, "{a}"),
            Host::Ipv6(a) => {
                f.write_str("[")?;
                write_ipv6(a, f)?;
                f.write_str("]")
            }
            Host::Empty => Ok(()),
        }
    }
}

fn parse_opaque(input: &str) -> Result<Host, ParseError> {
    if input.chars().any(is_forbidden_host_code_point) {
        return Err(ParseError::InvalidDomain);
    }
    if input.is_empty() {
        return Ok(Host::Empty);
    }
    Ok(Host::Opaque(percent::utf8_percent_encode(
        input, C0_CONTROL,
    )))
}

fn ends_in_a_number(input: &str) -> bool {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let Some(last) = parts.last() else {
        return false;
    };
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let b = last.as_bytes();
    b.len() >= 2
        && b[0] == b'0'
        && (b[1] == b'x' || b[1] == b'X')
        && b[2..].iter().all(u8::is_ascii_hexdigit)
}

/// Numero IPv4; valores enormes se saturan (y luego fallan por rango).
fn parse_ipv4_number(mut input: &str) -> Option<u64> {
    if input.is_empty() {
        return None;
    }
    let mut radix = 10;
    let b = input.as_bytes();
    if b.len() >= 2 && b[0] == b'0' && (b[1] == b'x' || b[1] == b'X') {
        input = &input[2..];
        radix = 16;
    } else if b.len() >= 2 && b[0] == b'0' {
        input = &input[1..];
        radix = 8;
    }
    if input.is_empty() {
        return Some(0);
    }
    let mut v: u64 = 0;
    for c in input.chars() {
        let d = c.to_digit(radix)?;
        v = v
            .saturating_mul(u64::from(radix))
            .saturating_add(u64::from(d));
    }
    Some(v)
}

fn parse_ipv4(input: &str) -> Result<Ipv4Addr, ParseError> {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return Err(ParseError::InvalidIpv4Address);
    }
    let mut numbers = Vec::with_capacity(4);
    for p in &parts {
        numbers.push(parse_ipv4_number(p).ok_or(ParseError::InvalidIpv4Address)?);
    }
    let (last, rest) = numbers.split_last().ok_or(ParseError::InvalidIpv4Address)?;
    if rest.iter().any(|&n| n > 255) {
        return Err(ParseError::InvalidIpv4Address);
    }
    let limit = 256u64.pow(5 - numbers.len() as u32);
    if *last >= limit {
        return Err(ParseError::InvalidIpv4Address);
    }
    let mut ipv4 = *last;
    for (i, n) in rest.iter().enumerate() {
        ipv4 += n * 256u64.pow(3 - i as u32);
    }
    Ok(Ipv4Addr::from(ipv4 as u32))
}

fn parse_ipv6(input: &str) -> Result<Ipv6Addr, ParseError> {
    let err = ParseError::InvalidIpv6Address;
    let s: Vec<char> = input.chars().collect();
    let at = |p: usize| s.get(p).copied();
    let mut address = [0u16; 8];
    let mut piece_index = 0usize;
    let mut compress: Option<usize> = None;
    let mut p = 0usize;
    if at(p) == Some(':') {
        if at(p + 1) != Some(':') {
            return Err(err);
        }
        p += 2;
        piece_index += 1;
        compress = Some(piece_index);
    }
    while let Some(c) = at(p) {
        if piece_index == 8 {
            return Err(err);
        }
        if c == ':' {
            if compress.is_some() {
                return Err(err);
            }
            p += 1;
            piece_index += 1;
            compress = Some(piece_index);
            continue;
        }
        let mut value: u32 = 0;
        let mut length = 0;
        while length < 4 {
            match at(p).and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    value = value * 16 + d;
                    p += 1;
                    length += 1;
                }
                None => break,
            }
        }
        match at(p) {
            Some('.') => {
                if length == 0 {
                    return Err(err);
                }
                p -= length;
                if piece_index > 6 {
                    return Err(err);
                }
                let mut numbers_seen = 0;
                while at(p).is_some() {
                    let mut ipv4_piece: Option<u32> = None;
                    if numbers_seen > 0 {
                        if at(p) == Some('.') && numbers_seen < 4 {
                            p += 1;
                        } else {
                            return Err(err);
                        }
                    }
                    if !at(p).is_some_and(|c| c.is_ascii_digit()) {
                        return Err(err);
                    }
                    while let Some(d) = at(p).and_then(|c| c.to_digit(10)) {
                        ipv4_piece = match ipv4_piece {
                            None => Some(d),
                            Some(0) => return Err(err),
                            Some(v) => Some(v * 10 + d),
                        };
                        if ipv4_piece.is_some_and(|v| v > 255) {
                            return Err(err);
                        }
                        p += 1;
                    }
                    let v = ipv4_piece.unwrap_or(0) as u16;
                    address[piece_index] = address[piece_index].wrapping_mul(0x100).wrapping_add(v);
                    numbers_seen += 1;
                    if numbers_seen == 2 || numbers_seen == 4 {
                        piece_index += 1;
                    }
                }
                if numbers_seen != 4 {
                    return Err(err);
                }
                break;
            }
            Some(':') => {
                p += 1;
                if at(p).is_none() {
                    return Err(err);
                }
            }
            Some(_) => return Err(err),
            None => {}
        }
        address[piece_index] = value as u16;
        piece_index += 1;
    }
    if let Some(compress) = compress {
        let mut swaps = piece_index - compress;
        piece_index = 7;
        while piece_index != 0 && swaps > 0 {
            address.swap(piece_index, compress + swaps - 1);
            piece_index -= 1;
            swaps -= 1;
        }
    } else if piece_index != 8 {
        return Err(err);
    }
    Ok(Ipv6Addr::from(address))
}

fn write_ipv6(addr: &Ipv6Addr, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let pieces = addr.segments();
    // Primera secuencia mas larga de ceros, de longitud >= 2.
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < 8 {
        if pieces[i] == 0 {
            let start = i;
            while i < 8 && pieces[i] == 0 {
                i += 1;
            }
            let len = i - start;
            if len >= 2 && best.is_none_or(|(_, l)| len > l) {
                best = Some((start, len));
            }
        } else {
            i += 1;
        }
    }
    let mut ignore0 = false;
    for (idx, piece) in pieces.iter().enumerate() {
        if ignore0 && *piece == 0 {
            continue;
        }
        ignore0 = false;
        if let Some((start, _)) = best
            && start == idx
        {
            f.write_str(if idx == 0 { "::" } else { ":" })?;
            ignore0 = true;
            continue;
        }
        write!(f, "{piece:x}")?;
        if idx != 7 {
            f.write_str(":")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> String {
        Host::parse(s, false)
            .map(|h| h.to_string())
            .unwrap_or_else(|_| "ERR".into())
    }

    #[test]
    fn ipv4_forms() {
        assert_eq!(h("0x7f.1"), "127.0.0.1");
        assert_eq!(h("0177.0.0.1"), "127.0.0.1");
        assert_eq!(h("2130706433"), "127.0.0.1");
        assert_eq!(h("1.2.3.4."), "1.2.3.4");
        assert_eq!(h("256.0.0.1"), "ERR");
        assert_eq!(h("4294967296"), "ERR");
        assert_eq!(h("1.2.3.4.5"), "ERR");
        assert_eq!(h("99999999999999999999999999"), "ERR");
        assert_eq!(h("foo.0x"), "ERR");
        assert_eq!(h("example.com"), "example.com");
    }

    #[test]
    fn ipv6_forms() {
        assert_eq!(h("[::1]"), "[::1]");
        assert_eq!(h("[0:0:0:0:0:0:0:1]"), "[::1]");
        assert_eq!(h("[1:0:0:2:0:0:0:3]"), "[1:0:0:2::3]");
        assert_eq!(h("[::ffff:1.2.3.4]"), "[::ffff:102:304]");
        assert_eq!(h("[1::]"), "[1::]");
        assert_eq!(h("[1:2:3:4:5:6:7:8]"), "[1:2:3:4:5:6:7:8]");
        assert_eq!(h("[1:2:3:4:5:6:7:8:9]"), "ERR");
        assert_eq!(h("[::1.2.3.04]"), "ERR");
        assert_eq!(h("[:1]"), "ERR");
        assert_eq!(h("[1::2::3]"), "ERR");
        assert_eq!(h("[::1"), "ERR");
    }

    #[test]
    fn opaque() {
        assert_eq!(Host::parse("a\u{e9}", true).unwrap().to_string(), "a%C3%A9");
        assert!(Host::parse("a b", true).is_err());
        assert_eq!(Host::parse("", true).unwrap(), Host::Empty);
        assert!(Host::parse("", false).is_err());
    }
}
