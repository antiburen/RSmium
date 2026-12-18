//! application/x-www-form-urlencoded y URLSearchParams.

use std::fmt;

use crate::percent::{self, FORM_URLENCODED};

/// Analizador y serializador application/x-www-form-urlencoded.
pub mod form_urlencoded {
    use super::*;

    fn decode(bytes: &[u8]) -> String {
        let replaced: Vec<u8> = bytes.iter().map(|&b| if b == b'+' { b' ' } else { b }).collect();
        String::from_utf8_lossy(&percent::percent_decode(&replaced)).into_owned()
    }

    /// Analiza una lista de pares nombre/valor.
    pub fn parse(input: &[u8]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for seq in input.split(|&b| b == b'&') {
            if seq.is_empty() {
                continue;
            }
            let (name, value) = match seq.iter().position(|&b| b == b'=') {
                Some(p) => (&seq[..p], &seq[p + 1..]),
                None => (seq, &[][..]),
            };
            out.push((decode(name), decode(value)));
        }
        out
    }

    /// Codifica un nombre o valor (espacio como `+`).
    pub fn byte_serialize(input: &str, out: &mut String) {
        for chunk in input.split(' ').enumerate() {
            if chunk.0 > 0 {
                out.push('+');
            }
            percent::percent_encode_into(chunk.1.as_bytes(), FORM_URLENCODED, out);
        }
    }

    /// Serializa una lista de pares con la codificacion de un formulario (el espacio sale como `+`
    /// y lo que no se puede codificar como `%26%23NNNN%3B`).
    pub fn serialize_encoded<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>, encode: crate::QueryEncoder<'_>) -> String {
        let mut out = String::new();
        for (i, (name, value)) in pairs.into_iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            crate::percent_encode_after_encoding(name, encode, FORM_URLENCODED, true, &mut out);
            out.push('=');
            crate::percent_encode_after_encoding(value, encode, FORM_URLENCODED, true, &mut out);
        }
        out
    }

    /// Serializa una lista de pares.
    pub fn serialize<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
        let mut out = String::new();
        for (i, (name, value)) in pairs.into_iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            byte_serialize(name, &mut out);
            out.push('=');
            byte_serialize(value, &mut out);
        }
        out
    }
}

/// Lista de parametros de consulta (interfaz URLSearchParams).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlSearchParams {
    list: Vec<(String, String)>,
}

impl UrlSearchParams {
    pub fn new() -> UrlSearchParams {
        UrlSearchParams::default()
    }

    /// Construye a partir de una cadena; se ignora un `?` inicial.
    pub fn parse(input: &str) -> UrlSearchParams {
        let input = input.strip_prefix('?').unwrap_or(input);
        UrlSearchParams { list: form_urlencoded::parse(input.as_bytes()) }
    }

    /// Construye a partir de pares.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> UrlSearchParams {
        UrlSearchParams { list: pairs.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn append(&mut self, name: &str, value: &str) {
        self.list.push((name.to_string(), value.to_string()));
    }

    /// Elimina los pares con `name` (y con `value`, si se da).
    pub fn delete(&mut self, name: &str, value: Option<&str>) {
        self.list.retain(|(n, v)| !(n == name && value.is_none_or(|x| x == v)));
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.list.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.list.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn has(&self, name: &str, value: Option<&str>) -> bool {
        self.list.iter().any(|(n, v)| n == name && value.is_none_or(|x| x == v))
    }

    /// Sustituye el primer par con `name` y elimina los demas; si no hay, lo anade.
    pub fn set(&mut self, name: &str, value: &str) {
        let mut found = false;
        self.list.retain_mut(|(n, v)| {
            if n != name {
                return true;
            }
            if found {
                return false;
            }
            found = true;
            *v = value.to_string();
            true
        });
        if !found {
            self.append(name, value);
        }
    }

    /// Ordenacion estable por unidades de codigo UTF-16 del nombre.
    pub fn sort(&mut self) {
        self.list.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.list.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    pub fn serialize(&self) -> String {
        form_urlencoded::serialize(self.iter())
    }
}

impl fmt::Display for UrlSearchParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_serialize() {
        let p = UrlSearchParams::parse("?a=1&b=x+y&&c&a=%41%zz&=e");
        assert_eq!(p.get("a"), Some("1"));
        assert_eq!(p.get_all("a"), vec!["1", "A%zz"]);
        assert_eq!(p.get("b"), Some("x y"));
        assert_eq!(p.get("c"), Some(""));
        assert_eq!(p.get(""), Some("e"));
        assert_eq!(p.serialize(), "a=1&b=x+y&c=&a=A%25zz&=e");
        assert_eq!(form_urlencoded::serialize([("a b", "~*!\u{e9}")]), "a+b=%7E*%21%C3%A9");
    }

    #[test]
    fn mutate() {
        let mut p = UrlSearchParams::parse("z=1&a=2&z=3&b=4");
        p.set("z", "9");
        assert_eq!(p.to_string(), "z=9&a=2&b=4");
        p.delete("a", None);
        p.append("a", "x");
        p.append("a", "y");
        p.delete("a", Some("x"));
        assert!(p.has("a", Some("y")) && !p.has("a", Some("x")));
        p.sort();
        assert_eq!(p.to_string(), "a=y&b=4&z=9");
        let mut q = UrlSearchParams::from_pairs([("\u{fb03}", "1"), ("\u{1f308}", "2")]);
        q.sort();
        assert_eq!(q.iter().next().unwrap().0, "\u{1f308}");
    }
}
