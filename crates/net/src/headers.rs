//! Lista de cabeceras HTTP con nombres en minusculas y valores como cadenas de bytes.
//!
//! Los valores se guardan con decodificacion isomorfica (cada byte es un `char` U+0000..U+00FF),
//! como hace Fetch con `ByteString`, asi que no se pierde nada y se pueden volver a emitir tal cual.

/// Lista ordenada de cabeceras; admite nombres repetidos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers {
    list: Vec<(String, String)>,
}

/// Comprueba que `name` es un token HTTP (RFC 9110, seccion 5.6.2).
pub fn is_token(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
        })
}

/// Un valor valido no contiene NUL, CR ni LF, y solo usa `char` <= U+00FF.
pub fn is_valid_value(value: &str) -> bool {
    value.chars().all(|c| (c as u32) <= 0xff && c != '\0' && c != '\r' && c != '\n')
}

/// Decodificacion isomorfica: bytes a `String` sin perdida.
pub fn isomorphic_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// Codificacion isomorfica. Los `char` > U+00FF se sustituyen por `?` (no deberian llegar aqui).
pub fn isomorphic_encode(s: &str) -> Vec<u8> {
    s.chars().map(|c| if (c as u32) <= 0xff { c as u8 } else { b'?' }).collect()
}

fn trim_ows(s: &str) -> &str {
    s.trim_matches(|c| c == ' ' || c == '\t')
}

impl Headers {
    pub fn new() -> Headers {
        Headers { list: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Anade una cabecera. Devuelve `false` (y no hace nada) si nombre o valor no son validos.
    pub fn append(&mut self, name: &str, value: &str) -> bool {
        let value = trim_ows(value);
        if !is_token(name) || !is_valid_value(value) {
            return false;
        }
        self.list.push((name.to_ascii_lowercase(), value.to_string()));
        true
    }

    /// Sustituye todas las apariciones de `name` por un unico valor.
    pub fn set(&mut self, name: &str, value: &str) -> bool {
        let value = trim_ows(value);
        if !is_token(name) || !is_valid_value(value) {
            return false;
        }
        let lname = name.to_ascii_lowercase();
        match self.list.iter().position(|(n, _)| *n == lname) {
            Some(i) => {
                self.list[i].1 = value.to_string();
                let mut j = i + 1;
                while j < self.list.len() {
                    if self.list[j].0 == lname {
                        self.list.remove(j);
                    } else {
                        j += 1;
                    }
                }
            }
            None => self.list.push((lname, value.to_string())),
        }
        true
    }

    pub fn remove(&mut self, name: &str) {
        self.list.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
    }

    pub fn contains(&self, name: &str) -> bool {
        self.list.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
    }

    /// Primer valor de `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.list.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Todos los valores de `name`, en orden.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.list.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Valor combinado segun Fetch ("a, b") o `None` si no existe.
    pub fn get_combined(&self, name: &str) -> Option<String> {
        let mut it = self.get_all(name).peekable();
        it.peek()?;
        Some(it.collect::<Vec<_>>().join(", "))
    }

    /// Elementos de una lista separada por comas (para Vary, Cache-Control, etc.).
    pub fn get_list(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for v in self.get_all(name) {
            for item in split_list(v) {
                out.push(item.to_string());
            }
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.list.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Tamano aproximado en memoria (para presupuestos de cache).
    pub fn byte_size(&self) -> usize {
        self.list.iter().map(|(n, v)| n.len() + v.len() + 16).sum()
    }

    /// Anade sin validar; solo para valores que ya vienen validados del analizador.
    pub(crate) fn push_raw(&mut self, name: String, value: String) {
        self.list.push((name, value));
    }
}

/// Divide una lista HTTP por comas respetando cadenas entre comillas.
pub fn split_list(v: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, c) in v.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                let item = trim_ows(&v[start..i]);
                if !item.is_empty() {
                    out.push(item);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let item = trim_ows(&v[start..]);
    if !item.is_empty() {
        out.push(item);
    }
    out
}

/// Cabeceras prohibidas en peticiones (Fetch, "forbidden request-header").
/// La red las fija ella misma; las que lleguen del integrador o de una pagina se descartan.
pub fn is_forbidden_request_header(name: &str) -> bool {
    const FORBIDDEN: &[&str] = &[
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
    ];
    let l = name.to_ascii_lowercase();
    FORBIDDEN.contains(&l.as_str()) || l.starts_with("proxy-") || l.starts_with("sec-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_ops() {
        let mut h = Headers::new();
        assert!(h.append("Content-Type", " text/html "));
        assert!(h.append("X-A", "1"));
        assert!(h.append("x-a", "2"));
        assert!(!h.append("bad name", "x"));
        assert!(!h.append("x", "a\r\nb"));
        assert_eq!(h.get("content-type"), Some("text/html"));
        assert_eq!(h.get_combined("X-A").as_deref(), Some("1, 2"));
        h.set("x-a", "3");
        assert_eq!(h.get_all("x-a").collect::<Vec<_>>(), vec!["3"]);
        h.remove("X-A");
        assert!(!h.contains("x-a"));
    }

    #[test]
    fn lists() {
        assert_eq!(split_list(r#"a, "b,c" ,d,, "#), vec!["a", "\"b,c\"", "d"]);
    }

    #[test]
    fn isomorphic() {
        let b = [0x41, 0xe9, 0xff];
        assert_eq!(isomorphic_encode(&isomorphic_decode(&b)), b);
    }
}
